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
const LOAD_DURATION: Duration = Duration::from_secs(1);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(200);
const PROFILE_DURATION: Duration = Duration::from_secs(4);
const PROFILE_CLIENTS: usize = 64;
const PROFILE_PAYLOAD: usize = 32;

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

  fn protocol() -> Self::Protocol {
    BenchDatagram
  }
}

fn free_udp_addr() -> SocketAddr {
  let socket = StdUdpSocket::bind("127.0.0.1:0").expect("reserve udp port");
  socket.local_addr().expect("udp local addr")
}

enum ServerKind {
  Raw,
  Framework,
}

async fn run_depot(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
  let mut config = Config::default();
  config.metrics.enabled = false;
  let mut depot = Depot::new(PathBuf::from("./"), &config).expect("depot");
  depot
    .run_datagram::<BenchDatagramProvider>(addr)
    .expect("bind framework datagram server");
  ready_tx.send(()).expect("signal framework server ready");

  let _ = stop_rx.await;
  depot.shutdown_handle().shutdown();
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
            ServerKind::Framework => {
              run_depot(addr, ready_tx, stop_rx).await;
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

async fn load_client(
  addr: SocketAddr, payload_size: usize, deadline: Instant,
) -> u64 {
  let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind load client");
  socket.connect(addr).await.expect("connect load client");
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
      _ => break,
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
    let deadline = Instant::now() + LOAD_DURATION;
    let mut tasks = Vec::with_capacity(clients);

    for _ in 0..clients {
      tasks.push(tokio::spawn(async move {
        load_client(addr, payload_size, deadline).await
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

async fn profile_load(addr: SocketAddr, deadline: Instant) -> u64 {
  let mut tasks = Vec::new();

  for _ in 0..PROFILE_CLIENTS {
    tasks.push(tokio::spawn(async move {
      load_client(addr, PROFILE_PAYLOAD, deadline).await
    }));
  }

  let mut total = 0u64;
  for task in tasks {
    total += task.await.expect("profile task");
  }

  total
}

fn profile_framework(addr: SocketAddr) {
  let guard = pprof::ProfilerGuardBuilder::default()
    .frequency(1000)
    .blocklist(&["libgcc", "pthread", "vdso"])
    .build()
    .expect("start profiler");

  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .thread_name("bench-client")
    .enable_all()
    .build()
    .expect("profile client runtime");
  let deadline = Instant::now() + PROFILE_DURATION;
  let requests = runtime.block_on(profile_load(addr, deadline));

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

  println!(
    "== sequential ping-pong (single client, median of {LATENCY_ROUNDS} rounds) =="
  );
  for payload_size in PAYLOADS {
    bench_ping_pong_pair(framework.addr, raw.addr, payload_size);
  }

  println!("== concurrent sequential load ==");
  for clients in CLIENT_COUNTS {
    for payload_size in PAYLOADS {
      let framework_rate =
        bench_load("framework", framework.addr, payload_size, clients);
      let raw_rate = bench_load("raw tokio", raw.addr, payload_size, clients);
      println!(
        "framework/raw throughput ratio: {:.2}x",
        framework_rate / raw_rate
      );
    }
  }

  println!("== flamegraph ==");
  profile_framework(framework.addr);

  raw.stop();
  framework.stop();
}
