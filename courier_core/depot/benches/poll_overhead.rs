//! Benchmarks the per-round event-loop overhead of the stream driver.
//!
//! Run with `cargo bench -p depot --bench poll_overhead`.
//!
//! The benchmark compares a minimal Tokio TCP echo loop with the Courier
//! stream driver running an equivalent protocol. It also samples the server
//! thread with `pprof` and writes a flamegraph to
//! `target/pprof/poll_overhead_server.svg`.
//!
//! Payload sizes are kept below the protocol's output budget so every request
//! completes in a single driver round.

use std::{
  io,
  net::{SocketAddr, TcpListener},
  path::PathBuf,
  sync::mpsc,
  task::{Poll, Waker},
  thread,
  time::{Duration, Instant},
};

use depot::{Config, Depot, StreamProvider};
use network::transport::tcp::TcpTransport;
use protocol::{
  Protocol,
  stream::{Context, Input, StreamProtocol, close::CloseMode},
};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::{TcpListener as TokioTcpListener, TcpStream},
};

const PAYLOAD_SMALL: usize = 32;
const PAYLOAD_MEDIUM: usize = 1024;
const PAYLOAD_LARGE: usize = 8192;
const PAYLOADS: [usize; 3] = [PAYLOAD_SMALL, PAYLOAD_MEDIUM, PAYLOAD_LARGE];
const CONNECTION_COUNTS: [usize; 3] = [1, 16, 64];
const REQUESTS_PER_CONNECTION: u64 = 5_000;
const LATENCY_ROUNDS: usize = 5;
const WARMUP_REQUESTS: u64 = 1_000;
const PROFILE_DURATION: Duration = Duration::from_secs(4);
const PROFILE_CONNECTIONS: usize = 64;
const LOAD_DURATION: Duration = Duration::from_secs(1);
const PIPELINE_BATCH: usize = 16;
const STREAM_RESPONSE: usize = 64 * 1024;
const STREAM_CHUNK: usize = 16 * 1024;
const STREAM_REQUESTS_PER_CONNECTION: u64 = 2_000;
const MULTIPART_HEADER: usize = 64;
const MULTIPART_BODY: usize = 1024;
const MULTIPART_TRAILER: usize = 32;
const MULTIPART_PAYLOAD: usize =
  MULTIPART_HEADER + MULTIPART_BODY + MULTIPART_TRAILER;
const MULTIPART_HEADER_BYTES: [u8; MULTIPART_HEADER] = [b'H'; MULTIPART_HEADER];
const MULTIPART_BODY_BYTES: [u8; MULTIPART_BODY] = [b'B'; MULTIPART_BODY];
const MULTIPART_TRAILER_BYTES: [u8; MULTIPART_TRAILER] =
  [b'T'; MULTIPART_TRAILER];

/// The echo protocol used by the benchmark, equivalent to the raw echo loop.
struct BenchEcho;

impl Protocol for BenchEcho {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:echo";
}

impl StreamProtocol for BenchEcho {
  const INPUT_SIZE: usize = 16 * 1024;
  const OUTPUT_SIZE: usize = 16 * 1024;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Data(payload) => {
        let _ = ctx.write_bytes_all(payload);
        Ok(())
      },
      Input::Closed(_) => {
        ctx.close(CloseMode::Graceful);
        Ok(())
      },
      _ => Ok(()),
    }
  }
}

struct BenchProvider;

impl StreamProvider for BenchProvider {
  type Transport = TcpTransport;
  type Protocol = BenchEcho;

  fn protocol(&self) -> Self::Protocol {
    BenchEcho
  }
}

/// Echoes one byte with a fixed-size response emitted across several poll
/// rounds, so every response exercises the driver's streaming poll path.
#[derive(Default)]
struct BenchStream {
  remaining: usize,
}

impl Protocol for BenchStream {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:stream";
}

impl StreamProtocol for BenchStream {
  const INPUT_SIZE: usize = 16 * 1024;
  const OUTPUT_SIZE: usize = STREAM_CHUNK;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Data(_) => {
        self.remaining = STREAM_RESPONSE;
        self.emit(ctx);
        Ok(())
      },
      Input::Closed(_) => {
        ctx.close(CloseMode::Graceful);
        Ok(())
      },
      _ => Ok(()),
    }
  }

  fn poll(
    &mut self, ctx: &mut Context<'_, Self::Command>, _: &Waker,
  ) -> Poll<Result<(), Self::Error>> {
    self.emit(ctx);
    if self.remaining > 0 { Poll::Pending } else { Poll::Ready(Ok(())) }
  }
}

