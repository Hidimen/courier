//! Event loop for one datagram socket.
//!
//! A datagram socket is not tied to a single peer: every datagram carries its
//! own address, so one driver serves all peers of the socket. The wait races
//! three independent sources — the socket, the protocol's own work and the
//! per-socket timers — plus the shutdown signal, and each branch is gated on
//! its own condition so a paused read cannot hide the other branches.

use std::{
  future::Future,
  io::{self, ErrorKind},
  net::SocketAddr,
  pin::Pin,
  task::{Poll, Waker},
  time::Instant,
};

use bytes::BytesMut;
use logger::error;
use network::transport::DatagramTransport;
use protocol::{
  CommandCell, Payload, Spawner, TimerId,
  datagram::{
    Context, DatagramProtocol, Input, Output,
    close::{self, CloseMode},
  },
  effect::{Effect, Effects},
};
use sync::handle::ShutdownHandle;
use tokio::time::{Instant as TokioInstant, Sleep, sleep_until};

use crate::timer::TimerSet;

/// Drives one datagram socket until the protocol closes it or a shutdown starts.
///
/// `Context::peer` reports the sender of the datagram being stepped, and falls
/// back to the socket's local address for the events that have no sender
/// (`Opened`, a timer fired before any datagram arrived).
///
/// **Note**: the driver is crate-internal; a builtin reaches it through
/// [`Depot::run_datagram`](crate::Depot::run_datagram).
pub async fn drive_datagram<P: DatagramProtocol, T: DatagramTransport>(
  protocol: P, shutdown_handle: ShutdownHandle, transport: T,
) {
  let local = match transport.local_addr() {
    Ok(local) => local,
    Err(e) => {
      error!("Unable to get local address: {}", e);
      return;
    },
  };

  DatagramDriver::new(protocol, local, transport).run(&shutdown_handle).await;
}

/// A [`Spawner`] backed by Tokio.
#[derive(Clone, Copy, Debug, Default)]
struct TokioSpawner;

impl Spawner for TokioSpawner {
  fn spawn(
    &self,
    future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
  ) {
    tokio::spawn(future);
  }
}

/// Whether the driver should keep running or leave the loop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
  Continue,
  Stop,
}

/// The one thing that woke the driver for this iteration.
enum Wake<C, E> {
  Message {
    peer: SocketAddr,
    len: usize,
  },
  Failed(io::Error),
  Timer(TimerId),
  Command(Option<C>),
  /// The protocol is still working; any output it produced has been collected.
  ProtocolPending,
  /// The protocol has no outstanding work until new input arrives.
  ProtocolReady,
  ProtocolError(E),
  Shutdown,
}

fn is_retryable(e: &io::Error) -> bool {
  matches!(
    e.kind(),
    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
  )
}

/// The protocol instance together with the output buffer it writes into.
struct Proto<P: DatagramProtocol> {
  /// What `Context::peer` reports: the sender of the most recent datagram, or
  /// the local endpoint before the first one arrives.
  peer: SocketAddr,
  state: P,
  output: Output,
  effects: Effects<CloseMode>,
  spawner: TokioSpawner,
}

impl<P: DatagramProtocol> Proto<P> {
  fn new(state: P, local: SocketAddr) -> Self {
    Self {
      peer: local,
      state,
      output: Output::new(P::OUTPUT_SIZE),
      effects: Effects::new(),
      spawner: TokioSpawner,
    }
  }

  fn step(
    &mut self, commands: &CommandCell<P::Command>, input: Input<P::Command>,
  ) -> Result<(), P::Error> {
    let mut context = Context::new(
      Instant::now(),
      self.peer,
      &mut self.output,
      &mut self.effects,
      commands,
      &self.spawner,
    );
    self.state.step(&mut context, input)
  }

  /// Polls the protocol's own work. `Pending` means a waker has been
  /// registered, `Ready` means the protocol has nothing outstanding.
  fn poll(
    &mut self, commands: &CommandCell<P::Command>, waker: &Waker,
  ) -> Poll<Result<(), P::Error>> {
    let mut context = Context::new(
      Instant::now(),
      self.peer,
      &mut self.output,
      &mut self.effects,
      commands,
      &self.spawner,
    );
    self.state.poll(&mut context, waker)
  }

  fn collect_output(
    &mut self, pending: &mut Vec<(SocketAddr, Payload)>,
  ) -> usize {
    self.output.take_bytes_into(pending)
  }
}

