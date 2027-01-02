use std::{
  collections::VecDeque,
  fs::File,
  future::Future,
  io::{self, ErrorKind, IoSlice},
  net::SocketAddr,
  pin::Pin,
  sync::Arc,
  task::{Poll, Waker},
  time::Instant,
};

use bytes::BytesMut;
use logger::error;
use network::stream::{ReadHalf, Stream, WriteHalf};
use protocol::{
  CommandCell, Pace, Payload, Spawner, Task, TimerId,
  effect::{Effect, Effects},
  stream::{
    Context, Input, StreamProtocol,
    close::{self, CloseMode},
    output::*,
  },
};
use sync::{CancellationToken, activity_tracker::ActivityTracker};
use tokio::time::{Instant as TokioInstant, Sleep, sleep_until};

use crate::timer::TimerSet;

/// Maximum bytes a single `settle` turn may push to the transport.
const WRITE_TURN_BUDGET: u64 = 2 * 1024 * 1024;
/// Maximum bytes requested from a single zero-copy send call.
const FILE_CHUNK_MAX: u64 = 2 * 1024 * 1024;
/// Size of one fallback positional-read chunk.
const COPY_CHUNK: usize = 64 * 1024;

type CopyResult = Result<io::Result<Vec<u8>>, tokio::task::JoinError>;

/// A [`Spawner`] backed by Tokio.
#[derive(Clone, Copy, Debug, Default)]
struct TokioSpawner;

impl Spawner for TokioSpawner {
  fn spawn(&self, task: Task) {
    tokio::spawn(task.into_future());
  }
}

pub async fn drive_stream<P: StreamProtocol, S: Stream>(
  protocol: P, shutdown_token: CancellationToken,
  connection_count: Arc<ActivityTracker>, stream: S,
) {
  let peer = match stream.peer_addr() {
    Ok(peer) => peer,
    Err(e) => {
      error!("Unable to get peer address: {}", e);
      return;
    },
  };

  connection_count.acquire();
  StreamDriver::new(protocol, peer, stream).run(&shutdown_token).await;
  connection_count.release();
}

/// Whether the driver should keep running or leave the loop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
  Continue,
  Stop,
}

/// The one thing that woke the driver for this iteration.
enum Wake<C, E> {
  Data(usize),
  Eof,
  Failed(io::Error),
  Timer(TimerId),
  Writable,
  Command(Option<C>),
  /// The protocol asked to run again soon, or produced output while waiting.
  ProtocolContinue,
  /// The protocol has no outstanding work until new input arrives.
  ProtocolIdle,
  ProtocolError(E),
  /// The fallback file-copy task completed.
  CopyReady(CopyResult),
  Shutdown,
}

fn is_retryable(e: &io::Error) -> bool {
  matches!(
    e.kind(),
    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
  )
}

/// The read and write halves of one connection.
struct Io<S: Stream> {
  read: S::ReadHalf,
  write: S::WriteHalf,
}

struct FileProgress {
  file: Arc<File>,
  offset: u64,
  remaining: u64,
  fallback: bool,
}

enum PendingPart {
  Bytes(Payload),
  File(FileProgress),
}

impl PendingPart {
  fn is_empty(&self) -> bool {
    match self {
      Self::Bytes(bytes) => bytes.is_empty(),
      Self::File(file) => file.remaining == 0,
    }
  }
}

/// The protocol instance together with the output buffer it writes into.
struct Proto<P: StreamProtocol> {
  peer: SocketAddr,
  state: P,
  output: Output,
  effects: Effects<CloseMode>,
}

impl<P: StreamProtocol> Proto<P> {
  fn new(state: P, peer: SocketAddr) -> Self {
    Self {
      peer,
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
    self.output.drain_parts(|part| pending.push_part(part))
  }
}

/// Outcome of one non-blocking attempt to drain the pending write queue.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TryWrite {
  /// The queue was drained completely.
  Drained,
  /// The transport would block; wait for writability before retrying.
  WouldBlock,
  /// The turn budget was exhausted; yield and continue next turn.
  BudgetExhausted,
  /// Waiting for a fallback file-read task to finish.
  CopyPending,
}

/// The buffers queued for the write half and their watermarks.
struct Pending {
  queue: VecDeque<PendingPart>,
  queued_bytes: usize,
  low_watermark: usize,
  high_watermark: usize,
  /// In-flight fallback read for the front file, if any.
  copy_file_task: Option<tokio::task::JoinHandle<io::Result<Vec<u8>>>>,
}

impl Pending {
  fn new(output_size: usize) -> Self {
    let low_watermark = output_size / 5;
    let high_watermark = (output_size - low_watermark).max(1);

    Self {
      queue: VecDeque::new(),
      queued_bytes: 0,
      low_watermark,
      high_watermark,
      copy_file_task: None,
    }
  }

  fn clear(&mut self) {
    self.queue.clear();
    self.queued_bytes = 0;
    self.copy_file_task = None;
  }

  fn has_sendable_output(&self) -> bool {
    if self.copy_file_task.is_some() {
      return false;
    }
    self.queue.iter().any(|part| !part.is_empty())
  }

  fn push_part(&mut self, part: OutputPart) {
    match part {
      OutputPart::Payload(bytes) => {
        if bytes.is_empty() {
          return;
        }
        self.queued_bytes = self.queued_bytes.saturating_add(bytes.len());
        self.queue.push_back(PendingPart::Bytes(bytes));
      },
      OutputPart::File(slice) => {
        if slice.is_empty() {
          return;
        }
        let add = usize::try_from(slice.len).unwrap_or(usize::MAX);
        self.queued_bytes = self.queued_bytes.saturating_add(add);
        self.queue.push_back(PendingPart::File(FileProgress {
          file: slice.fd,
          offset: slice.offset,
          remaining: slice.len,
          fallback: false,
        }));
      },
    }
  }

