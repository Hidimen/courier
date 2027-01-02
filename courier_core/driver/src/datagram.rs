//! Event loop for one datagram socket.
//!
//! A datagram socket is not tied to a single peer: every datagram carries its
//! own address, so one driver serves all peers of the socket. The wait races
//! three independent sources — the socket, the protocol's own work and the
//! per-socket timers — plus the shutdown signal, and each branch is gated on
//! its own condition so a paused read cannot hide the other branches.

use std::{
  collections::VecDeque,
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
  CommandCell, Pace, Payload, Spawner, Task, TimerId,
  datagram::{
    Context, DatagramProtocol, Input, Output,
    close::{self, CloseMode},
  },
  effect::{Effect, Effects},
};
use sync::CancellationToken;
use tokio::time::{Instant as TokioInstant, Sleep, sleep_until};

use crate::timer::TimerSet;

/// Drives one datagram socket until the protocol closes it or a shutdown starts.
///
/// `Context::peer` reports the sender of the datagram being stepped, and falls
/// back to the socket's local address for the events that have no sender
/// (`Opened`, a timer fired before any datagram arrived).
///
/// **Note**: a builtin reaches it through `Depot::run_datagram`.
pub async fn drive_datagram<P: DatagramProtocol, T: DatagramTransport>(
  protocol: P, shutdown_token: CancellationToken, transport: T,
) {
  let local = match transport.local_addr() {
    Ok(local) => local,
    Err(e) => {
      error!("Unable to get local address: {}", e);
      return;
    },
  };

  DatagramDriver::new(protocol, local, transport).run(&shutdown_token).await;
}

/// A [`Spawner`] backed by Tokio.
#[derive(Clone, Copy, Debug, Default)]
struct TokioSpawner;

impl Spawner for TokioSpawner {
  fn spawn(&self, task: Task) {
    tokio::spawn(task.into_future());
  }
}

/// Whether the driver should keep running or leave the loop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
  Continue,
  Stop,
}

/// Outcome of one non-blocking attempt to drain the pending datagram queue.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drain {
  /// Every queued datagram was sent or discarded.
  Drained,
  /// The transport refused the front datagram with `WouldBlock`.
  WouldBlock,
}

/// The complete datagrams waiting for the socket to accept them.
///
/// A datagram is removed only after the transport accepted all of it (or
/// reported a permanent failure), so message boundaries are never split.
/// The watermarks bound how much output can accumulate while reads continue.
struct Pending {
  queue: VecDeque<(SocketAddr, Payload)>,
  bytes: usize,
  low_watermark: usize,
  high_watermark: usize,
}

impl Pending {
  fn new(output_size: usize) -> Self {
    let low_watermark = output_size / 5;
    let high_watermark = (output_size - low_watermark).max(1);

    Self { queue: VecDeque::new(), bytes: 0, low_watermark, high_watermark }
  }

  fn clear(&mut self) {
    self.queue.clear();
    self.bytes = 0;
  }

  fn pop_front(&mut self) {
    if let Some((_, payload)) = self.queue.pop_front() {
      self.bytes -= payload.len();
    }
  }
}

/// The one thing that woke the driver for this iteration.
enum Wake<C, E> {
  Message {
    peer: SocketAddr,
    len: usize,
  },
  Failed(io::Error),
  /// The transport reported that it can accept datagrams again.
  Writable,
  /// Waiting for send readiness failed.
  WriteFailed(io::Error),
  Timer(TimerId),
  Command(Option<C>),
  /// The protocol asked to run again soon, or produced output while waiting.
  ProtocolContinue,
  /// The protocol has no outstanding work until new input arrives.
  ProtocolIdle,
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
}

impl<P: DatagramProtocol> Proto<P> {
  fn new(state: P, local: SocketAddr) -> Self {
    Self {
      peer: local,
      state,
      output: Output::new(P::OUTPUT_SIZE),
      effects: Effects::new(),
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
    );
    self.state.step(&mut context, input)
  }

  /// Polls the protocol's own work and returns its scheduling intent.
  fn poll(
    &mut self, commands: &CommandCell<P::Command>, waker: &Waker,
  ) -> Result<Pace, P::Error> {
    let mut context = Context::new(
      Instant::now(),
      self.peer,
      &mut self.output,
      &mut self.effects,
      commands,
    );
    self.state.poll(&mut context, waker)
  }

