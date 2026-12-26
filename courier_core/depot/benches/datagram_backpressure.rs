//! Benchmarks the datagram driver while outbound writes are blocked.
//!
//! Run with `cargo bench -p depot --bench datagram_backpressure`.
//!
//! A slow consumer sends a burst of requests from a blocking sender thread
//! while its receiving side stays closed for [`CONSUMER_HOLD_DURATION`]. The
//! server starts replying, but after [`BLOCK_AFTER_ACCEPTED_SENDS`] successful
//! sends a [`WriteGate`] keeps reporting the socket as not writable until the
//! hold expires. The client then drains the replies.
//!
//! The benchmark compares a framework protocol with a per-socket heartbeat
//! timer against a raw Tokio echo loop that drives the same timer in the same
//! task as `recv_from` and `send_to().await`. The raw loop models the blocking
//! baseline: once its `send_to` waits for writability, the task can no longer
//! poll its timer or read new requests. Reported metrics are the heartbeat
//! lateness distribution and, for the framework transport, how often the write
//! gate reported `WouldBlock`.
//!
//! **Note**: Linux loopback UDP releases the sender's socket buffer as packets
//! are queued for the receiver, so a blocking peer cannot hold the sender in
//! `WouldBlock` for a stable window. The gate makes that blocked interval
//! deterministic; it exercises the driver's blocked-write path rather than
//! measuring kernel socket-buffer capacity.

use std::{
  io::{self, ErrorKind},
  net::{SocketAddr, UdpSocket as StdUdpSocket},
  path::PathBuf,
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
    mpsc,
  },
  thread,
  time::{Duration, Instant},
};

use depot::{Config, DatagramProvider, Depot};
use network::transport::{DatagramTransport, Transport, udp::UdpTransport};
use protocol::{
  Protocol, TimerId,
  datagram::{Context, DatagramProtocol, Input},
};
use socket2::SockRef;
use tokio::{net::UdpSocket, time::Instant as TokioInstant};

const ECHO_PAYLOAD_SIZE: usize = 1024;
const ECHO_REQUESTS_PER_BURST: usize = 64;
const CLIENT_RECEIVE_BUFFER_SIZE: usize = 8 * 1024 * 1024;
const CONSUMER_HOLD_DURATION: Duration = Duration::from_millis(100);
const BLOCK_AFTER_ACCEPTED_SENDS: usize = 1;
const HEARTBEAT_INTERVAL_DURATION: Duration = Duration::from_millis(1);
const DRAIN_IDLE_TIMEOUT_DURATION: Duration = Duration::from_millis(10);
const DRAIN_MAX_DURATION: Duration = Duration::from_millis(1000);
const WARMUP_ROUNDS: usize = 1;
const MEASUREMENT_ROUNDS: usize = 5;
const SERVER_WORKER_THREADS: usize = 2;
const DATAGRAM_BUFFER_SIZE: usize = 64 * 1024;
const HEARTBEAT_TIMER_ID: TimerId = TimerId(1);

static TRY_SEND_CALLS: AtomicU64 = AtomicU64::new(0);
static TRY_SEND_ACCEPTED: AtomicU64 = AtomicU64::new(0);
static TRY_SEND_WOULD_BLOCK: AtomicU64 = AtomicU64::new(0);

fn reset_transport_counters() {
  TRY_SEND_CALLS.store(0, Ordering::Relaxed);
  TRY_SEND_ACCEPTED.store(0, Ordering::Relaxed);
  TRY_SEND_WOULD_BLOCK.store(0, Ordering::Relaxed);
}

#[derive(Default)]
struct WriteGateState {
  accepted_sends: usize,
  blocked_at: Option<Instant>,
  blocked_once: bool,
}

static WRITE_GATE: OnceLock<Mutex<WriteGateState>> = OnceLock::new();

fn write_gate() -> &'static Mutex<WriteGateState> {
  WRITE_GATE.get_or_init(|| Mutex::new(WriteGateState::default()))
}