  fn try_write<W: WriteHalf>(
    &mut self, dst: &mut W, budget: &mut u64,
  ) -> io::Result<TryWrite> {
    const MAX_IOVECS: usize = 16;

    loop {
      while matches!(self.queue.front(), Some(part) if part.is_empty()) {
        self.queue.pop_front();
      }

      if self.queue.is_empty() {
        return Ok(TryWrite::Drained);
      }

      if self.copy_file_task.is_some() {
        return Ok(TryWrite::CopyPending);
      }

      if *budget == 0 {
        return Ok(TryWrite::BudgetExhausted);
      }

      if matches!(self.queue.front(), Some(PendingPart::Bytes(_))) {
        let mut bufs = [IoSlice::new(&[]); MAX_IOVECS];
        let mut count = 0;
        let mut allowed = usize::try_from(*budget).unwrap_or(usize::MAX);

        for part in &self.queue {
          let PendingPart::Bytes(bytes) = part else {
            break;
          };
          if bytes.is_empty() {
            continue;
          }
          if count == MAX_IOVECS || allowed == 0 {
            break;
          }

          let take = bytes.len().min(allowed);
          bufs[count] = IoSlice::new(&bytes[..take]);
          allowed -= take;
          count += 1;
        }

        let written = match dst.try_write_vectored(&bufs[..count]) {
          Ok(0) => {
            return Err(io::Error::new(
              ErrorKind::WriteZero,
              "try_write_vectored returned 0",
            ));
          },
          Ok(n) => n,
          Err(e) if e.kind() == ErrorKind::WouldBlock => {
            return Ok(TryWrite::WouldBlock);
          },
          Err(e) => return Err(e),
        };

        self.consume_written(written);
        *budget -= written as u64;
        continue;
      }

      let mut fallback = false;
      let mut sent = None;
      {
        let Some(PendingPart::File(file)) = self.queue.front_mut() else {
          unreachable!("front was checked to be a file");
        };

        if file.fallback {
          fallback = true;
        } else {
          let want = file.remaining.min(*budget).min(FILE_CHUNK_MAX);
          match dst.try_send_file(&file.file, file.offset, want) {
            Ok(0) => {
              return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "sendfile returned 0",
              ));
            },
            Ok(n) => {
              let n = n as u64;
              file.offset = file.offset.checked_add(n).ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidInput, "file offset overflow")
              })?;
              file.remaining -= n;
              sent = Some((n, file.remaining == 0));
            },
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
              return Ok(TryWrite::WouldBlock);
            },
            Err(e) if e.kind() == ErrorKind::Unsupported => {
              file.fallback = true;
              fallback = true;
            },
            Err(e) => return Err(e),
          }
        }
      }

      if let Some((n, done)) = sent {
        let n = n as usize;
        self.queued_bytes = self.queued_bytes.saturating_sub(n);
        *budget -= n as u64;
        if done {
          self.queue.pop_front();
        }
        continue;
      }

      if fallback {
        self.start_copy()?;
        return Ok(TryWrite::CopyPending);
      }
    }
  }

  fn start_copy(&mut self) -> io::Result<()> {
    if self.copy_file_task.is_some() {
      return Ok(());
    }

    let (file, offset, len) = {
      let Some(PendingPart::File(file)) = self.queue.front() else {
        return Err(io::Error::new(
          ErrorKind::InvalidInput,
          "no file at the front of pending queue",
        ));
      };
      let len = file.remaining.min(COPY_CHUNK as u64) as usize;
      (Arc::clone(&file.file), file.offset, len)
    };

    if len == 0 {
      return Ok(());
    }

    self.copy_file_task = Some(tokio::task::spawn_blocking(move || {
      let mut buf = vec![0_u8; len];
      read_exact_at(&file, offset, &mut buf)?;
      Ok(buf)
    }));

    Ok(())
  }

  fn install_copied_chunk(&mut self, data: Vec<u8>) -> io::Result<()> {
    if data.is_empty() {
      return Err(io::Error::new(
        ErrorKind::UnexpectedEof,
        "file ended before declared length",
      ));
    }

    let n = data.len() as u64;
    let done = {
      let Some(PendingPart::File(file)) = self.queue.front_mut() else {
        return Err(io::Error::new(
          ErrorKind::InvalidInput,
          "no file at the front of pending queue",
        ));
      };

      if n > file.remaining {
        return Err(io::Error::new(
          ErrorKind::InvalidInput,
          "copied chunk exceeds remaining file length",
        ));
      }

      file.offset = file.offset.checked_add(n).ok_or_else(|| {
        io::Error::new(ErrorKind::InvalidInput, "file offset overflow")
      })?;
      file.remaining -= n;
      file.remaining == 0
    };

    if done {
      self.queue.pop_front();
    }
    self.queue.push_front(PendingPart::Bytes(Payload::from(data)));

    Ok(())
  }

  /// Removes `written` bytes from the front of the queue, splitting the
  /// front payload when only part of it was accepted.
  fn consume_written(&mut self, mut written: usize) {
    while written > 0 {
      let Some(front) = self.queue.front_mut() else {
        break;
      };

      if front.is_empty() {
        self.queue.pop_front();
        continue;
      }

      match front {
        PendingPart::Bytes(bytes) => {
          if written >= bytes.len() {
            written -= bytes.len();
            self.queued_bytes = self.queued_bytes.saturating_sub(bytes.len());
            self.queue.pop_front();
          } else {
            self.queued_bytes = self.queued_bytes.saturating_sub(written);
            *bytes = bytes.slice(written..);
            written = 0;
          }
        },
        PendingPart::File(_) => break,
      }
    }
  }

  /// Writes the whole queue using batched vectored writes and zero-copy file
  /// sends, waiting for writability whenever the transport would block.
  async fn drain<W: WriteHalf>(&mut self, dst: &mut W) -> io::Result<()> {
    const MAX_IOVECS: usize = 16;

    loop {
      if let Some(copy) = self.copy_file_task.take() {
        let data = copy.await.map_err(|e| {
          io::Error::other(format!("file copy task failed: {e}"))
        })??;
        self.install_copied_chunk(data)?;
      }

      while matches!(self.queue.front(), Some(part) if part.is_empty()) {
        self.queue.pop_front();
      }

      if self.queue.is_empty() {
        return Ok(());
      }

      match self.queue.front() {
        Some(PendingPart::Bytes(_)) => {
          let mut bufs = [IoSlice::new(&[]); MAX_IOVECS];
          let mut count = 0;
          for part in &self.queue {
            let PendingPart::Bytes(bytes) = part else {
              break;
            };
            if bytes.is_empty() {
              continue;
            }
            if count == MAX_IOVECS {
              break;
            }
            bufs[count] = IoSlice::new(bytes);
            count += 1;
          }

          match dst.try_write_vectored(&bufs[..count]) {
            Ok(0) => {
              return Err(io::Error::new(
                ErrorKind::WriteZero,
                "try_write_vectored returned 0",
              ));
            },
            Ok(written) => self.consume_written(written),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
              dst.writable().await?
            },
            Err(e) => return Err(e),
          }
        },
        Some(PendingPart::File(_)) => {
          let mut fallback = false;
          let mut sent = None;
          let mut would_block = false;
          {
            let Some(PendingPart::File(file)) = self.queue.front_mut() else {
              unreachable!("front was checked to be a file");
            };

            if file.fallback {
              fallback = true;
            } else {
              let want = file.remaining.min(FILE_CHUNK_MAX);
              match dst.try_send_file(&file.file, file.offset, want) {
                Ok(0) => {
                  return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "sendfile returned 0",
                  ));
                },
                Ok(n) => {
                  let n = n as u64;
                  file.offset =
                    file.offset.checked_add(n).ok_or_else(|| {
                      io::Error::new(
                        ErrorKind::InvalidInput,
                        "file offset overflow",
                      )
                    })?;
                  file.remaining -= n;
                  sent = Some((n, file.remaining == 0));
                },
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                  would_block = true;
                },
                Err(e) if e.kind() == ErrorKind::Unsupported => {
                  file.fallback = true;
                  fallback = true;
                },
                Err(e) => return Err(e),
              }
            }
          }

          if would_block {
            dst.writable().await?;
            continue;
          }

          if let Some((n, done)) = sent {
            let n = n as usize;
            self.queued_bytes = self.queued_bytes.saturating_sub(n);
            if done {
              self.queue.pop_front();
            }
            continue;
          }

          if fallback {
            self.start_copy()?;
          }
        },
        None => unreachable!("queue was checked to be non-empty"),
      }
    }
  }
}