  fn collect_output(&mut self, pending: &mut Pending) -> usize {
    let len = self.output.take_bytes_into(&mut pending.queue);
    pending.bytes += len;
    len
  }
}

/// Drives one datagram socket: waits for whichever source becomes ready, feeds
/// the event to the protocol and sends the datagrams it produced.
struct DatagramDriver<P: DatagramProtocol, T: DatagramTransport> {
  transport: T,
  proto: Proto<P>,
  buf: BytesMut,
  pending: Pending,
  timers: TimerSet,
  sleep: Option<Pin<Box<Sleep>>>,
  sleep_for: Option<(Instant, TimerId)>,
  commands: CommandCell<P::Command>,
  spawner: TokioSpawner,
  /// The protocol asked to stop reading (flow control, ...).
  input_paused: bool,
  /// Queued output crossed the high watermark; stop reading and producing.
  output_blocked: bool,
  /// The last non-blocking send hit `WouldBlock`; retry only after the
  /// transport reports writable again.
  write_blocked: bool,
  /// The socket reached a terminal state.
  transport_done: bool,
  /// `Input::Closed` has been delivered; it is always the last event.
  closed_delivered: bool,
  /// The protocol reported having no outstanding work, so polling it again
  /// would only burn CPU until it receives new input.
  protocol_idle: bool,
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
      pending: Pending::new(P::OUTPUT_SIZE),
      timers: TimerSet::new(),
      // A `Sleep` is created only when a timer is first armed, then reused
      // and re-armed when the earliest deadline changes.
      sleep: None,
      sleep_for: None,
      commands: CommandCell::new(),
      spawner: TokioSpawner,
      input_paused: false,
      output_blocked: false,
      write_blocked: false,
      transport_done: false,
      closed_delivered: false,
      protocol_idle: false,
      opened: false,
    }
  }

  async fn run(mut self, shutdown: &CancellationToken) {
    let shutdown_wait = shutdown.cancelled();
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
      Wake::Writable => {
        self.write_blocked = false;
        Flow::Continue
      },
      Wake::WriteFailed(e) => {
        error!(
          "An unrecoverable error occurred when waiting to send a datagram: {}",
          e
        );

        self.mark_transport_done();
        self.feed(Input::Closed(close::CloseReason::TransportError))
      },
      Wake::ProtocolContinue => {
        // Yield so a continuous stream of `Continue` cannot starve other
        // tasks or ready I/O branches on this runtime worker.
        tokio::task::yield_now().await;
        Flow::Continue
      },
      Wake::ProtocolIdle => {
        self.protocol_idle = true;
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
        output_blocked,
        write_blocked,
        transport_done,
        closed_delivered,
        protocol_idle,
        ..
      } = self;
      let transport = &*transport;

      let can_read = !*input_paused && !*output_blocked && !*transport_done;
      let can_poll = !*closed_delivered && !*protocol_idle && !*output_blocked;
      let can_write = *write_blocked && !*transport_done;
      let can_command = commands.is_active();

      let wake = tokio::select! {
        result = transport.recv_from(buf), if can_read => match result {
          Ok((len, peer)) => Wake::Message { peer, len },
          Err(e) => Wake::Failed(e),
        },
        result = transport.writable(), if can_write => match result {
          Ok(()) => Wake::Writable,
          Err(e) => Wake::WriteFailed(e),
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
            Ok(Pace::Idle) => Poll::Ready(Wake::ProtocolIdle),
            Ok(Pace::Continue) => {
              Poll::Ready(Wake::ProtocolContinue)
            },
            Ok(Pace::Waiting)
              if produced > 0
                || !proto.effects.is_empty()
                || commands_activated =>
            {
              Poll::Ready(Wake::ProtocolContinue)
            },
            Ok(Pace::Waiting) => Poll::Pending,
            Err(e) => Poll::Ready(Wake::ProtocolError(e)),
          }
        }) => wake,
      };

      match wake {
        Wake::Failed(e) | Wake::WriteFailed(e) if is_retryable(&e) => {
          continue;
        },
        wake => return wake,
      }
    }
  }

  /// Delivers the close request (if any) and sends the queued datagrams.
  async fn settle(&mut self, close_mode: Option<CloseMode>) -> Flow {
    if self.handle_close(close_mode).await == Flow::Stop {
      return Flow::Stop;
    }

    self.try_send();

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
        self.drain_pending().await;

        Flow::Stop
      },
      Some(CloseMode::Abort) => {
        self.timers.clear();
        if !self.closed_delivered {
          self.closed_delivered = true;
          let _ = self.feed(Input::Closed(close::CloseReason::LocalClose));
        }

        self.pending.clear();
        self.write_blocked = false;
        self.output_blocked = false;

        Flow::Stop
      },
    }
  }

  /// Steps the protocol and collects whatever it produced.
  fn feed(&mut self, input: Input<P::Command>) -> Flow {
    // Any new input may give the protocol work to do, so re-arm its branch.
    self.protocol_idle = false;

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
        Effect::Spawn(task) => self.spawner.spawn(task),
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

  /// Tries to drain the queue without waiting for the socket.
  fn try_send(&mut self) {
    if !self.write_blocked {
      match self.drain_ready() {
        Drain::Drained => self.write_blocked = false,
        Drain::WouldBlock => self.write_blocked = true,
      }
    }

    self.refresh_output_blocked();
  }

  /// Sends complete datagrams until the queue is empty or the socket blocks.
  ///
  /// A failure only affects the datagram it happened on. Partial sends are
  /// errors too: a datagram is never split or resumed as a second message.
  fn drain_ready(&mut self) -> Drain {
    loop {
      let Some((peer, payload)) = self.pending.queue.front() else {
        return Drain::Drained;
      };
      let peer = *peer;
      let len = payload.len();
      let result = self.transport.try_send_to(payload, peer);

      match result {
        Ok(n) if n == len => self.pending.pop_front(),
        Ok(n) => {
          error!(
            "A datagram of {} bytes to {} was only partially sent: {} bytes",
            len, peer, n
          );
          self.pending.pop_front();
        },
        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
          return Drain::WouldBlock;
        },
        Err(e) => {
          error!(
            "An error occurred when sending a datagram to {}: {}",
            peer, e
          );
          self.pending.pop_front();
        },
      }
    }
  }

  /// Updates the output backpressure flag from the queued byte count.
  fn refresh_output_blocked(&mut self) {
    self.output_blocked = if self.pending.bytes >= self.pending.high_watermark {
      true
    } else if self.pending.bytes <= self.pending.low_watermark {
      false
    } else {
      self.output_blocked
    };
  }

  /// Sends every queued datagram, waiting for writability only when needed.
  ///
  /// This is used during a graceful close, after reads and timers have been
  /// shut down.
  async fn drain_pending(&mut self) {
    loop {
      match self.drain_ready() {
        Drain::Drained => break,
        Drain::WouldBlock => match self.transport.writable().await {
          Ok(()) => {},
          Err(e) if is_retryable(&e) => {},
          Err(e) => {
            error!(
              "An unrecoverable error occurred when waiting to send datagrams: {}",
              e
            );
            break;
          },
        },
      }
    }

    self.pending.clear();
    self.write_blocked = false;
    self.output_blocked = false;
  }
}

