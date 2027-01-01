use std::{
  net::{SocketAddr, TcpListener},
  path::PathBuf,
  sync::{
    atomic::{AtomicU64, Ordering},
    mpsc,
  },
  thread,
  time::{Duration, Instant},
};

use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::TcpStream,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn temp_dir() -> PathBuf {
  let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
  let path = std::env::temp_dir()
    .join(format!("courier-http-conn-{}-{id}", std::process::id()));
  let _ = std::fs::remove_dir_all(&path);
  std::fs::create_dir_all(&path).unwrap();
  path
}

fn free_port() -> SocketAddr {
  let listener = TcpListener::bind("127.0.0.1:0").unwrap();
  let addr = listener.local_addr().unwrap();
  drop(listener);
  addr
}

fn start_server(
  root: PathBuf, keep_alive_timeout: u64,
) -> (SocketAddr, thread::JoinHandle<()>, tokio::sync::oneshot::Sender<()>) {
  let addr = free_port();
  let (ready_tx, ready_rx) = mpsc::channel();
  let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
  let server_root = root.clone();
  let handle = thread::spawn(move || {
    let runtime = tokio::runtime::Builder::new_multi_thread()
      .worker_threads(2)
      .enable_all()
      .build()
      .unwrap();
    runtime.block_on(async move {
      let mut config = depot::Config::default();
      config.metrics.enabled = false;
      let mut depot = depot::Depot::new(server_root.clone(), &config).unwrap();
      let http_config = courier_http_builtin::config::Config {
        work_dir: server_root,
        keep_alive_timeout,
        ..Default::default()
      };
      depot
        .run_stream(addr, courier_http_builtin::HttpProvider::new(http_config))
        .unwrap();
      ready_tx.send(()).unwrap();
      let _ = stop_rx.await;
      depot.cancellation_token().cancel();
      depot.wait().await;
    });
  });
  ready_rx.recv().unwrap();
  (addr, handle, stop_tx)
}

async fn read_response(stream: &mut TcpStream) -> (String, Vec<u8>) {
  let mut header = Vec::new();
  let mut byte = [0_u8; 1];
  while !header.ends_with(b"\r\n\r\n") {
    let n = stream.read(&mut byte).await.unwrap();
    assert!(n > 0, "eof before header: {:?}", String::from_utf8_lossy(&header));
    header.push(byte[0]);
  }
  let header = String::from_utf8(header).unwrap();
  let content_length = header
    .split("\r\n")
    .find_map(|line| {
      let (name, value) = line.split_once(':')?;
      name
        .eq_ignore_ascii_case("content-length")
        .then(|| value.trim().parse::<usize>().unwrap())
    })
    .unwrap_or(0);
  let mut body = vec![0_u8; content_length];
  if !body.is_empty() {
    stream.read_exact(&mut body).await.unwrap();
  }
  (header, body)
}

#[test]
fn connection_semantics_over_tcp() {
  let root = temp_dir();
  std::fs::write(root.join("hello.txt"), b"hello").unwrap();
  let (addr, handle, stop) = start_server(root.clone(), 5000);

  let runtime =
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async move {
    // HTTP/1.1 keep-alive: two requests on one connection.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n")
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: keep-alive"));
    assert_eq!(body, b"hello");
    stream
      .write_all(b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: close"));
    assert_eq!(body, b"hello");
    let mut tmp = [0_u8; 16];
    let n = stream.read(&mut tmp).await.unwrap();
    assert_eq!(n, 0, "expected eof after Connection: close");

    // HTTP/1.0 default close.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(b"GET /hello.txt HTTP/1.0\r\n\r\n")
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.0 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: close"));
    assert_eq!(body, b"hello");
    let mut tmp = [0_u8; 16];
    let n = stream.read(&mut tmp).await.unwrap();
    assert_eq!(n, 0, "expected eof for HTTP/1.0 default");

    // HTTP/1.0 keep-alive.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(b"GET /hello.txt HTTP/1.0\r\nConnection: keep-alive\r\n\r\n")
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.0 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: keep-alive"));
    assert_eq!(body, b"hello");
    stream
      .write_all(b"GET /hello.txt HTTP/1.0\r\nConnection: keep-alive\r\n\r\n")
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.0 200 OK\r\n"), "{head}");
    assert_eq!(body, b"hello");

    // A client that half-closes its write side must still receive the file.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n")
      .await
      .unwrap();
    stream.shutdown().await.unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert_eq!(body, b"hello");

    // Pipelined requests where the second one requests closing.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(
        b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n\
          GET /hello.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
      )
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: keep-alive"));
    assert_eq!(body, b"hello");
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: close"));
    assert_eq!(body, b"hello");
    let mut tmp = [0_u8; 16];
    assert_eq!(stream.read(&mut tmp).await.unwrap(), 0);

    // A parse error responds and then closes the connection.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(b"BAD REQUEST\r\n\r\n").await.unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 400 "), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: close"));
    let mut tmp = [0_u8; 16];
    assert_eq!(stream.read(&mut tmp).await.unwrap(), 0);

    // A missing file does not break a keep-alive connection.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(
        b"GET /missing.txt HTTP/1.1\r\nHost: localhost\r\n\r\n\
          GET /hello.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
      )
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
    assert_eq!(body, b"");
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert_eq!(body, b"hello");
  });

  let _ = stop.send(());
  handle.join().unwrap();
  let _ = std::fs::remove_dir_all(root);
}

#[test]
fn idle_keep_alive_timeout_closes_connection() {
  let root = temp_dir();
  std::fs::write(root.join("hello.txt"), b"hello").unwrap();
  let (addr, handle, stop) = start_server(root.clone(), 100);

  let runtime =
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async move {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n")
      .await
      .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.to_ascii_lowercase().contains("connection: keep-alive"));
    assert_eq!(body, b"hello");

    let mut tmp = [0_u8; 16];
    let started = Instant::now();
    let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut tmp))
      .await
      .expect("connection did not time out")
      .unwrap();
    assert_eq!(n, 0, "expected eof after idle timeout");
    assert!(started.elapsed() >= Duration::from_millis(50));
  });

  let _ = stop.send(());
  handle.join().unwrap();
  let _ = std::fs::remove_dir_all(root);
}