fn reset_write_gate() {
  *write_gate().lock().expect("lock write gate") = WriteGateState::default();
}

/// Returns the instant at which the current blocked interval ends, clearing an
/// expired interval so later sends are not blocked again.
fn write_gate_deadline() -> Option<Instant> {
  let mut gate = write_gate().lock().expect("lock write gate");
  let blocked_at = gate.blocked_at?;
  let deadline = blocked_at + CONSUMER_HOLD_DURATION;
  if Instant::now() >= deadline {
    gate.blocked_at = None;
    gate.blocked_once = true;
    return None;
  }
  Some(deadline)
}

fn note_accepted_send() {
  let mut gate = write_gate().lock().expect("lock write gate");
  gate.accepted_sends += 1;
  if !gate.blocked_once
    && gate.blocked_at.is_none()
    && gate.accepted_sends >= BLOCK_AFTER_ACCEPTED_SENDS
  {
    gate.blocked_at = Some(Instant::now());
  }
}

async fn wait_for_write_gate() {
  while let Some(deadline) = write_gate_deadline() {
    tokio::time::sleep_until(TokioInstant::from_std(deadline)).await;
  }
}

#[derive(Default)]
struct TimerMetrics {
  samples: Mutex<Vec<Duration>>,
}

#[derive(Clone, Copy)]
struct TimerSummary {
  count: usize,
  p50_us: f64,
  p99_us: f64,
  max_us: f64,
}

impl TimerMetrics {
  fn new() -> Arc<Self> {
    Arc::new(Self::default())
  }

  fn record(&self, lateness: Duration) {
    self.samples.lock().expect("lock timer samples").push(lateness);
  }

  fn clear(&self) {
    self.samples.lock().expect("lock timer samples").clear();
  }

  fn summary(&self) -> TimerSummary {
    let mut samples = self.samples.lock().expect("lock timer samples").clone();
    if samples.is_empty() {
      return TimerSummary { count: 0, p50_us: 0.0, p99_us: 0.0, max_us: 0.0 };
    }

    samples.sort_unstable();
    let p50 = percentile(&samples, 0.50);
    let p99 = percentile(&samples, 0.99);
    let max = *samples.last().expect("non-empty timer samples");
    TimerSummary {
      count: samples.len(),
      p50_us: p50.as_secs_f64() * 1e6,
      p99_us: p99.as_secs_f64() * 1e6,
      max_us: max.as_secs_f64() * 1e6,
    }
  }
}

fn percentile(sorted: &[Duration], quantile: f64) -> Duration {
  let index = ((sorted.len() - 1) as f64 * quantile).round() as usize;
  sorted[index]
}

struct TimedEchoProtocol {
  timers: Arc<TimerMetrics>,
  next_deadline: Option<Instant>,
}

impl Protocol for TimedEchoProtocol {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:datagram-timed-echo";
}

impl DatagramProtocol for TimedEchoProtocol {
  const INPUT_SIZE: usize = DATAGRAM_BUFFER_SIZE;
  const OUTPUT_SIZE: usize = DATAGRAM_BUFFER_SIZE;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Opened => {
        let next = ctx.now() + HEARTBEAT_INTERVAL_DURATION;
        self.next_deadline = Some(next);
        ctx.arm_timer(HEARTBEAT_TIMER_ID, next);
      },
      Input::Message { peer, payload } => {
        let _ = ctx.write_bytes(peer, payload);
      },
      Input::Timer(HEARTBEAT_TIMER_ID) => {
        let now = ctx.now();
        if let Some(deadline) = self.next_deadline {
          self.timers.record(now.saturating_duration_since(deadline));
          let next = now + HEARTBEAT_INTERVAL_DURATION;
          self.next_deadline = Some(next);
          ctx.arm_timer(HEARTBEAT_TIMER_ID, next);
        }
      },
      _ => {},
    }

    Ok(())
  }
}

struct TimedEchoProvider {
  timers: Arc<TimerMetrics>,
}

