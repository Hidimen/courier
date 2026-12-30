//! Benchmarks HTTP file responses sent by the stream driver.
//!
//! Run with `cargo bench -p http@0.1.0 --bench file_response`.
//!
//! The benchmark compares the built-in HTTP protocol, which submits a
//! `FileSlice` to the stream driver and uses `sendfile(2)` on Linux, against a
//! raw Tokio server that copies the same file into userspace before writing it
//! to the socket. Set `NGINX_BIN=/path/to/nginx` to also compare against nginx.

use std::{
  io::{self, ErrorKind},
  net::{SocketAddr, TcpListener, TcpStream as StdTcpStream},
  path::{Path, PathBuf},
  process::{Child, Command, Stdio},
  sync::{
    atomic::{AtomicU64, Ordering},
    mpsc,
  },
  thread,
  time::{Duration, Instant},
};

use courier_http_builtin::{HttpProvider, config::Config as HttpConfig};
use depot::{Config as DepotConfig, Depot};
use tokio::{
  fs::File,
  io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
  net::{TcpListener as TokioTcpListener, TcpStream},
};

const FILE_SIZES: [usize; 3] = [64 * 1024, 1024 * 1024, 4 * 1024 * 1024];
const CONNECTION_COUNTS: [usize; 2] = [1, 16];
const TARGET_BYTES_PER_SCENARIO: usize = 8 * 1024 * 1024;
const WARMUP_BYTES: usize = 32 * 1024 * 1024;
const ROUNDS: usize = 7;
const SERVER_WORKER_THREADS: usize = 2;
const CLIENT_WORKER_THREADS: usize = 4;
const PROFILE_DURATION: Duration = Duration::from_secs(4);
const PROFILE_CONNECTIONS: usize = 64;
const REQUEST: &[u8] = b"GET /file.bin HTTP/1.1\r\nHost: localhost\r\n\r\n";

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
  fn new() -> Self {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir()
      .join(format!("courier-http-bench-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temp dir");
    Self(path)
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

fn free_port() -> SocketAddr {
  let listener = TcpListener::bind("127.0.0.1:0").expect("reserve port");
  let addr = listener.local_addr().expect("local addr");
  drop(listener);
  addr
}

struct Server {
  addr: SocketAddr,
  stop: Option<tokio::sync::oneshot::Sender<()>>,
  handle: Option<thread::JoinHandle<()>>,
}

impl Server {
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

fn start_framework_server(root: PathBuf) -> Server {
  let addr = free_port();
  let (ready_tx, ready_rx) = mpsc::channel();
  let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
  let handle = thread::Builder::new()
    .name("bench-http-framework".into())
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(SERVER_WORKER_THREADS)
        .thread_name("bench-httpsrv")
        .enable_all()
        .build()
        .expect("framework runtime");

      runtime.block_on(async move {
        let mut config = DepotConfig::default();
        config.metrics.enabled = false;
        let mut depot = Depot::new(root.clone(), &config).expect("depot");
        let http_config = HttpConfig { work_dir: root, ..Default::default() };
        depot
          .run_stream(addr, HttpProvider::new(http_config))
          .expect("bind framework server");
        ready_tx.send(()).expect("signal framework ready");

        let _ = stop_rx.await;
        depot.cancellation_token().cancel();
        depot.wait().await;
      });
    })
    .expect("framework thread");

  ready_rx.recv().expect("wait for framework server");
  Server { addr, stop: Some(stop_tx), handle: Some(handle) }
}

fn start_raw_server(file_path: PathBuf) -> Server {
  let addr = free_port();
  let (ready_tx, ready_rx) = mpsc::channel();
  let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
  let handle = thread::Builder::new()
    .name("bench-http-raw".into())
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(SERVER_WORKER_THREADS)
        .thread_name("bench-http-raw")
        .enable_all()
        .build()
        .expect("raw runtime");

      runtime.block_on(async move {
        let listener =
          TokioTcpListener::bind(addr).await.expect("bind raw server");
        ready_tx.send(()).expect("signal raw ready");

        loop {
          tokio::select! {
            _ = &mut stop_rx => break,
            accepted = listener.accept() => {
              let Ok((stream, _)) = accepted else { break };
              let _ = stream.set_nodelay(true);
              let file_path = file_path.clone();
              tokio::spawn(async move {
                serve_raw_connection(stream, file_path).await;
              });
            },
          }
        }
      });
    })
    .expect("raw thread");

  ready_rx.recv().expect("wait for raw server");
  Server { addr, stop: Some(stop_tx), handle: Some(handle) }
}

