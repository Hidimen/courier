//! Benchmarks HTTP file responses sent by the stream driver.
//!
//! Run with `cargo bench -p http@0.1.0 --bench file_response`.
//!
//! The benchmark compares the built-in HTTP protocol, which submits a
//! `FileSlice` to the stream driver and uses `sendfile(2)` on Linux, against a
//! raw Tokio server that copies the same file into userspace before writing it
//! to the socket.

use std::{
  io::{self, ErrorKind},
  net::{SocketAddr, TcpListener},
  path::PathBuf,
  sync::{
    atomic::{AtomicU64, Ordering},
    mpsc,
  },
  thread,
  time::{Duration, Instant},
};

use depot::{Config as DepotConfig, Depot};
use http::{HttpProvider, config::Config as HttpConfig};
use tokio::{
  fs::File,
  io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
  net::{TcpListener as TokioTcpListener, TcpStream},
};

const FILE_SIZES: [usize; 3] = [64 * 1024, 1024 * 1024, 4 * 1024 * 1024];
const CONNECTION_COUNTS: [usize; 2] = [1, 16];
const TARGET_BYTES_PER_SCENARIO: usize = 16 * 1024 * 1024;
const WARMUP_REQUESTS_PER_CONNECTION: usize = 2;
const ROUNDS: usize = 3;
const SERVER_WORKER_THREADS: usize = 2;
const CLIENT_WORKER_THREADS: usize = 4;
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

fn measure(
  runtime: &tokio::runtime::Runtime, label: &str, addr: SocketAddr,
  file_size: usize, connections: usize, requests_per_connection: usize,
) -> f64 {
  let total_requests = connections * requests_per_connection;
  let total_bytes = (total_requests * file_size) as f64;

  runtime
    .block_on(run_load(addr, connections, WARMUP_REQUESTS_PER_CONNECTION))
    .expect("warmup load");

  let mut samples = Vec::with_capacity(ROUNDS);
  for _ in 0..ROUNDS {
    let elapsed = runtime
      .block_on(run_load(addr, connections, requests_per_connection))
      .expect("bench load");
    let seconds = elapsed.as_secs_f64();
    samples.push(total_bytes / seconds / 1_048_576.0);
  }

  let throughput = median(&mut samples);
  let requests_per_second = throughput * 1_048_576.0 / file_size as f64;
  println!(
    "  {label:<16} {throughput:>10.1} MB/s \
     ({requests_per_second:>9.0} req/s)",
  );
  throughput
}

fn main() {
  let temp = TempDir::new();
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

    for connections in CONNECTION_COUNTS {
      let requests_per_connection =
        (TARGET_BYTES_PER_SCENARIO / (file_size * connections)).max(4);
      let total_requests = connections * requests_per_connection;
      println!(
        "file={}KiB conns={connections} requests={total_requests}",
        file_size / 1024
      );

      let framework_throughput = measure(
        &runtime,
        "framework",
        framework.addr,
        file_size,
        connections,
        requests_per_connection,
      );
      let raw_throughput = measure(
        &runtime,
        "raw tokio copy",
        raw.addr,
        file_size,
        connections,
        requests_per_connection,
      );

      println!("  speedup: {:.2}x", framework_throughput / raw_throughput);
    }

    drop(framework);
    drop(raw);
  }
}