impl DatagramProvider for TimedEchoProvider {
  type Transport = GatedUdpTransport;
  type Protocol = TimedEchoProtocol;

  fn protocol(&self) -> Self::Protocol {
    TimedEchoProtocol { timers: Arc::clone(&self.timers), next_deadline: None }
  }
}

/// Wraps the real UDP transport with the benchmark's write gate and counters.
struct GatedUdpTransport(UdpTransport);

impl Transport for GatedUdpTransport {
  const NAME: &'static str = "bench:udp-gated";

  fn bind(addr: SocketAddr) -> io::Result<Self> {
    UdpTransport::bind(addr).map(Self)
  }

  #[cfg(not(windows))]
  fn bind_reuse(addr: SocketAddr) -> io::Result<Self> {
    UdpTransport::bind_reuse(addr).map(Self)
  }

  fn set_ttl(&self, ttl: u32) -> io::Result<()> {
    self.0.set_ttl(ttl)
  }

  fn ttl(&self) -> io::Result<u32> {
    self.0.ttl()
  }

  fn local_addr(&self) -> io::Result<SocketAddr> {
    self.0.local_addr()
  }
}

impl DatagramTransport for GatedUdpTransport {
  async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    self.0.recv_from(buf).await
  }

  async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
    self.0.send_to(buf, addr).await
  }

  fn try_send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
    TRY_SEND_CALLS.fetch_add(1, Ordering::Relaxed);
    if write_gate_deadline().is_some() {
      TRY_SEND_WOULD_BLOCK.fetch_add(1, Ordering::Relaxed);
      return Err(io::Error::new(
        ErrorKind::WouldBlock,
        "benchmark write gate is closed",
      ));
    }
    let result = self.0.try_send_to(buf, addr);
    match &result {
      Ok(len) if *len == buf.len() => {
        TRY_SEND_ACCEPTED.fetch_add(1, Ordering::Relaxed);
        note_accepted_send();
      },
      Err(e) if e.kind() == ErrorKind::WouldBlock => {
        TRY_SEND_WOULD_BLOCK.fetch_add(1, Ordering::Relaxed);
      },
      _ => {},
    }
    result
  }

  async fn writable(&self) -> io::Result<()> {
    wait_for_write_gate().await;
    self.0.writable().await
  }
}

fn free_udp_addr() -> SocketAddr {
  let socket = StdUdpSocket::bind("127.0.0.1:0").expect("reserve udp port");
  socket.local_addr().expect("udp local addr")
}

#[derive(Clone, Copy)]
enum ServerRole {
  Framework,
  RawTokio,
}

impl ServerRole {
  fn label(self) -> &'static str {
    match self {
      Self::Framework => "framework",
      Self::RawTokio => "raw tokio",
    }
  }
}

struct BenchServer {
  addr: SocketAddr,
  stop: Option<tokio::sync::oneshot::Sender<()>>,
  handle: Option<thread::JoinHandle<()>>,
}

impl BenchServer {
  fn start(
    role: ServerRole, addr: SocketAddr, timers: Arc<TimerMetrics>,
  ) -> Self {
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let handle = thread::Builder::new()
      .name("bench-server-main".into())
      .spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
          .worker_threads(SERVER_WORKER_THREADS)
          .thread_name("bench-server")
          .enable_all()
          .build()
          .expect("server runtime");

        runtime.block_on(async move {
          match role {
            ServerRole::Framework => {
              run_framework_server(
                addr,
                ready_tx,
                stop_rx,
                TimedEchoProvider { timers },
              )
              .await;
            },
            ServerRole::RawTokio => {
              let socket = UdpSocket::bind(addr)
                .await
                .expect("bind raw timed echo server");
              ready_tx.send(()).expect("signal raw server ready");
              serve_raw_timed_echo(socket, timers, stop_rx).await;
            },
          }
        });
      })
      .expect("server thread");

    ready_rx.recv().expect("wait for server ready");
    Self { addr, stop: Some(stop_tx), handle: Some(handle) }
  }

  fn stop(&mut self) {
    if let Some(stop) = self.stop.take() {
      let _ = stop.send(());
    }

    if let Some(handle) = self.handle.take() {
      handle.join().expect("join server thread");
    }
  }
}

