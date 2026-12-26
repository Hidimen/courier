//! Benchmarks datagram driver overhead against a raw Tokio UDP echo loop.
//!
//! Run with `cargo bench -p depot --bench datagram_overhead`.
//!
//! The benchmark measures:
//!
//! - single-client sequential ping-pong latency for a plain echo protocol and
//!   a framed echo protocol with parsing and per-peer state;
//! - concurrent sequential request/response throughput for both protocols;
//! - a server-side flamegraph with `pprof`, written to
//!   `target/pprof/datagram_overhead_server.svg`.
//!
//! For blocked-write responsiveness, see `datagram_backpressure`.

use std::{
  collections::HashMap,
  io,
  net::{SocketAddr, UdpSocket as StdUdpSocket},
  ops::Range,
  path::PathBuf,
  sync::mpsc,
  thread,
  time::{Duration, Instant},
};

use depot::{Config, DatagramProvider, Depot};
use network::transport::udp::UdpTransport;
use protocol::{
  Protocol,
  datagram::{Context, DatagramProtocol, Input},
};
use tokio::net::UdpSocket;

const ECHO_PAYLOAD_SIZES: [usize; 3] = [32, 1024, 8192];
const ECHO_CLIENT_COUNTS: [usize; 3] = [1, 16, 64];
const ECHO_REQUESTS_PER_CLIENT: u64 = 5_000;
const WARMUP_REQUESTS: u64 = 1_000;

const FRAMED_ECHO_BODY_SIZES: [usize; 2] = [32, 1024];
const FRAMED_ECHO_CLIENT_COUNTS: [usize; 3] = [1, 16, 64];
const FRAMED_ECHO_REQUESTS_PER_CLIENT: u64 = 5_000;
const FRAMED_ECHO_HEADER: &[u8] = b"COURIER-H";
const FRAMED_ECHO_TRAILER: &[u8] = b"END";
const FRAMED_ECHO_SEQ_LEN: usize = 8;

const LATENCY_ROUNDS: usize = 5;
const LOAD_DURATION: Duration = Duration::from_millis(500);
const LOAD_ROUNDS: usize = 3;
const REQUEST_TIMEOUT_DURATION: Duration = Duration::from_millis(200);

const PROFILE_DURATION: Duration = Duration::from_secs(4);
const PROFILE_CLIENT_COUNT: usize = 64;
const PROFILE_PAYLOAD_SIZE: usize = 32;
const PROFILE_OUTPUT_FILE: &str = "datagram_overhead_server.svg";

const SERVER_WORKER_THREADS: usize = 2;
const CLIENT_WORKER_THREADS: usize = 4;
const DATAGRAM_BUFFER_SIZE: usize = 64 * 1024;

/// A minimal echo protocol: writes every received payload back verbatim.
struct EchoProtocol;

impl Protocol for EchoProtocol {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:datagram-echo";
}

impl DatagramProtocol for EchoProtocol {
  const INPUT_SIZE: usize = DATAGRAM_BUFFER_SIZE;
  const OUTPUT_SIZE: usize = DATAGRAM_BUFFER_SIZE;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    if let Input::Message { peer, payload } = input {
      let _ = ctx.write_bytes(peer, payload);
    }

    Ok(())
  }
}

struct EchoProvider;

impl DatagramProvider for EchoProvider {
  type Transport = UdpTransport;
  type Protocol = EchoProtocol;

  fn protocol(&self) -> Self::Protocol {
    EchoProtocol
  }
}

/// Parses a framed echo request and returns its sequence number and body range.
fn parse_framed_echo_packet(payload: &[u8]) -> Option<(u64, Range<usize>)> {
  let header_len = FRAMED_ECHO_HEADER.len();
  let trailer_len = FRAMED_ECHO_TRAILER.len();
  let min_len = header_len + FRAMED_ECHO_SEQ_LEN + trailer_len;
  if payload.len() < min_len {
    return None;
  }

  if !payload.starts_with(FRAMED_ECHO_HEADER)
    || !payload.ends_with(FRAMED_ECHO_TRAILER)
  {
    return None;
  }

  let seq_bytes: [u8; FRAMED_ECHO_SEQ_LEN] =
    payload[header_len..header_len + FRAMED_ECHO_SEQ_LEN].try_into().ok()?;
  let seq = u64::from_le_bytes(seq_bytes);
  let body_start = header_len + FRAMED_ECHO_SEQ_LEN;
  let body_end = payload.len() - trailer_len;
  Some((seq, body_start..body_end))
}

