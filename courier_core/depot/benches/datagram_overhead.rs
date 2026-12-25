//! Benchmarks the datagram driver against a raw Tokio UDP echo loop.
//!
//! Run with `cargo bench -p depot --bench datagram_overhead`.
//!
//! The benchmark measures single-client ping-pong latency, concurrent
//! sequential request/response throughput, and profiles the framework server
//! with `pprof`. The flamegraph is written to
//! `target/pprof/datagram_overhead_server.svg`.

use std::{
  io,
  net::{SocketAddr, UdpSocket as StdUdpSocket},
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

const PAYLOADS: [usize; 3] = [32, 1024, 8192];
const CLIENT_COUNTS: [usize; 3] = [1, 16, 64];
const REQUESTS_PER_CLIENT: u64 = 5_000;
const WARMUP_REQUESTS: u64 = 1_000;
const LATENCY_ROUNDS: usize = 5;
const LOAD_DURATION: Duration = Duration::from_millis(500);
const LOAD_ROUNDS: usize = 3;
const REQUEST_TIMEOUT: Duration = Duration::from_millis(200);
const PROFILE_DURATION: Duration = Duration::from_secs(4);
const PROFILE_CLIENTS: usize = 64;
const PROFILE_PAYLOAD: usize = 32;
const HEAVY_REQUESTS_PER_CLIENT: u64 = 5_000;
const HEAVY_HEADER: &[u8] = b"COURIER-H";
const HEAVY_TRAILER: &[u8] = b"END";

struct BenchDatagram;

impl Protocol for BenchDatagram {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:datagram";
}

impl DatagramProtocol for BenchDatagram {
  const INPUT_SIZE: usize = 64 * 1024;
  const OUTPUT_SIZE: usize = 64 * 1024;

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

struct BenchDatagramProvider;

impl DatagramProvider for BenchDatagramProvider {
  type Transport = UdpTransport;
  type Protocol = BenchDatagram;

  fn protocol(&self) -> Self::Protocol {
    BenchDatagram
  }
}

/// A heavier datagram protocol: it parses a small header/trailer frame,
/// validates a sequence-like tag, updates per-peer state and echoes the body.
/// It approximates a request/response protocol with parsing and state instead
/// of a pure byte echo.
struct BenchHeavy {
  last_seq: std::collections::HashMap<SocketAddr, u64>,
  seen: u64,
}

impl BenchHeavy {
  fn new() -> Self {
    Self { last_seq: std::collections::HashMap::new(), seen: 0 }
  }
}

impl Protocol for BenchHeavy {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:datagram-heavy";
}

impl DatagramProtocol for BenchHeavy {
  const INPUT_SIZE: usize = 64 * 1024;
  const OUTPUT_SIZE: usize = 64 * 1024;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    if let Input::Message { peer, payload } = input {
      if payload.len() < HEAVY_HEADER.len() + 8 + HEAVY_TRAILER.len() {
        return Ok(());
      }

      if &payload[..HEAVY_HEADER.len()] != HEAVY_HEADER
        || &payload[payload.len() - HEAVY_TRAILER.len()..] != HEAVY_TRAILER
      {
        return Ok(());
      }

      let seq_bytes: [u8; 8] = payload
        [HEAVY_HEADER.len()..HEAVY_HEADER.len() + 8]
        .try_into()
        .unwrap_or_default();
      let seq = u64::from_le_bytes(seq_bytes);
      if self.last_seq.get(&peer).copied() == Some(seq) {
        return Ok(());
      }
      self.last_seq.insert(peer, seq);
      self.seen += 1;

      let body_start = HEAVY_HEADER.len() + 8;
      let body_end = payload.len() - HEAVY_TRAILER.len();
      let body = payload.slice(body_start..body_end);
      let _ = ctx.write_bytes(peer, body);
    }

    Ok(())
  }
}

struct BenchHeavyProvider;

impl DatagramProvider for BenchHeavyProvider {
  type Transport = UdpTransport;
  type Protocol = BenchHeavy;

  fn protocol(&self) -> Self::Protocol {
    BenchHeavy::new()
  }
}

fn free_udp_addr() -> SocketAddr {
  let socket = StdUdpSocket::bind("127.0.0.1:0").expect("reserve udp port");
  socket.local_addr().expect("udp local addr")
}

enum ServerKind {
  Raw,
  RawHeavy,
  Framework,
  Heavy,
}

async fn run_depot<P: DatagramProvider>(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  stop_rx: tokio::sync::oneshot::Receiver<()>, provider: P,
) {
  let mut config = Config::default();
  config.metrics.enabled = false;
  let mut depot = Depot::new(PathBuf::from("./"), &config).expect("depot");
  depot.run_datagram(addr, provider).expect("bind framework datagram server");
  ready_tx.send(()).expect("signal framework server ready");

  let _ = stop_rx.await;
  depot.cancellation_token().cancel();
  depot.wait().await;
}

struct Server {
  addr: SocketAddr,
  stop: Option<tokio::sync::oneshot::Sender<()>>,
  handle: Option<thread::JoinHandle<()>>,
}

impl Server {
  fn start(kind: ServerKind, addr: SocketAddr) -> Self {
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
    let handle = thread::Builder::new()
      .name("bench-server-main".into())
      .spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
          .worker_threads(2)
          .thread_name("bench-server")
          .enable_all()
          .build()
          .expect("server runtime");

        runtime.block_on(async move {
          match kind {
            ServerKind::Raw => {
              let socket =
                UdpSocket::bind(addr).await.expect("bind raw udp server");
              ready_tx.send(()).expect("signal raw server ready");

              let mut buf = vec![0u8; 64 * 1024];
              loop {
                tokio::select! {
                  _ = &mut stop_rx => break,
                  result = socket.recv_from(&mut buf) => {
                    let Ok((len, peer)) = result else { break };
                    let _ = socket.send_to(&buf[..len], peer).await;
                  },
                }
              }
            },
            ServerKind::RawHeavy => {
              let socket =
                UdpSocket::bind(addr).await.expect("bind raw heavy server");
              ready_tx.send(()).expect("signal raw heavy server ready");

              let mut buf = vec![0u8; 64 * 1024];
              let mut last_seq = std::collections::HashMap::new();
              loop {
                tokio::select! {
                  _ = &mut stop_rx => break,
                  result = socket.recv_from(&mut buf) => {
                    let Ok((len, peer)) = result else { break };
                    let payload = &buf[..len];
                    if payload.len() < HEAVY_HEADER.len() + 8 + HEAVY_TRAILER.len() {
                      continue;
                    }
                    if &payload[..HEAVY_HEADER.len()] != HEAVY_HEADER
                      || &payload[len - HEAVY_TRAILER.len()..] != HEAVY_TRAILER
                    {
                      continue;
                    }
                    let seq = u64::from_le_bytes(
                      payload[HEAVY_HEADER.len()..HEAVY_HEADER.len() + 8]
                        .try_into()
                        .unwrap_or_default(),
                    );
                    if last_seq.get(&peer).copied() == Some(seq) {
                      continue;
                    }
                    last_seq.insert(peer, seq);
                    let body_start = HEAVY_HEADER.len() + 8;
                    let body_end = len - HEAVY_TRAILER.len();
                    let _ = socket.send_to(&payload[body_start..body_end], peer).await;
                  },
                }
              }
            },
            ServerKind::Framework => {
              run_depot::<BenchDatagramProvider>(
                addr,
                ready_tx,
                stop_rx,
                BenchDatagramProvider,
              )
              .await;
            },
            ServerKind::Heavy => {
              run_depot::<BenchHeavyProvider>(
                addr,
                ready_tx,
                stop_rx,
                BenchHeavyProvider,
              )
              .await;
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

impl Drop for Server {
  fn drop(&mut self) {
    self.stop();
  }
}

async fn ping_pong(
  addr: SocketAddr, requests: u64, payload_size: usize,
) -> (Duration, u64) {
  let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind client");
  socket.connect(addr).await.expect("connect client");
  let request = vec![0xAB; payload_size];
  let mut response = vec![0u8; payload_size];
  let mut completed = 0u64;

  let start = Instant::now();
  for _ in 0..requests {
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(REQUEST_TIMEOUT, socket.recv(&mut response))
      .await
    {
      Ok(Ok(n)) if n == payload_size => completed += 1,
      _ => break,
    }
  }

  (start.elapsed(), completed)
}

fn measure_ping_pong(
  addr: SocketAddr, requests: u64, payload_size: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("client runtime");

  runtime.block_on(ping_pong(addr, WARMUP_REQUESTS, payload_size));
  let (elapsed, completed) =
    runtime.block_on(ping_pong(addr, requests, payload_size));
  if completed == 0 {
    return f64::INFINITY;
  }

  elapsed.as_secs_f64() * 1e6 / completed as f64
}

fn median(values: &mut [f64]) -> f64 {
  values.sort_by(|a, b| a.total_cmp(b));
  values[values.len() / 2]
}

fn bench_ping_pong_pair(
  framework_addr: SocketAddr, raw_addr: SocketAddr, payload_size: usize,
) -> (f64, f64) {
  let mut framework_samples = Vec::with_capacity(LATENCY_ROUNDS);
  let mut raw_samples = Vec::with_capacity(LATENCY_ROUNDS);

  for round in 0..LATENCY_ROUNDS {
    if round % 2 == 0 {
      framework_samples.push(measure_ping_pong(
        framework_addr,
        REQUESTS_PER_CLIENT,
        payload_size,
      ));
      raw_samples.push(measure_ping_pong(
        raw_addr,
        REQUESTS_PER_CLIENT,
        payload_size,
      ));
    } else {
      raw_samples.push(measure_ping_pong(
        raw_addr,
        REQUESTS_PER_CLIENT,
        payload_size,
      ));
      framework_samples.push(measure_ping_pong(
        framework_addr,
        REQUESTS_PER_CLIENT,
        payload_size,
      ));
    }
  }

  let framework = median(&mut framework_samples);
  let raw = median(&mut raw_samples);

  println!(
    "framework  payload={payload_size:>5}B median {framework:>8.2} us/req \
     ({:>10.0} req/s)",
    1e6 / framework,
  );
  println!(
    "raw tokio  payload={payload_size:>5}B median {raw:>8.2} us/req \
     ({:>10.0} req/s)",
    1e6 / raw,
  );
  println!("framework/raw latency ratio: {:.2}x", framework / raw);

  (framework, raw)
}

/// Binds and connects every load client before the measurement window starts.
///
/// Creating a loopback UDP socket is surprisingly expensive in some
/// environments (tens of milliseconds per socket), so binding inside the timed
/// loop would measure socket setup instead of the server.
async fn prepare_clients(addr: SocketAddr, clients: usize) -> Vec<UdpSocket> {
  let mut sockets = Vec::with_capacity(clients);
  for _ in 0..clients {
    let socket =
      UdpSocket::bind("127.0.0.1:0").await.expect("bind load client");
    socket.connect(addr).await.expect("connect load client");
    sockets.push(socket);
  }
  sockets
}

async fn load_client(
  socket: UdpSocket, payload_size: usize, deadline: Instant,
) -> u64 {
  let request = vec![0xAB; payload_size];
  let mut response = vec![0u8; payload_size];
  let mut completed = 0u64;

  while Instant::now() < deadline {
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(REQUEST_TIMEOUT, socket.recv(&mut response))
      .await
    {
      Ok(Ok(n)) if n == payload_size => completed += 1,
      Ok(Ok(_)) => {},
      _ => {},
    }
  }

  completed
}

fn bench_load(
  label: &str, addr: SocketAddr, payload_size: usize, clients: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .thread_name("bench-client")
    .enable_all()
    .build()
    .expect("load runtime");

  runtime.block_on(async {
    let sockets = prepare_clients(addr, clients).await;
    let deadline = Instant::now() + LOAD_DURATION;
    let mut tasks = Vec::with_capacity(clients);

    for socket in sockets {
      tasks.push(tokio::spawn(async move {
        load_client(socket, payload_size, deadline).await
      }));
    }

    let mut total = 0u64;
    for task in tasks {
      total += task.await.expect("load task");
    }

    let seconds = LOAD_DURATION.as_secs_f64();
    println!(
      "{label:<10} payload={payload_size:>5}B clients={clients:>3} \
       {:>10.0} req/s {:>8.1} MB/s",
      total as f64 / seconds,
      total as f64 * payload_size as f64 / seconds / 1_048_576.0,
    );

    total as f64 / seconds
  })
}

fn heavy_request(seq: u64, body: usize) -> Vec<u8> {
  let mut packet =
    Vec::with_capacity(HEAVY_HEADER.len() + 8 + body + HEAVY_TRAILER.len());
  packet.extend_from_slice(HEAVY_HEADER);
  packet.extend_from_slice(&seq.to_le_bytes());
  packet.extend(std::iter::repeat_n(0xAB, body));
  packet.extend_from_slice(HEAVY_TRAILER);
  packet
}

async fn heavy_ping_pong(
  addr: SocketAddr, requests: u64, body_size: usize,
) -> (Duration, u64) {
  let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind heavy client");
  socket.connect(addr).await.expect("connect heavy client");
  let mut response = vec![0u8; body_size];
  let mut completed = 0u64;

  let start = Instant::now();
  for seq in 1..=requests {
    let request = heavy_request(seq, body_size);
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(REQUEST_TIMEOUT, socket.recv(&mut response))
      .await
    {
      Ok(Ok(n)) if n == body_size => completed += 1,
      _ => break,
    }
  }

  (start.elapsed(), completed)
}

fn measure_heavy_ping_pong(
  addr: SocketAddr, requests: u64, body_size: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("heavy client runtime");

  runtime.block_on(heavy_ping_pong(addr, WARMUP_REQUESTS, body_size));
  let (elapsed, completed) =
    runtime.block_on(heavy_ping_pong(addr, requests, body_size));
  if completed == 0 {
    return f64::INFINITY;
  }

  elapsed.as_secs_f64() * 1e6 / completed as f64
}

fn bench_heavy_ping_pong_pair(
  framework_addr: SocketAddr, raw_addr: SocketAddr, body_size: usize,
) -> (f64, f64) {
  let mut framework_samples = Vec::with_capacity(LATENCY_ROUNDS);
  let mut raw_samples = Vec::with_capacity(LATENCY_ROUNDS);

  for round in 0..LATENCY_ROUNDS {
    if round % 2 == 0 {
      framework_samples.push(measure_heavy_ping_pong(
        framework_addr,
        HEAVY_REQUESTS_PER_CLIENT,
        body_size,
      ));
      raw_samples.push(measure_heavy_ping_pong(
        raw_addr,
        HEAVY_REQUESTS_PER_CLIENT,
        body_size,
      ));
    } else {
      raw_samples.push(measure_heavy_ping_pong(
        raw_addr,
        HEAVY_REQUESTS_PER_CLIENT,
        body_size,
      ));
      framework_samples.push(measure_heavy_ping_pong(
        framework_addr,
        HEAVY_REQUESTS_PER_CLIENT,
        body_size,
      ));
    }
  }

  let framework = median(&mut framework_samples);
  let raw = median(&mut raw_samples);
  println!(
    "heavy framework  body={body_size:>5}B median {framework:>8.2} us/req \
     ({:>10.0} req/s)",
    1e6 / framework,
  );
  println!(
    "heavy raw tokio  body={body_size:>5}B median {raw:>8.2} us/req \
     ({:>10.0} req/s)",
    1e6 / raw,
  );
  println!("heavy framework/raw latency ratio: {:.2}x", framework / raw);

  (framework, raw)
}

async fn heavy_load_client(
  socket: UdpSocket, body_size: usize, deadline: Instant,
) -> u64 {
  let mut response = vec![0u8; body_size];
  let mut completed = 0u64;
  let mut seq = 1u64;

  while Instant::now() < deadline {
    let request = heavy_request(seq, body_size);
    if socket.send(&request).await.is_err() {
      break;
    }

    match tokio::time::timeout(REQUEST_TIMEOUT, socket.recv(&mut response))
      .await
    {
      Ok(Ok(n)) if n == body_size => completed += 1,
      Ok(Ok(_)) => {},
      _ => {},
    }

    seq += 1;
  }

  completed
}

fn bench_load_pair(
  framework_addr: SocketAddr, raw_addr: SocketAddr, payload_size: usize,
  clients: usize,
) {
  let mut framework_samples = Vec::with_capacity(LOAD_ROUNDS);
  let mut raw_samples = Vec::with_capacity(LOAD_ROUNDS);

  for round in 0..LOAD_ROUNDS {
    if round % 2 == 0 {
      framework_samples.push(bench_load(
        "framework",
        framework_addr,
        payload_size,
        clients,
      ));
      raw_samples.push(bench_load(
        "raw tokio",
        raw_addr,
        payload_size,
        clients,
      ));
    } else {
      raw_samples.push(bench_load(
        "raw tokio",
        raw_addr,
        payload_size,
        clients,
      ));
      framework_samples.push(bench_load(
        "framework",
        framework_addr,
        payload_size,
        clients,
      ));
    }
  }

  let framework = median(&mut framework_samples);
  let raw = median(&mut raw_samples);
  println!(
    "median payload={payload_size:>5}B clients={clients:>3} \
     framework {framework:>10.0} req/s raw {raw:>10.0} req/s ratio {:.2}x",
    framework / raw
  );
}

fn bench_heavy_load(
  label: &str, addr: SocketAddr, body_size: usize, clients: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .thread_name("bench-client")
    .enable_all()
    .build()
    .expect("heavy load runtime");

  runtime.block_on(async {
    let sockets = prepare_clients(addr, clients).await;
    let deadline = Instant::now() + LOAD_DURATION;
    let mut tasks = Vec::with_capacity(clients);

    for socket in sockets {
      tasks.push(tokio::spawn(async move {
        heavy_load_client(socket, body_size, deadline).await
      }));
    }

    let mut total = 0u64;
    for task in tasks {
      total += task.await.expect("heavy load task");
    }

    let seconds = LOAD_DURATION.as_secs_f64();
    println!(
      "{label:<10} body={body_size:>5}B clients={clients:>3} \
       {:>10.0} req/s {:>8.1} MB/s",
      total as f64 / seconds,
      total as f64 * body_size as f64 / seconds / 1_048_576.0,
    );

    total as f64 / seconds
  })
}

fn bench_heavy_load_pair(
  framework_addr: SocketAddr, raw_addr: SocketAddr, body_size: usize,
  clients: usize,
) {
  let mut framework_samples = Vec::with_capacity(LOAD_ROUNDS);
  let mut raw_samples = Vec::with_capacity(LOAD_ROUNDS);

  for round in 0..LOAD_ROUNDS {
    if round % 2 == 0 {
      framework_samples.push(bench_heavy_load(
        "heavy fw",
        framework_addr,
        body_size,
        clients,
      ));
      raw_samples.push(bench_heavy_load(
        "heavy raw",
        raw_addr,
        body_size,
        clients,
      ));
    } else {
      raw_samples.push(bench_heavy_load(
        "heavy raw",
        raw_addr,
        body_size,
        clients,
      ));
      framework_samples.push(bench_heavy_load(
        "heavy fw",
        framework_addr,
        body_size,
        clients,
      ));
    }
  }

  let framework = median(&mut framework_samples);
  let raw = median(&mut raw_samples);
  println!(
    "heavy median body={body_size:>5}B clients={clients:>3} \
     framework {framework:>10.0} req/s raw {raw:>10.0} req/s ratio {:.2}x",
    framework / raw
  );
}

async fn profile_load(sockets: Vec<UdpSocket>, deadline: Instant) -> u64 {
  let mut tasks = Vec::new();

  for socket in sockets {
    tasks.push(tokio::spawn(async move {
      load_client(socket, PROFILE_PAYLOAD, deadline).await
    }));
  }

  let mut total = 0u64;
  for task in tasks {
    total += task.await.expect("profile task");
  }

  total
}

fn profile_framework(addr: SocketAddr) {
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .thread_name("bench-client")
    .enable_all()
    .build()
    .expect("profile client runtime");

  let sockets = runtime.block_on(prepare_clients(addr, PROFILE_CLIENTS));

  let guard = pprof::ProfilerGuardBuilder::default()
    .frequency(1000)
    .blocklist(&["libgcc", "pthread", "vdso"])
    .build()
    .expect("start profiler");

  let deadline = Instant::now() + PROFILE_DURATION;
  let requests = runtime.block_on(profile_load(sockets, deadline));

  let report = guard.report().build().expect("build profile report");
  drop(guard);

  let mut server_data = std::collections::HashMap::new();
  for (frames, count) in report.data {
    if frames.thread_name.starts_with("bench-server") {
      *server_data.entry(frames).or_insert(0isize) += count;
    }
  }

  let total: isize = server_data.values().sum();
  let server_report =
    pprof::Report { data: server_data, timing: report.timing };
  let output_dir =
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pprof");
  std::fs::create_dir_all(&output_dir).expect("create pprof dir");
  let output_dir = output_dir.canonicalize().unwrap_or(output_dir);
  let svg_path = output_dir.join("datagram_overhead_server.svg");
  let file = std::fs::File::create(&svg_path).expect("create flamegraph");
  server_report.flamegraph(file).expect("write flamegraph");

  println!(
    "profiled {requests} requests in {:?}; server samples: {total}; \
     flamegraph: {}",
    PROFILE_DURATION,
    svg_path.display()
  );

  let mut leaf_counts = std::collections::HashMap::<String, isize>::new();
  for (frames, count) in &server_report.data {
    let leaf = frames
      .frames
      .first()
      .and_then(|symbols| symbols.last())
      .map(|symbol| symbol.name())
      .unwrap_or_else(|| "Unknown".to_string());
    *leaf_counts.entry(leaf).or_insert(0) += *count;
  }

  let mut leaf_counts: Vec<_> = leaf_counts.into_iter().collect();
  leaf_counts.sort_by_key(|a| std::cmp::Reverse(a.1));
  println!("top leaf frames (server):");
  for (name, count) in leaf_counts.into_iter().take(20) {
    println!("  {count:>6}  {name}");
  }
}

fn main() {
  let framework_addr = free_udp_addr();
  let mut framework = Server::start(ServerKind::Framework, framework_addr);

  let raw_addr = free_udp_addr();
  let mut raw = Server::start(ServerKind::Raw, raw_addr);

  let heavy_addr = free_udp_addr();
  let mut heavy = Server::start(ServerKind::Heavy, heavy_addr);

  let raw_heavy_addr = free_udp_addr();
  let mut raw_heavy = Server::start(ServerKind::RawHeavy, raw_heavy_addr);

  println!(
    "== sequential ping-pong (single client, median of {LATENCY_ROUNDS} rounds) =="
  );
  for payload_size in PAYLOADS {
    bench_ping_pong_pair(framework.addr, raw.addr, payload_size);
  }

  println!("== concurrent sequential load (median of {LOAD_ROUNDS} rounds) ==");
  for clients in CLIENT_COUNTS {
    for payload_size in PAYLOADS {
      bench_load_pair(framework.addr, raw.addr, payload_size, clients);
    }
  }

  println!("== heavy protocol (parse header/seq/trailer + state) ==");
  for body_size in [32usize, 1024] {
    bench_heavy_ping_pong_pair(heavy.addr, raw_heavy.addr, body_size);
  }
  for clients in [1usize, 16, 64] {
    for body_size in [32usize, 1024] {
      bench_heavy_load_pair(heavy.addr, raw_heavy.addr, body_size, clients);
    }
  }

  println!("== flamegraph ==");
  profile_framework(framework.addr);

  raw_heavy.stop();
  heavy.stop();
  raw.stop();
  framework.stop();
}