impl BenchStream {
  fn emit(&mut self, ctx: &mut Context<'_, ()>) {
    if self.remaining == 0 {
      return;
    }

    let chunk = self.remaining.min(STREAM_CHUNK);
    let _ = ctx.write_bytes_all(protocol::Payload::from(vec![0xCD; chunk]));
    self.remaining -= chunk;
  }
}

struct BenchStreamProvider;

impl StreamProvider for BenchStreamProvider {
  type Transport = TcpTransport;
  type Protocol = BenchStream;

  fn protocol(&self) -> Self::Protocol {
    BenchStream::default()
  }
}

/// Emits a fixed-size response split into three payloads (header, body and
/// trailer), exercising the driver's vectored write path.
struct BenchMultiPart;

impl Protocol for BenchMultiPart {
  type Command = ();
  type Error = io::Error;

  const NAME: &'static str = "bench:multipart";
}

impl StreamProtocol for BenchMultiPart {
  const INPUT_SIZE: usize = 16 * 1024;
  const OUTPUT_SIZE: usize = 16 * 1024;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Data(_) => {
        let _ = ctx.write_bytes_all(protocol::Payload::from_static(
          &MULTIPART_HEADER_BYTES,
        ));
        let _ = ctx.write_bytes_all(protocol::Payload::from_static(
          &MULTIPART_BODY_BYTES,
        ));
        let _ = ctx.write_bytes_all(protocol::Payload::from_static(
          &MULTIPART_TRAILER_BYTES,
        ));
        Ok(())
      },
      Input::Closed(_) => {
        ctx.close(CloseMode::Graceful);
        Ok(())
      },
      _ => Ok(()),
    }
  }
}

struct BenchMultiPartProvider;

impl StreamProvider for BenchMultiPartProvider {
  type Transport = TcpTransport;
  type Protocol = BenchMultiPart;

  fn protocol(&self) -> Self::Protocol {
    BenchMultiPart
  }
}

fn free_port() -> SocketAddr {
  let listener = TcpListener::bind("127.0.0.1:0").expect("reserve port");
  let addr = listener.local_addr().expect("local addr");
  drop(listener);
  addr
}

enum ServerKind {
  Raw,
  RawStreaming,
  RawMultiPart,
  RawMultiPartContiguous,
  Framework,
  Streaming,
  MultiPart,
}

async fn run_depot<P: StreamProvider + Send + 'static>(
  addr: SocketAddr, ready_tx: mpsc::Sender<()>,
  stop_rx: tokio::sync::oneshot::Receiver<()>, provider: P,
) {
  let mut config = Config::default();
  config.metrics.enabled = false;
  let mut depot = Depot::new(PathBuf::from("./"), &config).expect("depot");
  depot.run_stream(addr, provider).expect("bind framework server");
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
              let listener =
                TokioTcpListener::bind(addr).await.expect("bind raw server");
              ready_tx.send(()).expect("signal raw server ready");

              loop {
                tokio::select! {
                  _ = &mut stop_rx => break,
                  accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let _ = stream.set_nodelay(true);
                    tokio::spawn(raw_echo(stream));
                  },
                }
              }
            },
            ServerKind::RawStreaming => {
              let listener = TokioTcpListener::bind(addr)
                .await
                .expect("bind raw streaming server");
              ready_tx.send(()).expect("signal raw server ready");

              loop {
                tokio::select! {
                  _ = &mut stop_rx => break,
                  accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let _ = stream.set_nodelay(true);
                    tokio::spawn(raw_streaming_server(stream));
                  },
                }
              }
            },
            ServerKind::Framework => {
              run_depot::<BenchProvider>(
                addr,
                ready_tx,
                stop_rx,
                BenchProvider,
              )
              .await;
            },
            ServerKind::Streaming => {
              run_depot::<BenchStreamProvider>(
                addr,
                ready_tx,
                stop_rx,
                BenchStreamProvider,
              )
              .await;
            },
            ServerKind::MultiPart => {
              run_depot::<BenchMultiPartProvider>(
                addr,
                ready_tx,
                stop_rx,
                BenchMultiPartProvider,
              )
              .await;
            },
            ServerKind::RawMultiPart => {
              let listener = TokioTcpListener::bind(addr)
                .await
                .expect("bind raw multipart server");
              ready_tx.send(()).expect("signal raw multipart ready");

              loop {
                tokio::select! {
                  _ = &mut stop_rx => break,
                  accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let _ = stream.set_nodelay(true);
                    tokio::spawn(raw_multipart_server(stream));
                  },
                }
              }
            },
            ServerKind::RawMultiPartContiguous => {
              let listener = TokioTcpListener::bind(addr)
                .await
                .expect("bind raw contiguous multipart server");
              ready_tx.send(()).expect("signal raw contiguous multipart ready");

              loop {
                tokio::select! {
                  _ = &mut stop_rx => break,
                  accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let _ = stream.set_nodelay(true);
                    tokio::spawn(raw_multipart_contiguous_server(stream));
                  },
                }
              }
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