fn framed_echo_request(seq: u64, body_size: usize) -> Vec<u8> {
  let mut packet = Vec::with_capacity(
    FRAMED_ECHO_HEADER.len()
      + FRAMED_ECHO_SEQ_LEN
      + body_size
      + FRAMED_ECHO_TRAILER.len(),
  );
  packet.extend_from_slice(FRAMED_ECHO_HEADER);
  packet.extend_from_slice(&seq.to_le_bytes());
  packet.extend(std::iter::repeat_n(0xAB, body_size));
  packet.extend_from_slice(FRAMED_ECHO_TRAILER);
  packet
}

/// A framed echo protocol that validates a header, sequence number and
/// trailer, drops duplicate sequence numbers per peer, and echoes the body.
struct FramedEchoProtocol {
  last_seq: HashMap<SocketAddr, u64>,
}

impl FramedEchoProtocol {
  fn new() -> Self {
    Self { last_seq: HashMap::new() }
  }
}

impl Protocol for FramedEchoProtocol {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:datagram-framed-echo";
}

impl DatagramProtocol for FramedEchoProtocol {
  const INPUT_SIZE: usize = DATAGRAM_BUFFER_SIZE;
  const OUTPUT_SIZE: usize = DATAGRAM_BUFFER_SIZE;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    let Input::Message { peer, payload } = input else {
      return Ok(());
    };

    let Some((seq, body_range)) = parse_framed_echo_packet(&payload) else {
      return Ok(());
    };

    if self.last_seq.get(&peer).copied() == Some(seq) {
      return Ok(());
    }

    self.last_seq.insert(peer, seq);
    let _ = ctx.write_bytes(peer, payload.slice(body_range));
    Ok(())
  }
}

struct FramedEchoProvider;

impl DatagramProvider for FramedEchoProvider {
  type Transport = UdpTransport;
  type Protocol = FramedEchoProtocol;