struct NginxServer {
  addr: SocketAddr,
  child: Option<Child>,
  config: PathBuf,
}

impl NginxServer {
  fn start(binary: &Path, root: &Path) -> Self {
    let addr = free_port();
    let port = addr.port();
    let prefix = root.join("nginx-prefix");
    std::fs::create_dir_all(&prefix).expect("create nginx prefix");
    let config = prefix.join("nginx.conf");
    let conf = format!(
      "daemon off;\n\
       master_process off;\n\
       worker_processes 1;\n\
       error_log {prefix}/error.log warn;\n\
       pid {prefix}/nginx.pid;\n\
       events {{ worker_connections 1024; }}\n\
       http {{\n\
         access_log off;\n\
         sendfile on;\n\
         tcp_nopush on;\n\
         tcp_nodelay on;\n\
         keepalive_timeout 65;\n\
         client_body_temp_path {prefix}/client_temp;\n\
         proxy_temp_path {prefix}/proxy_temp;\n\
         fastcgi_temp_path {prefix}/fastcgi_temp;\n\
         uwsgi_temp_path {prefix}/uwsgi_temp;\n\
         scgi_temp_path {prefix}/scgi_temp;\n\
         server {{\n\
           listen 127.0.0.1:{port};\n\
           root {root};\n\
           location / {{ try_files $uri =404; }}\n\
         }}\n\
       }}\n",
      prefix = prefix.display(),
      root = root.display(),
    );
    std::fs::write(&config, conf).expect("write nginx config");

    let child = Command::new(binary)
      .arg("-c")
      .arg(&config)
      .arg("-p")
      .arg(&prefix)
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
      .expect("spawn nginx");

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
      if StdTcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_ok()
      {
        break;
      }
      thread::sleep(Duration::from_millis(10));
    }

    Self { addr, child: Some(child), config }
  }
}

impl Drop for NginxServer {
  fn drop(&mut self) {
    if let Some(mut child) = self.child.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
    let _ = std::fs::remove_file(&self.config);
  }
}

async fn serve_raw_connection(mut stream: TcpStream, file_path: PathBuf) {
  let mut file = match File::open(&file_path).await {
    Ok(file) => file,
    Err(_) => return,
  };
  let len = match file.metadata().await {
    Ok(metadata) => metadata.len(),
    Err(_) => return,
  };
  let head = format!(
    "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\
     Content-Type: application/octet-stream\r\n\r\n"
  );
  let mut header = Vec::with_capacity(1024);
  let mut buf = [0_u8; 1024];

  loop {
    header.clear();
    loop {
      let n = match stream.read(&mut buf).await {
        Ok(0) | Err(_) => return,
        Ok(n) => n,
      };
      header.extend_from_slice(&buf[..n]);
      if header.windows(4).any(|window| window == b"\r\n\r\n") {
        break;
      }
      if header.len() > 16 * 1024 {
        return;
      }
    }

    if file.seek(std::io::SeekFrom::Start(0)).await.is_err() {
      return;
    }
    if stream.write_all(head.as_bytes()).await.is_err() {
      return;
    }
    if tokio::io::copy(&mut file, &mut stream).await.is_err() {
      return;
    }
  }
}

struct Client {
  stream: TcpStream,
  buf: Vec<u8>,
}

impl Client {
  async fn connect(addr: SocketAddr) -> io::Result<Self> {
    let stream = TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;
    Ok(Self { stream, buf: Vec::with_capacity(1024) })
  }