fn read_exact_at(
  file: &File, mut offset: u64, mut buf: &mut [u8],
) -> io::Result<()> {
  while !buf.is_empty() {
    let n = read_at(file, buf, offset)?;
    if n == 0 {
      return Err(io::Error::new(
        ErrorKind::UnexpectedEof,
        "file ended before declared length",
      ));
    }
    offset = offset.checked_add(n as u64).ok_or_else(|| {
      io::Error::new(ErrorKind::InvalidInput, "file offset overflow")
    })?;
    let (_, rest) = buf.split_at_mut(n);
    buf = rest;
  }
  Ok(())
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
  use std::os::unix::fs::FileExt;
  file.read_at(buf, offset)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
  use std::os::windows::fs::FileExt;
  file.seek_read(buf, offset)
}

#[cfg(not(any(unix, windows)))]
fn read_at(_: &File, _: &mut [u8], _: u64) -> io::Result<usize> {
  Err(io::Error::from(ErrorKind::Unsupported))
}

/// Drives one stream connection: waits for whichever source becomes ready,
/// feeds the event to the protocol and applies the effects it produced.
///
/// The wait is a race between independent sources, each gated on its own
/// condition. Backpressure never blocks the whole wait, so a paused read does
/// not stop writes, timers or the protocol's own work.
struct StreamDriver<P: StreamProtocol, S: Stream> {
  io: Io<S>,
  proto: Proto<P>,
  buf: BytesMut,
  pending: Pending,
  timers: TimerSet,
  sleep: Option<Pin<Box<Sleep>>>,
  sleep_for: Option<(Instant, TimerId)>,
  commands: CommandCell<P::Command>,
  spawner: TokioSpawner,
  /// The protocol asked to stop reading (flow control, upgrade, ...).
  input_paused: bool,
  /// Queued bytes crossed the high watermark; stop reading and producing.
  output_blocked: bool,
  /// The last non-blocking write hit `WouldBlock`; retry only after the write
  /// half reports writable again.
  write_blocked: bool,
  /// The read half reached a terminal state.
  read_done: bool,
  /// The write half has been shut down.
  write_closed: bool,
  /// `Input::Closed` has been delivered; it is always the last event.
  closed_delivered: bool,
  /// The protocol reported having no outstanding work, so polling it again
  /// would only burn CPU until it receives new input.
  protocol_idle: bool,
  /// `Input::Opened` is delivered exactly once, before the first wait.
  opened: bool,
}