  fn protocol(&self) -> Self::Protocol {
    FramedEchoProtocol::new()
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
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

#[derive(Clone, Copy)]
enum ProtocolKind {
  Echo,
  FramedEcho,
}

fn free_udp_addr() -> SocketAddr {
  let socket = StdUdpSocket::bind("127.0.0.1:0").expect("reserve udp port");
  socket.local_addr().expect("udp local addr")
}

async fn run_framework_server<P: DatagramProvider>(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  stop_rx: tokio::sync::oneshot::Receiver<()>, provider: P,
) {
  let mut config = Config::default();
  config.metrics.enabled = false;
  let mut depot = Depot::new(PathBuf::from("./"), &config).expect("depot");
  depot.run_datagram(addr, provider).expect("bind framework server");
  ready_tx.send(()).expect("signal framework server ready");

  let _ = stop_rx.await;
  depot.cancellation_token().cancel();
  depot.wait().await;
}

async fn serve_raw_echo(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  mut stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
  let socket = UdpSocket::bind(addr).await.expect("bind raw echo server");
  ready_tx.send(()).expect("signal raw echo server ready");
  let mut buf = vec![0u8; DATAGRAM_BUFFER_SIZE];

  loop {
    tokio::select! {
      _ = &mut stop_rx => break,
      result = socket.recv_from(&mut buf) => {
        let Ok((len, peer)) = result else { break };
        let _ = socket.send_to(&buf[..len], peer).await;
      },
    }
  }
}

async fn serve_raw_framed_echo(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  mut stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
  let socket =
    UdpSocket::bind(addr).await.expect("bind raw framed echo server");
  ready_tx.send(()).expect("signal raw framed echo server ready");
  let mut buf = vec![0u8; DATAGRAM_BUFFER_SIZE];
  let mut last_seq = HashMap::new();

  loop {
    tokio::select! {
      _ = &mut stop_rx => break,
      result = socket.recv_from(&mut buf) => {
        let Ok((len, peer)) = result else { break };
        let payload = &buf[..len];
        let Some((seq, body_range)) = parse_framed_echo_packet(payload) else {
          continue;
        };
        if last_seq.get(&peer).copied() == Some(seq) {
          continue;
        }
        last_seq.insert(peer, seq);
        let _ = socket.send_to(&payload[body_range], peer).await;
      },
    }
  }
}

struct BenchServer {
  addr: SocketAddr,
  stop: Option<tokio::sync::oneshot::Sender<()>>,
  handle: Option<thread::JoinHandle<()>>,
}

impl BenchServer {
  fn start(protocol: ProtocolKind, role: ServerRole, addr: SocketAddr) -> Self {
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
          match (protocol, role) {
            (ProtocolKind::Echo, ServerRole::Framework) => {
              run_framework_server(addr, ready_tx, stop_rx, EchoProvider).await;
            },
            (ProtocolKind::Echo, ServerRole::RawTokio) => {
              serve_raw_echo(addr, ready_tx, stop_rx).await;
            },
            (ProtocolKind::FramedEcho, ServerRole::Framework) => {
              run_framework_server(addr, ready_tx, stop_rx, FramedEchoProvider)
                .await;
            },
            (ProtocolKind::FramedEcho, ServerRole::RawTokio) => {
              serve_raw_framed_echo(addr, ready_tx, stop_rx).await;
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

/// Runs each round once per role, alternating which role goes first.
fn run_alternating_rounds<T>(
  rounds: usize, mut run: impl FnMut(ServerRole) -> T,
) -> (Vec<T>, Vec<T>) {
  let mut framework_samples = Vec::with_capacity(rounds);
  let mut raw_tokio_samples = Vec::with_capacity(rounds);

  for round in 0..rounds {
    let order = if round % 2 == 0 {
      [ServerRole::Framework, ServerRole::RawTokio]
    } else {
      [ServerRole::RawTokio, ServerRole::Framework]
    };
    for role in order {
      let sample = run(role);
      match role {
        ServerRole::Framework => framework_samples.push(sample),
        ServerRole::RawTokio => raw_tokio_samples.push(sample),
      }
    }
  }

  (framework_samples, raw_tokio_samples)
}

fn median(values: &mut [f64]) -> f64 {
  values.sort_by(|a, b| a.total_cmp(b));
  values[values.len() / 2]
}

fn print_latency_summary(
  benchmark: &str, payload_label: &str, payload_size: usize, framework: f64,
  raw_tokio: f64,
) {
  println!("{benchmark} ping-pong ({payload_label}={payload_size}B):");
  println!(
    "  {:<10} {:>8.2} us/req ({:>10.0} req/s)",
    ServerRole::Framework.label(),
    framework,
    1e6 / framework
  );
  println!(
    "  {:<10} {:>8.2} us/req ({:>10.0} req/s)",
    ServerRole::RawTokio.label(),
    raw_tokio,
    1e6 / raw_tokio
  );
  println!(
    "  framework/raw tokio latency ratio: {:.2}x",
    framework / raw_tokio
  );
}

fn print_load_summary(
  benchmark: &str, payload_label: &str, payload_size: usize, clients: usize,
  framework: f64, raw_tokio: f64,
) {
  println!(
    "{benchmark} load median ({payload_label}={payload_size}B, \
     clients={clients}): framework {framework:.0} req/s, raw tokio \
     {raw_tokio:.0} req/s, ratio {:.2}x",
    framework / raw_tokio
  );
}

fn print_load_round(
  benchmark: &str, payload_label: &str, payload_size: usize, clients: usize,
  role: ServerRole, requests_per_second: f64,
) {
  println!(
    "  {benchmark} {payload_label}={payload_size}B clients={clients} {:<10} \
     {requests_per_second:>10.0} req/s {:>8.1} MB/s",
    role.label(),
    requests_per_second * payload_size as f64 / 1_048_576.0,
  );
}

async fn prepare_load_clients(
  addr: SocketAddr, clients: usize,
) -> Vec<UdpSocket> {
  let mut sockets = Vec::with_capacity(clients);
  for _ in 0..clients {
    let socket =
      UdpSocket::bind("127.0.0.1:0").await.expect("bind load client");
    socket.connect(addr).await.expect("connect load client");
    sockets.push(socket);
  }
  sockets
}

fn build_client_runtime() -> tokio::runtime::Runtime {
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(CLIENT_WORKER_THREADS)
    .thread_name("bench-client")
    .enable_all()
    .build()
    .expect("client runtime")
}

// ---------------------------------------------------------------------------
// Echo benchmarks
// ---------------------------------------------------------------------------

async fn echo_ping_pong_once(
  addr: SocketAddr, requests: u64, payload_size: usize,
) -> (Duration, u64) {
  let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind echo client");
  socket.connect(addr).await.expect("connect echo client");
  let request = vec![0xAB; payload_size];
  let mut response = vec![0u8; payload_size];
  let mut completed = 0u64;

  let start = Instant::now();
  for _ in 0..requests {
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(
      REQUEST_TIMEOUT_DURATION,
      socket.recv(&mut response),
    )
    .await
    {
      Ok(Ok(len)) if len == payload_size => completed += 1,
      _ => break,
    }
  }

  (start.elapsed(), completed)
}

fn measure_echo_ping_pong(
  addr: SocketAddr, requests: u64, payload_size: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("echo client runtime");

  runtime.block_on(echo_ping_pong_once(addr, WARMUP_REQUESTS, payload_size));
  let (elapsed, completed) =
    runtime.block_on(echo_ping_pong_once(addr, requests, payload_size));
  if completed == 0 {
    return f64::INFINITY;
  }

  elapsed.as_secs_f64() * 1e6 / completed as f64
}

fn run_echo_latency(
  framework_addr: SocketAddr, raw_tokio_addr: SocketAddr, payload_size: usize,
) {
  let (mut framework_samples, mut raw_tokio_samples) =
    run_alternating_rounds(LATENCY_ROUNDS, |role| {
      let addr = match role {
        ServerRole::Framework => framework_addr,
        ServerRole::RawTokio => raw_tokio_addr,
      };
      measure_echo_ping_pong(addr, ECHO_REQUESTS_PER_CLIENT, payload_size)
    });
  let framework = median(&mut framework_samples);
  let raw_tokio = median(&mut raw_tokio_samples);
  print_latency_summary("echo", "payload", payload_size, framework, raw_tokio);
}

async fn echo_load_client(
  socket: UdpSocket, payload_size: usize, deadline: Instant,
) -> u64 {
  let request = vec![0xAB; payload_size];
  let mut response = vec![0u8; payload_size];
  let mut completed = 0u64;

  while Instant::now() < deadline {
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(
      REQUEST_TIMEOUT_DURATION,
      socket.recv(&mut response),
    )
    .await
    {
      Ok(Ok(len)) if len == payload_size => completed += 1,
      Ok(Ok(_)) => {},
      _ => {},
    }
  }

  completed
}

fn measure_echo_load(
  role: ServerRole, addr: SocketAddr, payload_size: usize, clients: usize,
) -> f64 {
  let runtime = build_client_runtime();
  let requests_per_second = runtime.block_on(async {
    let sockets = prepare_load_clients(addr, clients).await;
    let deadline = Instant::now() + LOAD_DURATION;
    let mut tasks = Vec::with_capacity(clients);

    for socket in sockets {
      tasks.push(tokio::spawn(async move {
        echo_load_client(socket, payload_size, deadline).await
      }));
    }

    let mut total = 0u64;
    for task in tasks {
      total += task.await.expect("echo load task");
    }

    total as f64 / LOAD_DURATION.as_secs_f64()
  });
  print_load_round(
    "echo",
    "payload",
    payload_size,
    clients,
    role,
    requests_per_second,
  );
  requests_per_second
}

fn run_echo_load(
  framework_addr: SocketAddr, raw_tokio_addr: SocketAddr, payload_size: usize,
  clients: usize,
) {
  let (mut framework_samples, mut raw_tokio_samples) =
    run_alternating_rounds(LOAD_ROUNDS, |role| {
      let addr = match role {
        ServerRole::Framework => framework_addr,
        ServerRole::RawTokio => raw_tokio_addr,
      };
      measure_echo_load(role, addr, payload_size, clients)
    });
  let framework = median(&mut framework_samples);
  let raw_tokio = median(&mut raw_tokio_samples);
  print_load_summary(
    "echo",
    "payload",
    payload_size,
    clients,
    framework,
    raw_tokio,
  );
}

// ---------------------------------------------------------------------------
// Framed echo benchmarks
// ---------------------------------------------------------------------------

async fn framed_echo_ping_pong_once(
  addr: SocketAddr, requests: u64, body_size: usize,
) -> (Duration, u64) {
  let socket =
    UdpSocket::bind("127.0.0.1:0").await.expect("bind framed echo client");
  socket.connect(addr).await.expect("connect framed echo client");
  let mut response = vec![0u8; body_size];
  let mut completed = 0u64;

  let start = Instant::now();
  for seq in 1..=requests {
    let request = framed_echo_request(seq, body_size);
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(
      REQUEST_TIMEOUT_DURATION,
      socket.recv(&mut response),
    )
    .await
    {
      Ok(Ok(len)) if len == body_size => completed += 1,
      _ => break,
    }
  }

  (start.elapsed(), completed)
}

fn measure_framed_echo_ping_pong(
  addr: SocketAddr, requests: u64, body_size: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("framed echo client runtime");

  runtime.block_on(framed_echo_ping_pong_once(
    addr,
    WARMUP_REQUESTS,
    body_size,
  ));
  let (elapsed, completed) =
    runtime.block_on(framed_echo_ping_pong_once(addr, requests, body_size));
  if completed == 0 {
    return f64::INFINITY;
  }

  elapsed.as_secs_f64() * 1e6 / completed as f64
}

fn run_framed_echo_latency(
  framework_addr: SocketAddr, raw_tokio_addr: SocketAddr, body_size: usize,
) {
  let (mut framework_samples, mut raw_tokio_samples) =
    run_alternating_rounds(LATENCY_ROUNDS, |role| {
      let addr = match role {
        ServerRole::Framework => framework_addr,
        ServerRole::RawTokio => raw_tokio_addr,
      };
      measure_framed_echo_ping_pong(
        addr,
        FRAMED_ECHO_REQUESTS_PER_CLIENT,
        body_size,
      )
    });
  let framework = median(&mut framework_samples);
  let raw_tokio = median(&mut raw_tokio_samples);
  print_latency_summary("framed echo", "body", body_size, framework, raw_tokio);
}

async fn framed_echo_load_client(
  socket: UdpSocket, body_size: usize, deadline: Instant,
) -> u64 {
  let mut response = vec![0u8; body_size];
  let mut completed = 0u64;
  let mut seq = 1u64;

  while Instant::now() < deadline {
    let request = framed_echo_request(seq, body_size);
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(
      REQUEST_TIMEOUT_DURATION,
      socket.recv(&mut response),
    )
    .await
    {
      Ok(Ok(len)) if len == body_size => completed += 1,
      Ok(Ok(_)) => {},
      _ => {},
    }

    seq += 1;
  }

  completed
}

fn measure_framed_echo_load(
  role: ServerRole, addr: SocketAddr, body_size: usize, clients: usize,
) -> f64 {
  let runtime = build_client_runtime();
  let requests_per_second = runtime.block_on(async {
    let sockets = prepare_load_clients(addr, clients).await;
    let deadline = Instant::now() + LOAD_DURATION;
    let mut tasks = Vec::with_capacity(clients);

    for socket in sockets {
      tasks.push(tokio::spawn(async move {
        framed_echo_load_client(socket, body_size, deadline).await
      }));
    }

    let mut total = 0u64;
    for task in tasks {
      total += task.await.expect("framed echo load task");
    }

    total as f64 / LOAD_DURATION.as_secs_f64()
  });
  print_load_round(
    "framed echo",
    "body",
    body_size,
    clients,
    role,
    requests_per_second,
  );
  requests_per_second
}

fn run_framed_echo_load(
  framework_addr: SocketAddr, raw_tokio_addr: SocketAddr, body_size: usize,
  clients: usize,
) {
  let (mut framework_samples, mut raw_tokio_samples) =
    run_alternating_rounds(LOAD_ROUNDS, |role| {
      let addr = match role {
        ServerRole::Framework => framework_addr,
        ServerRole::RawTokio => raw_tokio_addr,
      };
      measure_framed_echo_load(role, addr, body_size, clients)
    });
  let framework = median(&mut framework_samples);
  let raw_tokio = median(&mut raw_tokio_samples);
  print_load_summary(
    "framed echo",
    "body",
    body_size,
    clients,
    framework,
    raw_tokio,
  );
}

// ---------------------------------------------------------------------------
// Flamegraph profiling
// ---------------------------------------------------------------------------

async fn profile_echo_load(sockets: Vec<UdpSocket>, deadline: Instant) -> u64 {
  let mut tasks = Vec::with_capacity(sockets.len());

  for socket in sockets {
    tasks.push(tokio::spawn(async move {
      echo_load_client(socket, PROFILE_PAYLOAD_SIZE, deadline).await
    }));
  }

  let mut total = 0u64;
  for task in tasks {
    total += task.await.expect("profile load task");
  }

  total
}

fn run_flamegraph_profile(addr: SocketAddr) {
  let runtime = build_client_runtime();
  let sockets =
    runtime.block_on(prepare_load_clients(addr, PROFILE_CLIENT_COUNT));

  let guard = pprof::ProfilerGuardBuilder::default()
    .frequency(1000)
    .blocklist(&["libgcc", "pthread", "vdso"])
    .build()
    .expect("start profiler");

  let deadline = Instant::now() + PROFILE_DURATION;
  let requests = runtime.block_on(profile_echo_load(sockets, deadline));

  let report = guard.report().build().expect("build profile report");
  drop(guard);

  let mut server_samples = HashMap::new();
  for (frames, count) in report.data {
    if frames.thread_name.starts_with("bench-server") {
      *server_samples.entry(frames).or_insert(0isize) += count;
    }
  }

  let total_samples: isize = server_samples.values().sum();
  let server_report =
    pprof::Report { data: server_samples, timing: report.timing };
  let output_dir =
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pprof");
  std::fs::create_dir_all(&output_dir).expect("create pprof dir");
  let output_dir = output_dir.canonicalize().unwrap_or(output_dir);
  let svg_path = output_dir.join(PROFILE_OUTPUT_FILE);
  let file = std::fs::File::create(&svg_path).expect("create flamegraph");
  server_report.flamegraph(file).expect("write flamegraph");

  println!(
    "profiled {requests} requests in {PROFILE_DURATION:?}; server samples: \
     {total_samples}; flamegraph: {}",
    svg_path.display()
  );

  let mut leaf_samples = HashMap::<String, isize>::new();
  for (frames, count) in &server_report.data {
    let leaf = frames
      .frames
      .first()
      .and_then(|symbols| symbols.last())
      .map(|symbol| symbol.name())
      .unwrap_or_else(|| "Unknown".to_string());
    *leaf_samples.entry(leaf).or_insert(0) += *count;
  }

  let mut leaf_samples: Vec<_> = leaf_samples.into_iter().collect();
  leaf_samples.sort_by_key(|a| std::cmp::Reverse(a.1));
  println!("top leaf frames (server):");
  for (name, count) in leaf_samples.into_iter().take(20) {
    println!("  {count:>6}  {name}");
  }
}

fn main() {
  let mut framework_echo = BenchServer::start(
    ProtocolKind::Echo,
    ServerRole::Framework,
    free_udp_addr(),
  );
  let mut raw_tokio_echo = BenchServer::start(
    ProtocolKind::Echo,
    ServerRole::RawTokio,
    free_udp_addr(),
  );
  let mut framework_framed_echo = BenchServer::start(
    ProtocolKind::FramedEcho,
    ServerRole::Framework,
    free_udp_addr(),
  );
  let mut raw_tokio_framed_echo = BenchServer::start(
    ProtocolKind::FramedEcho,
    ServerRole::RawTokio,
    free_udp_addr(),
  );

  println!(
    "== echo ping-pong latency (single client, median of {LATENCY_ROUNDS} rounds) =="
  );
  for payload_size in ECHO_PAYLOAD_SIZES {
    run_echo_latency(framework_echo.addr, raw_tokio_echo.addr, payload_size);
  }

  println!("== echo concurrent load (median of {LOAD_ROUNDS} rounds) ==");
  for clients in ECHO_CLIENT_COUNTS {
    for payload_size in ECHO_PAYLOAD_SIZES {
      run_echo_load(
        framework_echo.addr,
        raw_tokio_echo.addr,
        payload_size,
        clients,
      );
    }
  }

  println!(
    "== framed echo ping-pong latency (single client, median of \
     {LATENCY_ROUNDS} rounds) =="
  );
  for body_size in FRAMED_ECHO_BODY_SIZES {
    run_framed_echo_latency(
      framework_framed_echo.addr,
      raw_tokio_framed_echo.addr,
      body_size,
    );
  }

  println!(
    "== framed echo concurrent load (median of {LOAD_ROUNDS} rounds) =="
  );
  for clients in FRAMED_ECHO_CLIENT_COUNTS {
    for body_size in FRAMED_ECHO_BODY_SIZES {
      run_framed_echo_load(
        framework_framed_echo.addr,
        raw_tokio_framed_echo.addr,
        body_size,
        clients,
      );
    }
  }

  println!("== flamegraph ==");
  run_flamegraph_profile(framework_echo.addr);

  raw_tokio_framed_echo.stop();
  framework_framed_echo.stop();
  raw_tokio_echo.stop();
  framework_echo.stop();
}