/// Drives one datagram socket: waits for whichever source becomes ready, feeds
/// the event to the protocol and sends the datagrams it produced.
struct DatagramDriver<P: DatagramProtocol, T: DatagramTransport> {
  transport: T,
  proto: Proto<P>,
  buf: BytesMut,
  pending: Vec<(SocketAddr, Payload)>,
  timers: TimerSet,
  sleep: Option<Pin<Box<Sleep>>>,
  sleep_for: Option<(Instant, TimerId)>,
  commands: CommandCell<P::Command>,
  /// The protocol asked to stop reading (flow control, ...).
  input_paused: bool,
  /// The socket reached a terminal state.
  transport_done: bool,
  /// `Input::Closed` has been delivered; it is always the last event.
  closed_delivered: bool,
  /// The protocol reported having no outstanding work, so polling it again
  /// would only burn CPU until it receives new input.
  protocol_ready: bool,
  /// `Input::Opened` is delivered exactly once, before the first wait.
  opened: bool,
}

impl<P: DatagramProtocol, T: DatagramTransport> DatagramDriver<P, T> {
  fn new(protocol: P, local: SocketAddr, transport: T) -> Self {
    Self {
      transport,
      proto: Proto::new(protocol, local),
      // Sized for the largest UDP payload, so a datagram is never truncated.
      buf: BytesMut::zeroed(P::INPUT_SIZE.max(1)),
      pending: Vec::new(),
      timers: TimerSet::new(),
      // A `Sleep` is created only when a timer is first armed, then reused
      // and re-armed when the earliest deadline changes.
      sleep: None,
      sleep_for: None,
      commands: CommandCell::new(),
      input_paused: false,
      transport_done: false,
      closed_delivered: false,
      protocol_ready: false,
      opened: false,
    }
  }

  async fn run(mut self, shutdown: &ShutdownHandle) {
    let shutdown_wait = shutdown.wait();
    tokio::pin!(shutdown_wait);

    loop {
      if self.tick(shutdown_wait.as_mut()).await == Flow::Stop {
        break;
      }
    }
  }

  /// Runs one iteration: deliver `Opened` or wait for an event, feed it to the
  /// protocol, then apply the effects and send what it produced.
  async fn tick<F: Future<Output = ()>>(
    &mut self, shutdown_wait: Pin<&mut F>,
  ) -> Flow {
    if !self.opened {
      self.opened = true;
      if self.feed(Input::Opened) == Flow::Stop {
        return Flow::Stop;
      }

      let close_mode = self.apply_effects();
      return self.settle(close_mode).await;
    }

    let flow = match self.next_event(shutdown_wait).await {
      Wake::Shutdown => Flow::Stop,
      Wake::ProtocolPending => Flow::Continue,
      Wake::ProtocolReady => {
        self.protocol_ready = true;
        Flow::Continue
      },
      Wake::ProtocolError(e) => {
        error!("An unrecoverable error occurred when polling: {}", e);
        Flow::Stop
      },
      Wake::Command(command) => match command {
        Some(command) => self.feed(Input::Command(command)),
        None => Flow::Continue,
      },
      Wake::Message { peer, len } => {
        // `buf` is reused across iterations, so the bytes are copied out. A
        // zero-length datagram is a message of its own, not EOF.
        let payload = Payload::from(&self.buf[..len]);
        self.proto.peer = peer;
        self.feed(Input::Message { peer, payload })
      },
      Wake::Failed(e) => {
        error!(
          "An unrecoverable error occurred when receiving a datagram: {}",
          e
        );

        self.mark_transport_done();
        self.feed(Input::Closed(close::CloseReason::TransportError))
      },
      Wake::Timer(id) => {
        self.timers.take(id);
        self.sleep_for = None;
        self.feed(Input::Timer(id))
      },
    };

    if flow == Flow::Stop {
      return Flow::Stop;
    }

    /*
      Effect Processing Order:
      - Set `read_pause` flag
      - Set timers
      - Process close logic
    */
    let close_mode = self.apply_effects();
    self.settle(close_mode).await
  }