impl Drop for BenchServer {
  fn drop(&mut self) {
    self.stop();
  }
}

async fn run_framework_server<P: DatagramProvider>(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  stop_rx: tokio::sync::oneshot::Receiver<()>, provider: P,
) {
  let mut config = Config::default();
  config.metrics.enabled = false;
  let mut depot = Depot::new(PathBuf::from("./"), &config).expect("depot");
  depot.run_datagram(addr, provider).expect("bind framework timed echo server");
  ready_tx.send(()).expect("signal framework server ready");

  let _ = stop_rx.await;
  depot.cancellation_token().cancel();
  depot.wait().await;
}

/// Raw Tokio baseline with the same timer, but `send_to().await` runs inline
/// in the task that also owns the timer and receive loop.
async fn serve_raw_timed_echo(
  socket: UdpSocket, timers: Arc<TimerMetrics>,
  mut stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
  let mut buf = vec![0u8; DATAGRAM_BUFFER_SIZE];
  let mut deadline = tokio::time::Instant::now() + HEARTBEAT_INTERVAL_DURATION;

  loop {
    tokio::select! {
      _ = &mut stop_rx => break,
      _ = tokio::time::sleep_until(deadline) => {
        let now = tokio::time::Instant::now();
        timers.record(now.saturating_duration_since(deadline));
        deadline = now + HEARTBEAT_INTERVAL_DURATION;
      },
      result = socket.recv_from(&mut buf) => {
        let Ok((len, peer)) = result else { break };
        wait_for_write_gate().await;
        if socket.send_to(&buf[..len], peer).await.is_ok() {
          note_accepted_send();
        }
      },
    }
  }
}

#[derive(Clone, Copy, Default)]
struct ClientRun {
  accepted: u64,
  rejected: u64,
  received: u64,
}

/// Sends a full burst without reading replies, holds the receive side closed,
/// and only then drains the replies. The blocking sender thread can sit in
/// `send` while the socket buffers are full, which is what a slow consumer
/// does.
fn run_slow_consumer_burst(addr: SocketAddr) -> ClientRun {
  reset_write_gate();
  let socket = StdUdpSocket::bind("127.0.0.1:0").expect("bind client");
  // Keep the kernel from dropping any of the queued replies.
  SockRef::from(&socket)
    .set_recv_buffer_size(CLIENT_RECEIVE_BUFFER_SIZE)
    .expect("set client receive buffer");
  socket.connect(addr).expect("connect client");
  socket
    .set_read_timeout(Some(DRAIN_IDLE_TIMEOUT_DURATION))
    .expect("set client read timeout");
  let sender_socket = socket.try_clone().expect("clone client socket");
  let sender = thread::Builder::new()
    .name("bench-client-sender".into())
    .spawn(move || {
      let request = vec![0xAB; ECHO_PAYLOAD_SIZE];
      let mut accepted = 0u64;
      let mut rejected = 0u64;
      for _ in 0..ECHO_REQUESTS_PER_BURST {
        match sender_socket.send(&request) {
          Ok(len) if len == ECHO_PAYLOAD_SIZE => accepted += 1,
          _ => {
            rejected += 1;
            break;
          },
        }
      }
      (accepted, rejected)
    })
    .expect("spawn client sender thread");

  thread::sleep(CONSUMER_HOLD_DURATION);

  let drain_start = Instant::now();
  let mut response = vec![0u8; ECHO_PAYLOAD_SIZE];
  let mut received = 0u64;
  while received < ECHO_REQUESTS_PER_BURST as u64
    && drain_start.elapsed() < DRAIN_MAX_DURATION
  {
    match socket.recv(&mut response) {
      Ok(len) if len == ECHO_PAYLOAD_SIZE => received += 1,
      Ok(_) => {},
      Err(e) if e.kind() == ErrorKind::Interrupted => {},
      Err(e)
        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
      },
      Err(_) => break,
    }
  }

  let (accepted, rejected) = sender.join().expect("join client sender");
  ClientRun { accepted, rejected, received }
}

