use std::{
  net::{SocketAddr, TcpListener},
  path::PathBuf,
  sync::{
    atomic::{AtomicU64, Ordering},
    mpsc,
  },
  thread,
};

use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::TcpStream,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn temp_dir() -> PathBuf {
  let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
  let path = std::env::temp_dir()
    .join(format!("courier-http-it-{}-{id}", std::process::id()));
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

#[test]
fn serves_large_file_through_stream_driver() {
  let root = temp_dir();
  let body: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
  std::fs::write(root.join("big.bin"), &body).unwrap();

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

  let runtime =
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  let received = runtime.block_on(async move {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
      .write_all(b"GET /big.bin HTTP/1.1\r\nHost: localhost\r\n\r\n")
      .await
      .unwrap();

    let mut header = Vec::new();
    let mut buf = [0_u8; 1024];
    let header_end = loop {
      let n = stream.read(&mut buf).await.unwrap();
      assert!(n > 0, "connection closed before response header");
      header.extend_from_slice(&buf[..n]);
      if let Some(pos) =
        header.windows(4).position(|window| window == b"\r\n\r\n")
      {
        break pos + 4;
      }
    };

    let header_text = String::from_utf8_lossy(&header[..header_end]);
    let content_length = header_text
      .split("\r\n")
      .find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name
          .eq_ignore_ascii_case("content-length")
          .then(|| value.trim().parse::<usize>().unwrap())
      })
      .expect("content-length header");

    let mut received = header[header_end..].to_vec();
    let mut remaining = content_length.saturating_sub(received.len());
    while remaining > 0 {
      let take = remaining.min(buf.len());
      let n = stream.read(&mut buf[..take]).await.unwrap();
      assert_ne!(n, 0, "connection closed before response body");
      received.extend_from_slice(&buf[..n]);
      remaining -= n;
    }

    received
  });

  assert_eq!(received, body);

  let _ = stop_tx.send(());
  handle.join().unwrap();
  let _ = std::fs::remove_dir_all(root);
}