  async fn request(&mut self) -> io::Result<()> {
    self.stream.write_all(REQUEST).await?;
    self.buf.clear();

    let header_end = loop {
      if let Some(pos) =
        self.buf.windows(4).position(|window| window == b"\r\n\r\n")
      {
        break pos + 4;
      }

      let mut tmp = [0_u8; 1024];
      let n = self.stream.read(&mut tmp).await?;
      if n == 0 {
        return Err(io::Error::new(
          ErrorKind::UnexpectedEof,
          "connection closed before response header",
        ));
      }
      self.buf.extend_from_slice(&tmp[..n]);
    };

    let content_length = parse_content_length(&self.buf[..header_end])?;
    let already = self.buf.len() - header_end;
    let mut remaining = content_length.saturating_sub(already);
    let mut discard = [0_u8; 16 * 1024];

    while remaining > 0 {
      let take = remaining.min(discard.len());
      let n = self.stream.read(&mut discard[..take]).await?;
      if n == 0 {
        return Err(io::Error::new(
          ErrorKind::UnexpectedEof,
          "connection closed before response body",
        ));
      }
      remaining -= n;
    }

    Ok(())
  }
}

fn parse_content_length(header: &[u8]) -> io::Result<usize> {
  let header = std::str::from_utf8(header).map_err(|error| {
    io::Error::new(ErrorKind::InvalidData, error.to_string())
  })?;

  for line in header.split("\r\n") {
    let Some((name, value)) = line.split_once(':') else {
      continue;
    };
    if name.eq_ignore_ascii_case("content-length") {
      return value.trim().parse::<usize>().map_err(|error| {
        io::Error::new(ErrorKind::InvalidData, error.to_string())
      });
    }
  }

  Err(io::Error::new(ErrorKind::InvalidData, "missing content-length header"))
}

async fn run_load(
  addr: SocketAddr, connections: usize, requests_per_connection: usize,
) -> io::Result<Duration> {
  let start = Instant::now();
  let mut tasks = Vec::with_capacity(connections);

  for _ in 0..connections {
    tasks.push(tokio::spawn(async move {
      let mut client = Client::connect(addr).await?;
      for _ in 0..requests_per_connection {
        client.request().await?;
      }

      Ok::<(), io::Error>(())
    }));
  }

  for task in tasks {
    task.await.map_err(|error| {
      io::Error::other(format!("load task failed: {error}"))
    })??;
  }

  Ok(start.elapsed())
}

fn median(values: &mut [f64]) -> f64 {
  values.sort_by(|a, b| a.total_cmp(b));
  values[values.len() / 2]
}

fn warmup(
  runtime: &tokio::runtime::Runtime, addr: SocketAddr, connections: usize,
  requests_per_connection: usize,
) {
  runtime
    .block_on(run_load(addr, connections, requests_per_connection))
    .expect("warmup load");
}

fn measure_once(
  runtime: &tokio::runtime::Runtime, addr: SocketAddr, file_size: usize,
  connections: usize, requests_per_connection: usize,
) -> f64 {
  let total_requests = connections * requests_per_connection;
  let total_bytes = (total_requests * file_size) as f64;
  let elapsed = runtime
    .block_on(run_load(addr, connections, requests_per_connection))
    .expect("bench load");
  total_bytes / elapsed.as_secs_f64() / 1_048_576.0
}

async fn profile_load(
  addr: SocketAddr, connections: usize, deadline: Instant,
) -> u64 {
  let mut tasks = Vec::with_capacity(connections);
  for _ in 0..connections {
    tasks.push(tokio::spawn(async move {
      let mut client = Client::connect(addr).await.expect("connect");
      let mut count = 0u64;
      while Instant::now() < deadline {
        client.request().await.expect("profile request");
        count += 1;
      }
      count
    }));
  }

  let mut total = 0u64;
  for task in tasks {
    total += task.await.expect("profile task");
  }
  total
}