fn median_u64(values: &mut [u64]) -> u64 {
  values.sort_unstable();
  values[values.len() / 2]
}

fn print_round_details(
  role: ServerRole, runs: &[ClientRun], timers: &TimerSummary,
) {
  let label = role.label();
  let mut accepted = runs.iter().map(|run| run.accepted).collect::<Vec<_>>();
  let mut rejected = runs.iter().map(|run| run.rejected).collect::<Vec<_>>();
  let mut received = runs.iter().map(|run| run.received).collect::<Vec<_>>();
  println!(
    "{label:<10} client: accepted={} rejected={} received={} \
     (from {} per burst)",
    median_u64(&mut accepted),
    median_u64(&mut rejected),
    median_u64(&mut received),
    ECHO_REQUESTS_PER_BURST
  );
  println!(
    "{label:<10} timer lateness: ticks={} p50={:.1}us p99={:.1}us max={:.1}us",
    timers.count, timers.p50_us, timers.p99_us, timers.max_us
  );
}

fn main() {
  let framework_timers = TimerMetrics::new();
  let raw_timers = TimerMetrics::new();

  let framework_addr = free_udp_addr();
  let mut framework = BenchServer::start(
    ServerRole::Framework,
    framework_addr,
    Arc::clone(&framework_timers),
  );
  let raw_addr = free_udp_addr();
  let mut raw =
    BenchServer::start(ServerRole::RawTokio, raw_addr, Arc::clone(&raw_timers));

  // Warm both servers before clearing measurements.
  for _ in 0..WARMUP_ROUNDS {
    run_slow_consumer_burst(framework.addr);
    run_slow_consumer_burst(raw.addr);
  }

  framework_timers.clear();
  raw_timers.clear();
  reset_transport_counters();

  let mut framework_runs = Vec::with_capacity(MEASUREMENT_ROUNDS);
  let mut raw_runs = Vec::with_capacity(MEASUREMENT_ROUNDS);
  for round in 0..MEASUREMENT_ROUNDS {
    if round % 2 == 0 {
      framework_runs.push(run_slow_consumer_burst(framework.addr));
      raw_runs.push(run_slow_consumer_burst(raw.addr));
    } else {
      raw_runs.push(run_slow_consumer_burst(raw.addr));
      framework_runs.push(run_slow_consumer_burst(framework.addr));
    }
  }

  let framework_summary = framework_timers.summary();
  let raw_summary = raw_timers.summary();
  let calls = TRY_SEND_CALLS.load(Ordering::Relaxed);
  let accepted = TRY_SEND_ACCEPTED.load(Ordering::Relaxed);
  let would_block = TRY_SEND_WOULD_BLOCK.load(Ordering::Relaxed);

  println!("== datagram blocked-write responsiveness ==");
  println!(
    "burst: {ECHO_REQUESTS_PER_BURST} x {ECHO_PAYLOAD_SIZE} B; consumer hold: \
     {CONSUMER_HOLD_DURATION:?}; block after {BLOCK_AFTER_ACCEPTED_SENDS} \
     accepted send(s); heartbeat: \
     {HEARTBEAT_INTERVAL_DURATION:?}; rounds: \
     {MEASUREMENT_ROUNDS}"
  );
  println!(
    "framework transport: try_send_to={calls} accepted={accepted} \
     would_block={would_block}"
  );
  if would_block == 0 {
    println!(
      "warning: the write gate never reported WouldBlock; the blocked-write \
       path was not exercised"
    );
  }
  print_round_details(
    ServerRole::Framework,
    &framework_runs,
    &framework_summary,
  );
  print_round_details(ServerRole::RawTokio, &raw_runs, &raw_summary);

  raw.stop();
  framework.stop();
}