async fn raw_streaming_server(mut stream: TcpStream) {
  let mut request = [0u8; 1];
  let response = vec![0xCDu8; STREAM_RESPONSE];

  while stream.read_exact(&mut request).await.is_ok() {
    if stream.write_all(&response).await.is_err() {
      break;
    }
  }
}

async fn raw_multipart_server(mut stream: TcpStream) {
  let header = vec![b'H'; MULTIPART_HEADER];
  let body = vec![b'B'; MULTIPART_BODY];
  let trailer = vec![b'T'; MULTIPART_TRAILER];
  let mut request = [0u8; 1];

  while stream.read_exact(&mut request).await.is_ok() {
    if stream.write_all(&header).await.is_err()
      || stream.write_all(&body).await.is_err()
      || stream.write_all(&trailer).await.is_err()
    {
      break;
    }
  }
}

async fn raw_multipart_contiguous_server(mut stream: TcpStream) {
  let mut response = Vec::with_capacity(MULTIPART_PAYLOAD);
  response.extend_from_slice(&MULTIPART_HEADER_BYTES);
  response.extend_from_slice(&MULTIPART_BODY_BYTES);
  response.extend_from_slice(&MULTIPART_TRAILER_BYTES);
  let mut request = [0u8; 1];

  while stream.read_exact(&mut request).await.is_ok() {
    if stream.write_all(&response).await.is_err() {
      break;
    }
  }
}

async fn raw_echo(mut stream: TcpStream) {
  let mut buf = vec![0u8; 16 * 1024];

  loop {
    match stream.read(&mut buf).await {
      Ok(0) | Err(_) => break,
      Ok(read) => {
        if stream.write_all(&buf[..read]).await.is_err() {
          break;
        }
      },
    }
  }
}

async fn ping_pong(
  addr: SocketAddr, requests: u64, payload_size: usize,
) -> Duration {
  let stream = TcpStream::connect(addr).await.expect("connect client");
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  let request = vec![0xAB; payload_size];
  let mut response = vec![0u8; payload_size];

  let start = Instant::now();
  for _ in 0..requests {
    write.write_all(&request).await.expect("write request");
    read.read_exact(&mut response).await.expect("read response");
  }

  start.elapsed()
}