impl<P: StreamProtocol, S: Stream> StreamDriver<P, S> {
  fn new(protocol: P, peer: SocketAddr, stream: S) -> Self {
    let (read, write) = stream.split();

    Self {
      io: Io { read, write },
      proto: Proto::new(protocol, peer),
      // Allocated on the first read attempt so idle connections do not hold
      // an input buffer.
      buf: BytesMut::new(),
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
      read_done: false,
      write_closed: false,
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
  /// protocol, then apply the effects and advance the write side.
  async fn tick<F: Future<Output = ()>>(
    &mut self, shutdown_wait: Pin<&mut F>,
  ) -> Flow {
    if !self.opened {
      self.opened = true;
      if self.feed(Input::Opened) == Flow::Stop {
        return Flow::Stop;
      }

      let (flush, close_mode) = self.apply_effects();
      return self.settle(flush, close_mode).await;
    }

    let flow = match self.next_event(shutdown_wait).await {
      Wake::Shutdown => Flow::Stop,
      Wake::Writable => {
        self.write_blocked = false;
        Flow::Continue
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
      Wake::CopyReady(result) => match result {
        Ok(Ok(data)) => match self.pending.install_copied_chunk(data) {
          Ok(()) => Flow::Continue,
          Err(e) => {
            error!("An unrecoverable error occurred when copying file: {}", e);
            Flow::Stop
          },
        },
        Ok(Err(e)) => {
          error!("An unrecoverable error occurred when reading file: {}", e);
          Flow::Stop
        },
        Err(e) => {
          error!("The file copy task failed: {}", e);
          Flow::Stop
        },
      },
      Wake::Command(command) => match command {
        Some(command) => self.feed(Input::Command(command)),
        None => Flow::Continue,
      },
      Wake::Data(bytes_read) => {
        let data = Payload::from(self.buf.split_to(bytes_read).freeze());
        self.feed(Input::Data(data))
      },
      Wake::Eof => {
        // EOF: `Data` must never carry an empty payload, so report the peer
        // close through `Closed` instead of an empty `Data`.
        self.mark_read_done();
        self.feed(Input::Closed(close::CloseReason::PeerClose))
      },
      Wake::Failed(e) => {
        let reason = match e.kind() {
          ErrorKind::ConnectionReset => close::CloseReason::PeerReset,
          ErrorKind::ConnectionAborted => close::CloseReason::PeerClose,
          _ => close::CloseReason::TransportError,
        };

        self.mark_read_done();
        self.feed(Input::Closed(reason))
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
      - Set `flush` flag
      - Set `read_pause` flag
      - Set timers
      - Process close logic
    */
    let (flush, close_mode) = self.apply_effects();
    self.settle(flush, close_mode).await
  }

  /// Races every event source. Each branch carries its own precondition, so
  /// backpressure on one direction cannot stall the others.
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

      let can_read =
        !self.input_paused && !self.output_blocked && !self.read_done;
      if can_read {
        let input_size = P::INPUT_SIZE.max(1);
        if self.buf.capacity() != input_size {
          debug_assert!(self.buf.is_empty());
          self.buf = BytesMut::with_capacity(input_size);
        }
      }

      let Self {
        io,
        proto,
        buf,
        pending,
        sleep,
        commands,
        input_paused,
        output_blocked,
        read_done,
        write_closed,
        closed_delivered,
        protocol_idle,
        ..
      } = self;
      let Io { read, write } = &mut *io;

      let can_read = !*input_paused && !*output_blocked && !*read_done;
      let can_poll = !*output_blocked && !*protocol_idle;
      let can_write = !*write_closed && pending.has_sendable_output();
      let can_command = commands.is_active();

      let wake = tokio::select! {
        result = read.read_buf(buf), if can_read => match result {
          Ok(0) => Wake::Eof,
          Ok(bytes_read) => Wake::Data(bytes_read),
          Err(e) => Wake::Failed(e),
        },
        wake = std::future::poll_fn(|cx| {
          let copy_ready = pending.copy_file_task.as_mut().and_then(|copy| {
            match Pin::new(copy).poll(cx) {
              Poll::Ready(result) => Some(result),
              Poll::Pending => None,
            }
          });
          if let Some(result) = copy_ready {
            pending.copy_file_task = None;
            return Poll::Ready(Wake::CopyReady(result));
          }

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
        _ = write.writable(), if can_write => Wake::Writable,
      };

      match wake {
        Wake::Failed(e) if is_retryable(&e) => continue,
        wake => return wake,
      }
    }
  }

  /// Applies the state changes that follow a protocol step and advances the
  /// write side.
  async fn settle(
    &mut self, flush: bool, close_mode: Option<CloseMode>,
  ) -> Flow {
    if self.handle_close(close_mode).await == Flow::Stop {
      return Flow::Stop;
    }

    let (flow, yield_now) = self.try_write();
    if flow == Flow::Stop {
      return Flow::Stop;
    }

    if flush {
      self.flush().await;
    }

    if yield_now {
      tokio::task::yield_now().await;
    }

    if self.read_done && self.write_closed {
      return Flow::Stop;
    }

    // The peer closed its write side and the protocol has finished every
    // outstanding task. Drain the remaining output and shut down the write
    // half; work spawned before the close may still need to produce a response.
    if self.read_done
      && !self.write_closed
      && self.closed_delivered
      && self.protocol_idle
    {
      self.finish().await;
      return Flow::Stop;
    }

    Flow::Continue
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

  fn mark_read_done(&mut self) {
    self.read_done = true;
    self.closed_delivered = true;
    self.timers.clear();
  }

  /// Applies the effects recorded by the protocol and returns the flush flag
  /// together with the merged close request (if any).
  fn apply_effects(&mut self) -> (bool, Option<CloseMode>) {
    let mut flush = false;
    let mut close: Option<CloseMode> = None;

    for effect in self.proto.effects.drain() {
      match effect {
        Effect::Flush => flush = true,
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

    (flush, close)
  }

  /// Writes as much pending data as the socket accepts and refreshes the
  /// watermarks. Returns the driver flow and whether the task should yield
  /// before continuing the next turn.
  fn try_write(&mut self) -> (Flow, bool) {
    if self.write_closed {
      self.pending.clear();
      self.write_blocked = false;
      return (Flow::Continue, false);
    }

    if self.write_blocked {
      self.refresh_backpressure();
      return (Flow::Continue, false);
    }

    let mut budget = WRITE_TURN_BUDGET;
    let (flow, yield_now) = match self
      .pending
      .try_write(&mut self.io.write, &mut budget)
    {
      Ok(TryWrite::Drained) => {
        self.write_blocked = false;
        (Flow::Continue, false)
      },
      Ok(TryWrite::WouldBlock) => {
        self.write_blocked = true;
        (Flow::Continue, false)
      },
      Ok(TryWrite::BudgetExhausted) => {
        self.write_blocked = false;
        (Flow::Continue, true)
      },
      Ok(TryWrite::CopyPending) => {
        self.write_blocked = false;
        (Flow::Continue, false)
      },
      Err(e) => {
        match e.kind() {
          ErrorKind::WriteZero => {
            error!("It seems that a stream cannot accept any bytes");
          },
          _ => {
            error!(
              "An unrecoverable error occurred when writing bytes into stream: {}",
              e
            );
          },
        }

        (Flow::Stop, false)
      },
    };

    if flow == Flow::Continue {
      self.refresh_backpressure();
    }
    (flow, yield_now)
  }

  /// Updates the backpressure flag from the current queued byte count.
  fn refresh_backpressure(&mut self) {
    self.output_blocked =
      if self.pending.queued_bytes >= self.pending.high_watermark {
        true
      } else if self.pending.queued_bytes <= self.pending.low_watermark {
        false
      } else {
        self.output_blocked
      };
  }

  async fn handle_close(&mut self, mode: Option<CloseMode>) -> Flow {
    match mode {
      None => Flow::Continue,
      Some(CloseMode::Abort) => {
        self.timers.clear();
        if !self.closed_delivered {
          self.closed_delivered = true;
          let _ = self.feed(Input::Closed(close::CloseReason::LocalClose));
        }

        self.pending.clear();
        self.write_blocked = false;
        self.write_closed = true;
        Flow::Stop
      },
      Some(CloseMode::Half) => {
        if self.write_closed {
          return Flow::Continue;
        }

        if let Err(e) = self.pending.drain(&mut self.io.write).await {
          error!(
            "An unrecoverable error occurred when writing bytes into stream: {}",
            e
          );
          return Flow::Stop;
        }
        self.pending.clear();
        self.write_blocked = false;
        if let Err(e) = self.io.write.flush().await {
          error!("An unrecoverable error occurred when flushing: {}", e);
        }
        if let Err(e) = self.io.write.shutdown().await {
          error!("An unrecoverable error occurred when shutting down: {}", e);
        }

        self.write_closed = true;
        self.output_blocked = false;

        if self.read_done { Flow::Stop } else { Flow::Continue }
      },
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

        if let Err(e) = self.pending.drain(&mut self.io.write).await {
          error!(
            "An unrecoverable error occurred when writing bytes into stream: {}",
            e
          );
          return Flow::Stop;
        }
        self.pending.clear();
        self.write_blocked = false;
        if let Err(e) = self.io.write.flush().await {
          error!("An unrecoverable error occurred when flushing: {}", e);
        }
        if let Err(e) = self.io.write.shutdown().await {
          error!("An unrecoverable error occurred when shutting down: {}", e);
        }

        self.write_closed = true;
        self.read_done = true;
        Flow::Stop
      },
    }
  }

  async fn flush(&mut self) {
    if let Err(e) = self.io.write.flush().await {
      error!("An unrecoverable error occurred when flushing: {}", e);
      if !self.closed_delivered {
        self.closed_delivered = true;
        self.timers.clear();
        let _ = self.feed(Input::Closed(close::CloseReason::LocalClose));
      }
    }
  }

  async fn finish(&mut self) {
    self.timers.clear();
    if let Err(e) = self.pending.drain(&mut self.io.write).await {
      error!(
        "An unrecoverable error occurred when writing bytes into stream: {}",
        e
      );
    }
    self.pending.clear();
    self.write_blocked = false;
    if let Err(e) = self.io.write.flush().await {
      error!("An unrecoverable error occurred when flushing: {}", e);
    }
    if let Err(e) = self.io.write.shutdown().await {
      error!("An unrecoverable error occurred when shutting down: {}", e);
    }
    self.write_closed = true;
  }
}

#[cfg(test)]
mod tests {
  use std::{
    fs::{self, File},
    io::{self, IoSlice},
    net::SocketAddr,
    path::PathBuf,
    sync::{
      Arc, Mutex,
      atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
  };

  use bytes::BytesMut;
  use network::stream::{ReadHalf, Stream, WriteHalf};
  use protocol::{
    Pace, Payload, Protocol,
    stream::{
      Context as ProtoContext, FileSlice, Input, StreamProtocol,
      close::CloseMode, output::OutputPart,
    },
  };
  use sync::{CancellationToken, activity_tracker::ActivityTracker};
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  use super::{COPY_CHUNK, Pending, TryWrite, WRITE_TURN_BUDGET, drive_stream};

  #[derive(Default)]
  struct StreamProto {
    remaining: Option<Payload>,
    response: Option<Payload>,
    commands: Option<protocol::CommandSender<&'static str>>,
  }

  impl Protocol for StreamProto {
    type Command = &'static str;
    type Error = std::io::Error;
    const NAME: &'static str = "test:stream";
  }

  impl StreamProtocol for StreamProto {
    const INPUT_SIZE: usize = 16 * 1024;
    const OUTPUT_SIZE: usize = 16 * 1024;

    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      match input {
        Input::Opened => {
          self.commands = Some(ctx.command_sender());
          if let Some(remaining) = self.remaining.as_mut() {
            ctx.write_bytes(remaining);
          }
        },
        Input::Command("ping") => {
          let _ = ctx.write_bytes_all(Payload::from_static(b"pong"));
          ctx.flush();
          ctx.close(CloseMode::Graceful);
        },
        Input::Command(_) => {},
        Input::Data(data) => {
          self.response = Some(data);
        },
        Input::Closed(protocol::stream::close::CloseReason::PeerClose) => {
          if let Some(response) = self.response.take() {
            let _ = ctx.write_bytes_all(response);
          }
          ctx.close(CloseMode::Half);
        },
        Input::Closed(_) => {},
        Input::Timer(_) => {},
      }

      Ok(())
    }

    fn poll(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      _waker: &std::task::Waker,
    ) -> Result<Pace, Self::Error> {
      if let Some(remaining) = self.remaining.as_mut() {
        ctx.write_bytes(remaining);

        if !remaining.is_empty() {
          return Ok(Pace::Continue);
        }

        self.remaining = None;
        ctx.close(CloseMode::Graceful);
      }

      Ok(Pace::Idle)
    }
  }

  async fn connected_pair() -> (tokio::net::TcpStream, tokio::net::TcpStream) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();
    (client, server)
  }

  fn spawn_driver(
    protocol: StreamProto, stream: tokio::net::TcpStream,
  ) -> (tokio::task::JoinHandle<()>, CancellationToken) {
    let shutdown = CancellationToken::new();
    let handle = shutdown.clone();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn(async move {
      drive_stream(
        protocol,
        shutdown,
        tracker,
        network::transport::tcp::TcpStream::new(stream),
      )
      .await;
    });
    (task, handle)
  }

  #[tokio::test]
  async fn streaming_output_larger_than_one_budget_is_delivered() {
    let (mut client, server) = connected_pair().await;
    let payload = vec![b'x'; 40 * 1024];
    let protocol = StreamProto {
      remaining: Some(Payload::from(payload.clone())),
      ..Default::default()
    };
    let (task, _shutdown) = spawn_driver(protocol, server);

    let mut received = Vec::new();
    let mut buf = [0_u8; 1024];
    loop {
      match tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf))
        .await
      {
        Ok(Ok(0)) => break,
        Ok(Ok(n)) => {
          received.extend_from_slice(&buf[..n]);
          if received.len() == payload.len() {
            break;
          }
        },
        _ => break,
      }
    }

    assert_eq!(received, payload);
    task.abort();
    let _ = task.await;
  }

  #[tokio::test]
  async fn half_close_delivers_response_after_peer_eof() {
    let (mut client, server) = connected_pair().await;
    let protocol = StreamProto::default();
    let (task, _shutdown) = spawn_driver(protocol, server);

    client.write_all(b"hello").await.unwrap();
    client.shutdown().await.unwrap();

    let mut received = Vec::new();
    tokio::time::timeout(
      Duration::from_secs(2),
      client.read_to_end(&mut received),
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(received, b"hello");
    let _ = task.await;
  }

  #[tokio::test]
  async fn spawned_command_wakes_the_protocol_loop() {
    struct SpawnProto;
    impl Protocol for SpawnProto {
      type Command = &'static str;
      type Error = std::io::Error;
      const NAME: &'static str = "test:spawn";
    }
    impl StreamProtocol for SpawnProto {
      const INPUT_SIZE: usize = 16 * 1024;
      const OUTPUT_SIZE: usize = 16 * 1024;

      fn step(
        &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
        input: Input<Self::Command>,
      ) -> Result<(), Self::Error> {
        match input {
          Input::Opened => {
            ctx.spawn_command(async {
              tokio::time::sleep(Duration::from_millis(10)).await;
              "ready"
            });
          },
          Input::Command("ready") => {
            let _ = ctx.write_bytes_all(Payload::from_static(b"done"));
            ctx.flush();
            ctx.close(CloseMode::Graceful);
          },
          _ => {},
        }
        Ok(())
      }
    }

    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn(async move {
      drive_stream(
        SpawnProto,
        shutdown,
        tracker,
        network::transport::tcp::TcpStream::new(server),
      )
      .await;
    });

    let mut received = Vec::new();
    tokio::time::timeout(
      Duration::from_secs(2),
      client.read_to_end(&mut received),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(received, b"done");
    let _ = task.await;
  }

  #[tokio::test]
  async fn async_command_completes_after_peer_eof() {
    #[derive(Default)]
    struct DeferredProto {
      waiting: bool,
    }

    impl Protocol for DeferredProto {
      type Command = &'static str;
      type Error = std::io::Error;
      const NAME: &'static str = "test:deferred";
    }

    impl StreamProtocol for DeferredProto {
      fn step(
        &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
        input: Input<Self::Command>,
      ) -> Result<(), Self::Error> {
        match input {
          Input::Data(_) if !self.waiting => {
            self.waiting = true;
            ctx.spawn_command(async {
              tokio::time::sleep(Duration::from_millis(20)).await;
              "done"
            });
          },
          Input::Command("done") => {
            self.waiting = false;
            let _ = ctx.write_bytes_all(Payload::from_static(b"done"));
            ctx.flush();
          },
          _ => {},
        }
        Ok(())
      }

      fn poll(
        &mut self, _ctx: &mut ProtoContext<'_, Self::Command>,
        _waker: &std::task::Waker,
      ) -> Result<Pace, Self::Error> {
        if self.waiting { Ok(Pace::Waiting) } else { Ok(Pace::Idle) }
      }
    }

    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn(async move {
      drive_stream(
        DeferredProto::default(),
        shutdown,
        tracker,
        network::transport::tcp::TcpStream::new(server),
      )
      .await;
    });

    client.write_all(b"request").await.unwrap();
    client.shutdown().await.unwrap();

    let mut received = Vec::new();
    tokio::time::timeout(
      Duration::from_secs(2),
      client.read_to_end(&mut received),
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(received, b"done");
    let _ = task.await;
  }

  #[tokio::test]
  async fn waiting_with_produced_output_is_settled_before_sleep() {
    #[derive(Default)]
    struct EmitOnceProto {
      emitted: bool,
    }

    impl Protocol for EmitOnceProto {
      type Command = ();
      type Error = io::Error;
      const NAME: &'static str = "test:emit-once-waiting";
    }

    impl StreamProtocol for EmitOnceProto {
      fn step(
        &mut self, _ctx: &mut ProtoContext<'_, Self::Command>,
        _input: Input<Self::Command>,
      ) -> Result<(), Self::Error> {
        Ok(())
      }

      fn poll(
        &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
        _waker: &std::task::Waker,
      ) -> Result<Pace, Self::Error> {
        if !self.emitted {
          self.emitted = true;
          let _ = ctx.write_bytes_all(Payload::from_static(b"chunk"));
        }
        Ok(Pace::Waiting)
      }
    }

    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn(async move {
      drive_stream(
        EmitOnceProto::default(),
        token,
        tracker,
        network::transport::tcp::TcpStream::new(server),
      )
      .await;
    });

    let mut buf = [0_u8; 5];
    tokio::time::timeout(Duration::from_secs(2), client.read_exact(&mut buf))
      .await
      .unwrap()
      .unwrap();
    assert_eq!(&buf, b"chunk");

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
  }

  #[tokio::test]
  async fn continuous_continue_does_not_starve_reads_or_shutdown() {
    struct BusyProto {
      reads: Arc<AtomicUsize>,
    }

    impl Protocol for BusyProto {
      type Command = ();
      type Error = io::Error;
      const NAME: &'static str = "test:continuous-continue";
    }

    impl StreamProtocol for BusyProto {
      fn step(
        &mut self, _ctx: &mut ProtoContext<'_, Self::Command>,
        input: Input<Self::Command>,
      ) -> Result<(), Self::Error> {
        if matches!(input, Input::Data(_)) {
          self.reads.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
      }

      fn poll(
        &mut self, _ctx: &mut ProtoContext<'_, Self::Command>,
        _waker: &std::task::Waker,
      ) -> Result<Pace, Self::Error> {
        Ok(Pace::Continue)
      }
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn({
      let reads = Arc::clone(&reads);
      async move {
        drive_stream(
          BusyProto { reads },
          token,
          tracker,
          network::transport::tcp::TcpStream::new(server),
        )
        .await;
      }
    });

    client.write_all(b"x").await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
      while reads.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
      }
    })
    .await
    .expect("read branch was starved by Continue");

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
  }

  #[tokio::test]
  async fn input_chunks_never_exceed_input_size() {
    struct ChunkProto {
      stats: Arc<Mutex<(usize, usize)>>,
    }

    impl Protocol for ChunkProto {
      type Command = ();
      type Error = std::io::Error;
      const NAME: &'static str = "test:input-chunks";
    }

    impl StreamProtocol for ChunkProto {
      const INPUT_SIZE: usize = 1024;
      const OUTPUT_SIZE: usize = 1024;

      fn step(
        &mut self, _ctx: &mut ProtoContext<'_, Self::Command>,
        input: Input<Self::Command>,
      ) -> Result<(), Self::Error> {
        if let Input::Data(data) = input {
          let mut stats = self.stats.lock().unwrap();
          stats.0 += data.len();
          stats.1 = stats.1.max(data.len());
        }

        Ok(())
      }
    }

    let stats = Arc::new(Mutex::new((0_usize, 0_usize)));
    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn({
      let stats = Arc::clone(&stats);
      async move {
        drive_stream(
          ChunkProto { stats },
          shutdown,
          tracker,
          network::transport::tcp::TcpStream::new(server),
        )
        .await;
      }
    });

    let payload = vec![b'x'; 5 * ChunkProto::INPUT_SIZE + 37];
    client.write_all(&payload).await.unwrap();
    client.shutdown().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();

    let (total, max_chunk) = *stats.lock().unwrap();
    assert_eq!(total, payload.len());
    assert!(max_chunk <= ChunkProto::INPUT_SIZE);
  }

  static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

  struct TempFile {
    path: PathBuf,
    file: Arc<File>,
  }

  impl TempFile {
    fn new(bytes: &[u8]) -> Self {
      let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
      let path = std::env::temp_dir()
        .join(format!("courier-stream-test-{}-{id}", std::process::id()));
      fs::write(&path, bytes).unwrap();
      let file = Arc::new(File::open(&path).unwrap());
      Self { path, file }
    }
  }

  impl Drop for TempFile {
    fn drop(&mut self) {
      let _ = fs::remove_file(&self.path);
    }
  }

  struct FileProto {
    file: Arc<File>,
    offset: u64,
    len: u64,
  }

  impl Protocol for FileProto {
    type Command = ();
    type Error = io::Error;
    const NAME: &'static str = "test:file";
  }

  impl StreamProtocol for FileProto {
    const INPUT_SIZE: usize = 1024;
    const OUTPUT_SIZE: usize = 1024;

    fn step(
      &mut self, ctx: &mut ProtoContext<'_, Self::Command>,
      input: Input<Self::Command>,
    ) -> Result<(), Self::Error> {
      if matches!(input, Input::Opened) {
        ctx.write_all(b"head-").unwrap();
        ctx.write_file(FileSlice::new(
          Arc::clone(&self.file),
          self.offset,
          self.len,
        ));
        ctx.write_all(b"-trailer").unwrap();
        ctx.flush();
      }

      Ok(())
    }
  }

  struct FakeWriteHalf {
    written: Arc<Mutex<Vec<u8>>>,
  }

  impl WriteHalf for FakeWriteHalf {
    async fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
      self.written.lock().unwrap().extend_from_slice(buf);
      Ok(buf.len())
    }

    async fn writable(&mut self) -> io::Result<()> {
      Ok(())
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
      Ok(SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    fn peer_addr(&self) -> io::Result<SocketAddr> {
      Ok(SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
      self.try_write_vectored(&[IoSlice::new(buf)])
    }

    fn try_write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
      let mut out = self.written.lock().unwrap();
      let mut total = 0;
      for buf in bufs {
        out.extend_from_slice(buf);
        total += buf.len();
      }
      Ok(total)
    }

    async fn flush(&mut self) -> io::Result<()> {
      Ok(())
    }

    async fn shutdown(&mut self) -> io::Result<()> {
      Ok(())
    }
  }

  struct FallbackStream(network::transport::tcp::TcpStream);

  struct FallbackReadHalf(network::transport::tcp::TcpReadHalf);

  impl ReadHalf for FallbackReadHalf {
    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
      self.0.read(buf).await
    }

    async fn read_buf(&mut self, buf: &mut BytesMut) -> io::Result<usize> {
      self.0.read_buf(buf).await
    }

    async fn peek(&mut self, buf: &mut [u8]) -> io::Result<usize> {
      self.0.peek(buf).await
    }

    fn poll_peek(
      &mut self, cx: &mut Context<'_>, buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
      self.0.poll_peek(cx, buf)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
      self.0.local_addr()
    }

    fn try_read(&self, buf: &mut [u8]) -> io::Result<usize> {
      self.0.try_read(buf)
    }
  }

  struct FallbackWriteHalf(network::transport::tcp::TcpWriteHalf);

  impl WriteHalf for FallbackWriteHalf {
    async fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
      self.0.write(buf).await
    }

    async fn writable(&mut self) -> io::Result<()> {
      self.0.writable().await
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
      self.0.local_addr()
    }

    fn peer_addr(&self) -> io::Result<SocketAddr> {
      self.0.peer_addr()
    }

    fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
      self.0.try_write(buf)
    }

    fn try_write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
      self.0.try_write_vectored(bufs)
    }

    async fn flush(&mut self) -> io::Result<()> {
      self.0.flush().await
    }

    async fn shutdown(&mut self) -> io::Result<()> {
      self.0.shutdown().await
    }
  }

  impl Stream for FallbackStream {
    type ReadHalf = FallbackReadHalf;
    type WriteHalf = FallbackWriteHalf;

    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
      self.0.read(buf).await
    }

    async fn read_buf(&mut self, buf: &mut BytesMut) -> io::Result<usize> {
      self.0.read_buf(buf).await
    }

    async fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
      self.0.write(buf).await
    }

    async fn readable(&mut self) -> io::Result<()> {
      self.0.readable().await
    }

    async fn writable(&mut self) -> io::Result<()> {
      self.0.writable().await
    }

    async fn flush(&mut self) -> io::Result<()> {
      self.0.flush().await
    }

    async fn peek(&mut self, buf: &mut [u8]) -> io::Result<usize> {
      self.0.peek(buf).await
    }

    fn try_read(&self, buf: &mut [u8]) -> io::Result<usize> {
      self.0.try_read(buf)
    }

    fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
      self.0.try_write(buf)
    }

    fn peer_addr(&self) -> io::Result<SocketAddr> {
      self.0.peer_addr()
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
      self.0.local_addr()
    }

    fn split(self) -> (Self::ReadHalf, Self::WriteHalf) {
      let (read, write) = self.0.split();
      (FallbackReadHalf(read), FallbackWriteHalf(write))
    }
  }