#[cfg(test)]
mod tests {
  use std::{
    collections::VecDeque,
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
      Arc, Mutex,
      atomic::{AtomicUsize, Ordering},
    },
    task::Waker,
    time::Duration,
  };

  use network::transport::{DatagramTransport, Transport};
  use protocol::{
    Pace, Payload, Protocol, TimerId,
    datagram::{
      Context as ProtoContext, DatagramProtocol, Input, close::CloseMode,
    },
  };
  use sync::CancellationToken;
  use tokio::sync::{mpsc, watch};

  use super::drive_datagram;

  fn local_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4000)
  }

  fn peer() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5000)
  }

  enum Fault {
    Error(ErrorKind),
    Partial(usize),
  }

  #[derive(Default)]
  struct FakeState {
    sent: Vec<(SocketAddr, Vec<u8>)>,
    attempts: usize,
    faults: VecDeque<Fault>,
  }

  /// A transport whose send readiness and failures are controlled by the test.
  struct FakeTransport {
    ready: watch::Receiver<bool>,
    recv: tokio::sync::Mutex<mpsc::UnboundedReceiver<(Vec<u8>, SocketAddr)>>,
    state: Arc<Mutex<FakeState>>,
  }

  #[derive(Clone)]
  struct FakeControl {
    ready: watch::Sender<bool>,
    recv: mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>,
    state: Arc<Mutex<FakeState>>,
  }

  fn fake_transport(ready: bool) -> (FakeTransport, FakeControl) {
    let (ready_tx, ready_rx) = watch::channel(ready);
    let (recv_tx, recv_rx) = mpsc::unbounded_channel();
    let state = Arc::new(Mutex::new(FakeState::default()));

    (
      FakeTransport {
        ready: ready_rx,
        recv: tokio::sync::Mutex::new(recv_rx),
        state: state.clone(),
      },
      FakeControl { ready: ready_tx, recv: recv_tx, state },
    )
  }

  impl FakeControl {
    fn set_ready(&self, ready: bool) {
      self.ready.send_replace(ready);
    }

    fn inject(&self, payload: &[u8]) {
      self.recv.send((payload.to_vec(), peer())).unwrap();
    }

    fn inject_fault(&self, fault: Fault) {
      self.state.lock().unwrap().faults.push_back(fault);
    }

    fn sent(&self) -> Vec<Vec<u8>> {
      self
        .state
        .lock()
        .unwrap()
        .sent
        .iter()
        .map(|(_, payload)| payload.clone())
        .collect()
    }

    fn attempts(&self) -> usize {
      self.state.lock().unwrap().attempts
    }
  }

  impl Transport for FakeTransport {
    const NAME: &'static str = "test:datagram";

    fn bind(_: SocketAddr) -> io::Result<Self> {
      Err(io::Error::new(ErrorKind::Unsupported, "fake transport"))
    }

    #[cfg(not(windows))]
    fn bind_reuse(_: SocketAddr) -> io::Result<Self> {
      Err(io::Error::new(ErrorKind::Unsupported, "fake transport"))
    }

    fn set_ttl(&self, _: u32) -> io::Result<()> {
      Ok(())
    }

    fn ttl(&self) -> io::Result<u32> {
      Ok(64)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
      Ok(local_addr())
    }
  }

  impl DatagramTransport for FakeTransport {
    async fn recv_from(
      &self, buf: &mut [u8],
    ) -> io::Result<(usize, SocketAddr)> {
      let (payload, peer) =
        self.recv.lock().await.recv().await.ok_or_else(|| {
          io::Error::new(ErrorKind::BrokenPipe, "recv closed")
        })?;
      buf[..payload.len()].copy_from_slice(&payload);
      Ok((payload.len(), peer))
    }

    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
      loop {
        self.writable().await?;
        match self.try_send_to(buf, addr) {
          Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
          result => return result,
        }
      }
    }

    fn try_send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
      let mut state = self.state.lock().unwrap();
      state.attempts += 1;

      if !*self.ready.borrow() {
        return Err(io::Error::new(ErrorKind::WouldBlock, "send blocked"));
      }

      if let Some(fault) = state.faults.pop_front() {
        return match fault {
          Fault::Error(kind) => Err(io::Error::new(kind, "injected fault")),
          Fault::Partial(len) => Ok(len),
        };
      }

      state.sent.push((addr, buf.to_vec()));
      Ok(buf.len())
    }

    async fn writable(&self) -> io::Result<()> {
      let mut ready = self.ready.clone();

      loop {
        if *ready.borrow_and_update() {
          return Ok(());
        }
        if ready.changed().await.is_err() {
          return Err(io::Error::new(ErrorKind::BrokenPipe, "closed"));
        }
      }
    }
  }

  async fn wait_until(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
      while !condition() {
        tokio::time::sleep(Duration::from_millis(2)).await;
      }
    })
    .await
    .expect("condition was not met in time");
  }

  fn spawn_driver<P: DatagramProtocol>(
    protocol: P, transport: FakeTransport,
  ) -> (tokio::task::JoinHandle<()>, CancellationToken) {
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let task = tokio::spawn(async move {
      drive_datagram(protocol, token, transport).await;
    });
    (task, shutdown)
  }

  async fn stop_driver(
    shutdown: CancellationToken, task: tokio::task::JoinHandle<()>,
  ) {
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
  }

  struct GateProto {
    observed: Arc<AtomicUsize>,
  }

  impl Protocol for GateProto {
    type Command = ();
    type Error = io::Error;
    const NAME: &'static str = "test:gate";
  }

  impl DatagramProtocol for GateProto {
    const INPUT_SIZE: usize = 1024;
    const OUTPUT_SIZE: usize = 1024;

    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      match input {
        Input::Opened => {
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"first"));
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"second"));
        },
        Input::Message { peer: from, payload } => {
          self.observed.fetch_add(1, Ordering::SeqCst);
          let _ = ctx.write_bytes(from, payload);
        },
        _ => {},
      }
      Ok(())
    }
  }

  #[tokio::test]
  async fn blocked_send_still_receives_and_queues_in_order() {
    let observed = Arc::new(AtomicUsize::new(0));
    let (transport, control) = fake_transport(false);
    let (task, shutdown) =
      spawn_driver(GateProto { observed: observed.clone() }, transport);

    wait_until(|| control.attempts() >= 1).await;
    assert_eq!(control.attempts(), 1);
    assert!(control.sent().is_empty());

    control.inject(b"reply");
    wait_until(|| observed.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(control.sent().is_empty());
    assert_eq!(control.attempts(), 1);

    control.set_ready(true);
    wait_until(|| control.sent().len() == 3).await;
    assert_eq!(
      control.sent(),
      vec![b"first".to_vec(), b"second".to_vec(), b"reply".to_vec()]
    );
    assert!(!task.is_finished());

    stop_driver(shutdown, task).await;
  }

  struct EchoProto {
    observed: Arc<AtomicUsize>,
  }

  impl Protocol for EchoProto {
    type Command = ();
    type Error = io::Error;
    const NAME: &'static str = "test:echo";
  }

  impl DatagramProtocol for EchoProto {
    const INPUT_SIZE: usize = 1024;
    const OUTPUT_SIZE: usize = 100;

    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      if let Input::Message { peer: from, payload } = input {
        self.observed.fetch_add(1, Ordering::SeqCst);
        let _ = ctx.write_bytes(from, payload);
      }
      Ok(())
    }
  }

  #[tokio::test]
  async fn blocked_output_applies_backpressure_to_reads() {
    let observed = Arc::new(AtomicUsize::new(0));
    let (transport, control) = fake_transport(false);
    let (task, shutdown) =
      spawn_driver(EchoProto { observed: observed.clone() }, transport);
    let payloads: Vec<Vec<u8>> =
      (0..4).map(|index| vec![b'a' + index as u8; 30]).collect();

    for payload in &payloads {
      control.inject(payload);
    }

    wait_until(|| observed.load(Ordering::SeqCst) == 3).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(observed.load(Ordering::SeqCst), 3);
    assert!(control.sent().is_empty());

    control.set_ready(true);
    wait_until(|| control.sent().len() == 4).await;
    assert_eq!(control.sent(), payloads);
    assert_eq!(observed.load(Ordering::SeqCst), 4);
    assert!(!task.is_finished());

    stop_driver(shutdown, task).await;
  }

  struct GracefulProto {
    closed: Arc<AtomicUsize>,
  }

  impl Protocol for GracefulProto {
    type Command = ();
    type Error = io::Error;
    const NAME: &'static str = "test:graceful";
  }

  impl DatagramProtocol for GracefulProto {
    const INPUT_SIZE: usize = 1024;
    const OUTPUT_SIZE: usize = 1024;

    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      match input {
        Input::Opened => {
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"one"));
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"two"));
          ctx.arm_timer(TimerId(1), ctx.now() + Duration::from_millis(10));
        },
        Input::Timer(TimerId(1)) => {
          ctx.close(CloseMode::Graceful);
        },
        Input::Closed(_) => {
          self.closed.fetch_add(1, Ordering::SeqCst);
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"gone"));
        },
        _ => {},
      }
      Ok(())
    }
  }

  #[tokio::test]
  async fn graceful_close_drains_after_socket_becomes_writable() {
    let closed = Arc::new(AtomicUsize::new(0));
    let (transport, control) = fake_transport(false);
    let (task, shutdown) =
      spawn_driver(GracefulProto { closed: closed.clone() }, transport);

    wait_until(|| control.attempts() >= 1).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    assert!(control.sent().is_empty());
    assert!(!task.is_finished());

    control.set_ready(true);
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
    assert_eq!(
      control.sent(),
      vec![b"one".to_vec(), b"two".to_vec(), b"gone".to_vec()]
    );

    shutdown.cancel();
  }

  struct FaultProto {
    observed: Arc<AtomicUsize>,
  }

  impl Protocol for FaultProto {
    type Command = ();
    type Error = io::Error;
    const NAME: &'static str = "test:fault";
  }

  impl DatagramProtocol for FaultProto {
    const INPUT_SIZE: usize = 1024;
    const OUTPUT_SIZE: usize = 1024;

    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      match input {
        Input::Opened => {
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"retry"));
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"fault"));
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"partial"));
          let _ = ctx.write_bytes(peer(), Payload::from_static(b"last"));
        },
        Input::Message { peer: from, payload } => {
          self.observed.fetch_add(1, Ordering::SeqCst);
          let _ = ctx.write_bytes(from, payload);
        },
        _ => {},
      }
      Ok(())
    }
  }

  #[tokio::test]
  async fn send_faults_drop_only_the_affected_datagram() {
    let observed = Arc::new(AtomicUsize::new(0));
    let (transport, control) = fake_transport(true);
    control.inject_fault(Fault::Error(ErrorKind::PermissionDenied));
    control.inject_fault(Fault::Partial(2));
    let (task, shutdown) =
      spawn_driver(FaultProto { observed: observed.clone() }, transport);

    wait_until(|| control.sent().len() == 2).await;
    assert_eq!(control.sent(), vec![b"partial".to_vec(), b"last".to_vec()]);

    control.inject_fault(Fault::Error(ErrorKind::Interrupted));
    control.inject(b"after");
    wait_until(|| observed.load(Ordering::SeqCst) == 1).await;
    wait_until(|| control.sent().len() == 3).await;
    assert_eq!(
      control.sent(),
      vec![b"partial".to_vec(), b"last".to_vec(), b"after".to_vec()]
    );
    assert!(!task.is_finished());

    stop_driver(shutdown, task).await;
  }

  struct PaceProto {
    remaining: usize,
    polls: Arc<AtomicUsize>,
  }

  impl Protocol for PaceProto {
    type Command = ();
    type Error = io::Error;
    const NAME: &'static str = "test:poll-progress";
  }

  impl DatagramProtocol for PaceProto {
    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      match input {
        Input::Opened => self.remaining = 3,
        Input::Message { peer: from, .. } => {
          let _ = ctx.write_bytes(from, Payload::from_static(b"ack"));
        },
        _ => {},
      }
      Ok(())
    }

    fn poll(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>, _waker: &Waker,
    ) -> Result<Pace, Self::Error> {
      self.polls.fetch_add(1, Ordering::SeqCst);
      if self.remaining == 0 {
        return Ok(Pace::Idle);
      }

      let _ = ctx.write_bytes(peer(), Payload::from_static(b"chunk"));
      self.remaining -= 1;
      Ok(Pace::Continue)
    }
  }

  #[tokio::test]
  async fn pace_continue_and_idle_control_polling() {
    let polls = Arc::new(AtomicUsize::new(0));
    let (transport, control) = fake_transport(true);
    let (task, shutdown) =
      spawn_driver(PaceProto { remaining: 0, polls: polls.clone() }, transport);

    wait_until(|| {
      control.sent().len() == 3 && polls.load(Ordering::SeqCst) >= 4
    })
    .await;
    assert_eq!(polls.load(Ordering::SeqCst), 4);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(polls.load(Ordering::SeqCst), 4);

    control.inject(b"ping");
    wait_until(|| control.sent().len() == 4).await;
    assert_eq!(control.sent()[3], b"ack");

    stop_driver(shutdown, task).await;
  }
}