fn measure_ping_pong(
  addr: SocketAddr, requests: u64, payload_size: usize,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("client runtime");

  runtime.block_on(ping_pong(addr, WARMUP_REQUESTS, payload_size));
  let elapsed = runtime.block_on(ping_pong(addr, requests, payload_size));
  elapsed.as_secs_f64() * 1e6 / requests as f64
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
        REQUESTS_PER_CONNECTION,
        payload_size,
      ));
      raw_samples.push(measure_ping_pong(
        raw_addr,
        REQUESTS_PER_CONNECTION,
        payload_size,
      ));
    } else {
      raw_samples.push(measure_ping_pong(
        raw_addr,
        REQUESTS_PER_CONNECTION,
        payload_size,
      ));
      framework_samples.push(measure_ping_pong(
        framework_addr,
        REQUESTS_PER_CONNECTION,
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

async fn load_sequential(
  addr: SocketAddr, payload_size: usize, deadline: Instant,
) -> u64 {
  let stream = TcpStream::connect(addr).await.expect("connect load");
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  let request = vec![0xAB; payload_size];
  let mut response = vec![0u8; payload_size];
  let mut count = 0u64;

  while Instant::now() < deadline {
    for _ in 0..64 {
      write.write_all(&request).await.expect("write load");
      read.read_exact(&mut response).await.expect("read load");
      count += 1;
    }
  }

  count
}

async fn load_pipelined(
  addr: SocketAddr, payload_size: usize, deadline: Instant,
) -> u64 {
  let stream = TcpStream::connect(addr).await.expect("connect load");
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  let request = vec![0xAB; payload_size * PIPELINE_BATCH];
  let mut response = vec![0u8; payload_size * PIPELINE_BATCH];
  let mut count = 0u64;

  while Instant::now() < deadline {
    write.write_all(&request).await.expect("write load");
    read.read_exact(&mut response).await.expect("read load");
    count += PIPELINE_BATCH as u64;
  }

  count
}

async fn stream_request(addr: SocketAddr, requests: u64) -> Duration {
  let stream = TcpStream::connect(addr).await.expect("connect stream");
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  let request = [0xABu8; 1];
  let mut response = vec![0u8; STREAM_RESPONSE];

  let start = Instant::now();
  for _ in 0..requests {
    write.write_all(&request).await.expect("write stream request");
    read.read_exact(&mut response).await.expect("read stream response");
  }

  start.elapsed()
}

fn bench_streaming(label: &str, addr: SocketAddr) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("stream client runtime");

  runtime.block_on(stream_request(addr, STREAM_REQUESTS_PER_CONNECTION));
  let elapsed =
    runtime.block_on(stream_request(addr, STREAM_REQUESTS_PER_CONNECTION));
  let seconds = elapsed.as_secs_f64();
  let rate = STREAM_REQUESTS_PER_CONNECTION as f64 / seconds;
  let throughput = rate * STREAM_RESPONSE as f64 / 1_048_576.0;

  println!(
    "{label:<10} response={}B chunks={} requests={} \
     {:.0} req/s {:.1} MB/s {:.2} us/req",
    STREAM_RESPONSE,
    STREAM_RESPONSE / STREAM_CHUNK,
    STREAM_REQUESTS_PER_CONNECTION,
    rate,
    throughput,
    seconds * 1e6 / STREAM_REQUESTS_PER_CONNECTION as f64,
  );

  rate
}

async fn multipart_request(addr: SocketAddr, requests: u64) -> Duration {
  let stream = TcpStream::connect(addr).await.expect("connect multipart");
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  let request = [0xABu8; 1];
  let mut response = vec![0u8; MULTIPART_PAYLOAD];

  let start = Instant::now();
  for _ in 0..requests {
    write.write_all(&request).await.expect("write multipart request");
    read.read_exact(&mut response).await.expect("read multipart response");
  }

  start.elapsed()
}

fn bench_multipart(label: &str, addr: SocketAddr) -> f64 {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("multipart client runtime");

  runtime.block_on(multipart_request(addr, STREAM_REQUESTS_PER_CONNECTION));
  let elapsed =
    runtime.block_on(multipart_request(addr, STREAM_REQUESTS_PER_CONNECTION));
  let seconds = elapsed.as_secs_f64();
  let rate = STREAM_REQUESTS_PER_CONNECTION as f64 / seconds;
  let throughput = rate * MULTIPART_PAYLOAD as f64 / 1_048_576.0;

  println!(
    "{label:<10} header={}B body={}B trailer={}B requests={} \
     {:.0} req/s {:.1} MB/s {:.2} us/req",
    MULTIPART_HEADER,
    MULTIPART_BODY,
    MULTIPART_TRAILER,
    STREAM_REQUESTS_PER_CONNECTION,
    rate,
    throughput,
    seconds * 1e6 / STREAM_REQUESTS_PER_CONNECTION as f64,
  );

  rate
}

fn bench_load(
  label: &str, addr: SocketAddr, payload_size: usize, connections: usize,
  pipelined: bool,
) -> f64 {
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .thread_name("bench-client")
    .enable_all()
    .build()
    .expect("load runtime");

  runtime.block_on(async {
    let deadline = Instant::now() + LOAD_DURATION;
    let mut tasks = Vec::with_capacity(connections);

    for _ in 0..connections {
      tasks.push(tokio::spawn(async move {
        if pipelined {
          load_pipelined(addr, payload_size, deadline).await
        } else {
          load_sequential(addr, payload_size, deadline).await
        }
      }));
    }

    let mut total = 0u64;
    for task in tasks {
      total += task.await.expect("load task");
    }

    let seconds = LOAD_DURATION.as_secs_f64();
    println!(
      "{label:<10} payload={payload_size:>5}B conns={connections:>3} \
       mode={:<10} {:>10.0} req/s {:>8.1} MB/s",
      if pipelined { "pipelined" } else { "sequential" },
      total as f64 / seconds,
      total as f64 * payload_size as f64 / seconds / 1_048_576.0,
    );

    total as f64 / seconds
  })
}

async fn profile_load(addr: SocketAddr, deadline: Instant) -> u64 {
  let mut tasks = Vec::new();

  for _ in 0..PROFILE_CONNECTIONS {
    tasks.push(tokio::spawn(async move {
      load_sequential(addr, PAYLOAD_SMALL, deadline).await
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
  let svg_path = output_dir.join("poll_overhead_server.svg");
  let file = std::fs::File::create(&svg_path).expect("create flamegraph");
  server_report.flamegraph(file).expect("write flamegraph");

  println!(
    "profiled {requests} requests in {:?}; server samples: {total}; \
     flamegraph: {}",
    PROFILE_DURATION,
    svg_path.display()
  );

  let is_select_frame =
    |name: &str| name.contains("next_event") && name.contains("PollFn");
  let select_leaf: isize = server_report
    .data
    .iter()
    .filter(|(frames, _)| {
      frames
        .frames
        .first()
        .and_then(|symbols| symbols.last())
        .map(|symbol| is_select_frame(&symbol.name()))
        .unwrap_or(false)
    })
    .map(|(_, count)| *count)
    .sum();
  let select_stack: isize = server_report
    .data
    .iter()
    .filter(|(frames, _)| {
      frames
        .frames
        .iter()
        .flatten()
        .any(|symbol| is_select_frame(&symbol.name()))
    })
    .map(|(_, count)| *count)
    .sum();
  let percent = |samples: isize| {
    if total == 0 { 0.0 } else { samples as f64 * 100.0 / total as f64 }
  };
  println!(
    "next_event select frame: leaf {select_leaf} samples ({:.1}%), \
     on-stack {select_stack} samples ({:.1}%)",
    percent(select_leaf),
    percent(select_stack)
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
  for (name, count) in leaf_counts.into_iter().take(15) {
    println!("  {count:>6}  {name}");
  }
}

fn main() {
  let framework_addr = free_port();
  let mut framework = Server::start(ServerKind::Framework, framework_addr);

  let raw_addr = free_port();
  let mut raw = Server::start(ServerKind::Raw, raw_addr);

  let streaming_addr = free_port();
  let mut streaming = Server::start(ServerKind::Streaming, streaming_addr);

  let raw_streaming_addr = free_port();
  let mut raw_streaming =
    Server::start(ServerKind::RawStreaming, raw_streaming_addr);

  let multipart_addr = free_port();
  let mut multipart = Server::start(ServerKind::MultiPart, multipart_addr);

  let raw_multipart_addr = free_port();
  let mut raw_multipart =
    Server::start(ServerKind::RawMultiPart, raw_multipart_addr);

  let raw_multipart_contiguous_addr = free_port();
  let mut raw_multipart_contiguous = Server::start(
    ServerKind::RawMultiPartContiguous,
    raw_multipart_contiguous_addr,
  );

  println!(
    "== sequential ping-pong (single connection, median of {LATENCY_ROUNDS} rounds) =="
  );
  for payload_size in PAYLOADS {
    bench_ping_pong_pair(framework.addr, raw.addr, payload_size);
  }

  println!("== concurrent load ==");
  for connections in CONNECTION_COUNTS {
    for payload_size in PAYLOADS {
      for pipelined in [false, true] {
        let framework_rate = bench_load(
          "framework",
          framework.addr,
          payload_size,
          connections,
          pipelined,
        );
        let raw_rate = bench_load(
          "raw tokio",
          raw.addr,
          payload_size,
          connections,
          pipelined,
        );
        println!(
          "framework/raw throughput ratio: {:.2}x",
          framework_rate / raw_rate
        );
      }
    }
  }

  println!("== streaming response (64 KiB in 16 KiB chunks) ==");
  let framework_stream = bench_streaming("framework", streaming.addr);
  let raw_stream = bench_streaming("raw tokio", raw_streaming.addr);
  println!(
    "framework/raw streaming ratio: {:.2}x",
    framework_stream / raw_stream
  );

  println!("== multi-payload response (header + body + trailer) ==");
  let framework_multipart = bench_multipart("framework", multipart.addr);
  let raw_multipart_rate = bench_multipart("raw tokio", raw_multipart.addr);
  println!(
    "framework/raw(3 writes) multipart ratio: {:.2}x",
    framework_multipart / raw_multipart_rate
  );
  let raw_contiguous_rate =
    bench_multipart("raw contig", raw_multipart_contiguous.addr);
  println!(
    "framework/raw(contiguous) multipart ratio: {:.2}x",
    framework_multipart / raw_contiguous_rate
  );

  println!("== flamegraph ==");
  profile_framework(framework.addr);

  raw_multipart_contiguous.stop();
  raw_multipart.stop();
  multipart.stop();
  raw_streaming.stop();
  raw.stop();
  streaming.stop();
  framework.stop();
}