  #[tokio::test]
  async fn file_slice_is_sent_between_bytes_in_order() {
    let content: Vec<u8> =
      (0..(2 * 1024 * 1024 + 10_000_usize)).map(|i| (i % 251) as u8).collect();
    let temp = TempFile::new(&content);
    let offset = 1234_u64;
    let len = (2 * 1024 * 1024 + 4096) as u64;

    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn(async move {
      drive_stream(
        FileProto { file: Arc::clone(&temp.file), offset, len },
        shutdown,
        tracker,
        network::transport::tcp::TcpStream::new(server),
      )
      .await;
    });

    let mut expected = b"head-".to_vec();
    expected
      .extend_from_slice(&content[offset as usize..(offset + len) as usize]);
    expected.extend_from_slice(b"-trailer");

    let mut received = vec![0_u8; expected.len()];
    tokio::time::timeout(
      Duration::from_secs(5),
      client.read_exact(&mut received),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(received, expected);

    task.abort();
    let _ = task.await;
  }

  #[tokio::test]
  async fn fallback_copy_path_sends_file_in_order() {
    let content: Vec<u8> =
      (0..(COPY_CHUNK * 2 + 500_usize)).map(|i| (i % 251) as u8).collect();
    let temp = TempFile::new(&content);
    let offset = 77_u64;
    let len = (COPY_CHUNK + 123) as u64;

    let (mut client, server) = connected_pair().await;
    let shutdown = CancellationToken::new();
    let tracker = Arc::new(ActivityTracker::new());
    let task = tokio::spawn(async move {
      drive_stream(
        FileProto { file: Arc::clone(&temp.file), offset, len },
        shutdown,
        tracker,
        FallbackStream(network::transport::tcp::TcpStream::new(server)),
      )
      .await;
    });

    let mut expected = b"head-".to_vec();
    expected
      .extend_from_slice(&content[offset as usize..(offset + len) as usize]);
    expected.extend_from_slice(b"-trailer");

    let mut received = vec![0_u8; expected.len()];
    tokio::time::timeout(
      Duration::from_secs(5),
      client.read_exact(&mut received),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(received, expected);

    task.abort();
    let _ = task.await;
  }

  #[tokio::test]
  async fn pending_fallback_copy_preserves_order_and_queued_bytes() {
    let content: Vec<u8> =
      (0..(COPY_CHUNK * 2 + 100_usize)).map(|i| (i % 251) as u8).collect();
    let temp = TempFile::new(&content);
    let offset = 7_u64;
    let len = (COPY_CHUNK + 50) as u64;

    let mut pending = Pending::new(1024);
    pending.push_part(OutputPart::Payload(Payload::from_static(b"a")));
    pending.push_part(OutputPart::File(FileSlice::new(
      Arc::clone(&temp.file),
      offset,
      len,
    )));
    pending.push_part(OutputPart::Payload(Payload::from_static(b"z")));

    assert_eq!(pending.queued_bytes, 1 + COPY_CHUNK + 50 + 1);

    let written = Arc::new(Mutex::new(Vec::new()));
    let mut dst = FakeWriteHalf { written: Arc::clone(&written) };
    let mut budget = WRITE_TURN_BUDGET;

    loop {
      match pending.try_write(&mut dst, &mut budget).unwrap() {
        TryWrite::Drained => break,
        TryWrite::CopyPending => {
          let data =
            pending.copy_file_task.take().unwrap().await.unwrap().unwrap();
          pending.install_copied_chunk(data).unwrap();
        },
        TryWrite::WouldBlock => unreachable!(),
        TryWrite::BudgetExhausted => budget = WRITE_TURN_BUDGET,
      }
    }

    assert_eq!(pending.queued_bytes, 0);
    let mut expected = b"a".to_vec();
    expected
      .extend_from_slice(&content[offset as usize..(offset + len) as usize]);
    expected.push(b'z');
    assert_eq!(*written.lock().unwrap(), expected);
  }
}