fn profile_framework(runtime: &tokio::runtime::Runtime, addr: SocketAddr) {
  let guard = pprof::ProfilerGuardBuilder::default()
    .frequency(1000)
    .blocklist(&["libgcc", "pthread", "vdso"])
    .build()
    .expect("start profiler");

  let deadline = Instant::now() + PROFILE_DURATION;
  let requests =
    runtime.block_on(profile_load(addr, PROFILE_CONNECTIONS, deadline));
  let report = guard.report().build().expect("build profile report");
  drop(guard);

  let mut server_data = std::collections::HashMap::new();
  for (frames, count) in report.data {
    if frames.thread_name.starts_with("bench-httpsrv") {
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
  let svg_path = output_dir.join("http_file_response_server.svg");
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
  let temp = TempDir::new();
  let nginx_bin = std::env::var_os("NGINX_BIN").map(PathBuf::from);
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(CLIENT_WORKER_THREADS)
    .thread_name("bench-http-client")
    .enable_all()
    .build()
    .expect("client runtime");

  for file_size in FILE_SIZES {
    let file_path = temp.0.join("file.bin");
    let data: Vec<u8> = (0..file_size).map(|i| (i % 251) as u8).collect();
    std::fs::write(&file_path, &data).expect("write benchmark file");

    let framework = start_framework_server(temp.0.clone());
    let raw = start_raw_server(file_path);
    let nginx =
      nginx_bin.as_ref().map(|binary| NginxServer::start(binary, &temp.0));

    for connections in CONNECTION_COUNTS {
      let requests_per_connection =
        (TARGET_BYTES_PER_SCENARIO / (file_size * connections)).max(2);
      let total_requests = connections * requests_per_connection;
      let warmup_requests =
        (WARMUP_BYTES / (file_size * connections)).clamp(2, 128);
      println!(
        "file={}KiB conns={connections} req/conn={requests_per_connection} \
         total={total_requests} warmup/conn={warmup_requests}",
        file_size / 1024
      );

      let mut targets: Vec<(&str, SocketAddr)> =
        vec![("framework", framework.addr), ("raw tokio copy", raw.addr)];
      if let Some(nginx) = &nginx {
        targets.push(("nginx", nginx.addr));
      }

      for (_, addr) in &targets {
        warmup(&runtime, *addr, connections, warmup_requests);
      }

      let mut samples: Vec<Vec<f64>> =
        vec![Vec::with_capacity(ROUNDS); targets.len()];
      for round in 0..ROUNDS {
        for offset in 0..targets.len() {
          let index = (round + offset) % targets.len();
          let addr = targets[index].1;
          let throughput = measure_once(
            &runtime,
            addr,
            file_size,
            connections,
            requests_per_connection,
          );
          samples[index].push(throughput);
        }
      }

      let mut stats = Vec::with_capacity(targets.len());
      for values in &mut samples {
        let median = median(values);
        let min = values.first().copied().unwrap_or(median);
        let max = values.last().copied().unwrap_or(median);
        stats.push((median, min, max));
      }

      for (index, (label, _)) in targets.iter().enumerate() {
        let (throughput, min, max) = stats[index];
        let requests_per_second = throughput * 1_048_576.0 / file_size as f64;
        println!(
          "  {label:<16} {throughput:>9.1} MB/s \
           ({requests_per_second:>9.0} req/s) \
           range {min:.1}..{max:.1} MB/s"
        );
      }

      let framework_throughput = stats[0].0;
      let raw_throughput = stats[1].0;
      println!(
        "  framework/raw: {:.2}x",
        framework_throughput / raw_throughput
      );
      if let Some(index) =
        targets.iter().position(|(label, _)| *label == "nginx")
      {
        println!(
          "  framework/nginx: {:.2}x",
          framework_throughput / stats[index].0
        );
      }
    }

    if file_size == 64 * 1024 {
      profile_framework(&runtime, framework.addr);
    }

    drop(framework);
    drop(raw);
    drop(nginx);
  }
}