  /// Races every event source. Each branch carries its own precondition, so
  /// a paused read cannot stall the protocol or the timers.
  async fn next_event<F: Future<Output = ()>>(
    &mut self, mut shutdown_wait: Pin<&mut F>,
  ) -> Wake<P::Command, P::Error> {
    loop {
      let next = self.timers.next_due();
      if next != self.sleep_for {
        if let Some((at, _)) = next {
          let deadline = TokioInstant::from(at);
          match self.sleep.as_mut() {
            Some(sleep) => sleep.as_mut().reset(deadline),
            None => self.sleep = Some(Box::pin(sleep_until(deadline))),
          }
        }
        self.sleep_for = next;
      }

      let due = next.map(|(_, id)| id);

      let Self {
        transport,
        proto,
        buf,
        pending,
        sleep,
        commands,
        input_paused,
        transport_done,
        closed_delivered,
        protocol_ready,
        ..
      } = self;

      let can_read = !*input_paused && !*transport_done;
      let can_poll = !*closed_delivered && !*protocol_ready;
      let can_command = commands.is_active();

      let wake = tokio::select! {
        result = transport.recv_from(buf), if can_read => match result {
          Ok((len, peer)) => Wake::Message { peer, len },
          Err(e) => Wake::Failed(e),
        },
        wake = std::future::poll_fn(|cx| {
          if can_command {
            match commands.poll_recv(cx) {
              Poll::Ready(Some(command)) => {
                return Poll::Ready(Wake::Command(Some(command)));
              },
              Poll::Ready(None) => {
                return Poll::Ready(Wake::Command(None));
              },
              Poll::Pending => {},
            }
          }

          if let Some(id) = due.filter(|_| !*closed_delivered)
            && let Some(sleep) = sleep.as_mut()
            && Future::poll(sleep.as_mut(), cx).is_ready()
          {
            return Poll::Ready(Wake::Timer(id));
          }

          if Future::poll(shutdown_wait.as_mut(), cx).is_ready() {
            return Poll::Ready(Wake::Shutdown);
          }

          if !can_poll {
            return Poll::Pending;
          }

          let was_active = commands.is_active();
          let poll = proto.poll(commands, cx.waker());
          let produced = proto.collect_output(pending);
          let commands_activated =
            !was_active && commands.is_active();
          match poll {
            Poll::Pending
              if produced > 0
                || !proto.effects.is_empty()
                || commands_activated =>
            {
              Poll::Ready(Wake::ProtocolPending)
            },
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) => Poll::Ready(Wake::ProtocolReady),
            Poll::Ready(Err(e)) => Poll::Ready(Wake::ProtocolError(e)),
          }
        }) => wake,
      };

      match wake {
        Wake::Failed(e) if is_retryable(&e) => continue,
        wake => return wake,
      }
    }
  }

  /// Delivers the close request (if any) and sends the queued datagrams.
  async fn settle(&mut self, close_mode: Option<CloseMode>) -> Flow {
    if self.handle_close(close_mode).await == Flow::Stop {
      return Flow::Stop;
    }

    self.send().await;

    if self.transport_done {
      return Flow::Stop;
    }

    Flow::Continue
  }

  /// Delivers a local close and decides whether the loop keeps running. A
  /// datagram socket has no per-peer read side to drain, so any local close
  /// ends the loop.
  async fn handle_close(&mut self, mode: Option<CloseMode>) -> Flow {
    match mode {
      None => Flow::Continue,
      Some(CloseMode::Graceful) => {
        self.timers.clear();
        if !self.closed_delivered {
          self.closed_delivered = true;
          if self.feed(Input::Closed(close::CloseReason::LocalClose))
            == Flow::Stop
          {
            return Flow::Stop;
          }
        }

        // A graceful close still sends whatever the protocol produced while
        // handling `Closed`; an abort drops it.
        self.send().await;

        Flow::Stop
      },
      Some(CloseMode::Abort) => {
        self.timers.clear();
        if !self.closed_delivered {
          self.closed_delivered = true;
          let _ = self.feed(Input::Closed(close::CloseReason::LocalClose));
        }

        self.pending.clear();

        Flow::Stop
      },
    }
  }

  /// Steps the protocol and collects whatever it produced.
  fn feed(&mut self, input: Input<P::Command>) -> Flow {
    // Any new input may give the protocol work to do, so re-arm its branch.
    self.protocol_ready = false;

    match self.proto.step(&self.commands, input) {
      Ok(()) => {
        self.proto.collect_output(&mut self.pending);
        Flow::Continue
      },
      Err(e) => {
        error!("An unrecoverable error occurred when protocol stepping: {}", e);
        Flow::Stop
      },
    }
  }

  fn mark_transport_done(&mut self) {
    self.transport_done = true;
    self.closed_delivered = true;
    self.timers.clear();
  }

  /// Applies the effects recorded by the protocol and returns the merged close
  /// request (if any).
  fn apply_effects(&mut self) -> Option<CloseMode> {
    let mut close: Option<CloseMode> = None;

    for effect in self.proto.effects.drain() {
      match effect {
        // A datagram socket has no buffered writer, so a flush request has no
        // counterpart here and is ignored.
        Effect::Flush => {},
        Effect::SetReadPaused(paused) => self.input_paused = paused,
        Effect::ArmTimer(id, at) => self.timers.arm(id, at),
        Effect::CancelTimer(id) => self.timers.cancel(id),
        Effect::Close(mode) => {
          close = Some(match close {
            Some(current) => current.merge(mode),
            None => mode,
          });
        },
      }
    }

    close
  }

  /// Sends every queued datagram to the peer it was addressed to.
  ///
  /// A send failure only affects the datagram it happened on, so it is logged
  /// and the loop moves on to the next one.
  async fn send(&mut self) {
    for (peer, payload) in std::mem::take(&mut self.pending) {
      if let Err(e) = self.transport.send_to(&payload, peer).await {
        error!("An error occurred when sending a datagram to {}: {}", peer, e);
      }
    }
  }
}
