use std::{
  collections::VecDeque,
  ops::Range,
  sync::Arc,
  task::{Poll, Waker},
};

use bytes::BytesMut;
use http_base::{StatusCode, Uri};
use httparse::{EMPTY_HEADER, Status};
use protocol::{
  Payload, Protocol,
  stream::{Context, Input, StreamProtocol},
};

use crate::{
  config::Config,
  error::HttpError,
  file::{echo_body, empty_response, serve_file},
  request::Request,
  uri::{RequestPath, get_path},
  work_dir::WorkDir,
};

/// Maximum number of headers accepted in one request.
const MAX_HEADERS: usize = 100;
/// Maximum size of an incomplete request head kept in memory.
const MAX_HEADER_SIZE: usize = 16 * 1024;
/// Maximum total size of one request, including its body.
const MAX_REQUEST_SIZE: usize = 1024 * 1024;

/// The HTTP/1.1 stream protocol.
pub struct HttpProtocol {
  config: Arc<Config>,
  work_dir: WorkDir,
  buf: BytesMut,
  pending: VecDeque<Payload>,
}

impl Default for HttpProtocol {
  fn default() -> Self {
    Self::with_config(Config::default())
  }
}

impl HttpProtocol {
  /// Creates a new HTTP protocol instance with default configuration.
  pub fn new() -> Self {
    Self::default()
  }

  /// Creates a new HTTP protocol instance using `config`.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use http::{HttpProtocol, config::Config};
  ///
  /// let protocol = HttpProtocol::with_config(Config::default());
  /// # let _ = protocol;
  /// ```
  pub fn with_config(config: Config) -> Self {
    Self::with_shared_config(Arc::new(config))
  }

  /// Creates a new HTTP protocol instance sharing `config` between connections.
  pub(crate) fn with_shared_config(config: Arc<Config>) -> Self {
    let work_dir = WorkDir::new(&config.work_dir);
    Self { config, work_dir, buf: BytesMut::new(), pending: VecDeque::new() }
  }

  /// Parses one complete request from the internal buffer when available.
  fn parse_request(&mut self) -> Result<Option<Request>, HttpError> {
    if self.buf.is_empty() {
      return Ok(None);
    }

    let (method, path, version, headers, header_len, total) = {
      let base = self.buf.as_ref();
      let mut header_buf = [EMPTY_HEADER; MAX_HEADERS];
      let mut parser = httparse::Request::new(&mut header_buf);

      let header_len = match parser.parse(base)? {
        Status::Partial => {
          if base.len() > MAX_HEADER_SIZE {
            return Err(HttpError::TooLarge);
          }
          return Ok(None);
        },
        Status::Complete(header_len) => header_len,
      };

      let mut content_length = None;
      for header in parser.headers.iter() {
        if header.name.eq_ignore_ascii_case("transfer-encoding") {
          // Chunked and other streaming transfer encodings are not supported.
          return Err(HttpError::UnsupportedTransferEncoding);
        }

        if header.name.eq_ignore_ascii_case("content-length") {
          if content_length.is_some() {
            return Err(HttpError::InvalidContentLength);
          }

          let value = std::str::from_utf8(header.value)
            .map_err(|_| HttpError::InvalidContentLength)?
            .trim();
          content_length =
            Some(value.parse().map_err(|_| HttpError::InvalidContentLength)?);
        }
      }

      let total = header_len
        .checked_add(content_length.unwrap_or(0))
        .ok_or(HttpError::TooLarge)?;
      if total > MAX_REQUEST_SIZE {
        return Err(HttpError::TooLarge);
      }
      if base.len() < total {
        return Ok(None);
      }

      let method = range_of(base, parser.method.unwrap_or_default().as_bytes());
      let path = range_of(base, parser.path.unwrap_or_default().as_bytes());
      let headers = parser
        .headers
        .iter()
        .map(|header| {
          (range_of(base, header.name.as_bytes()), range_of(base, header.value))
        })
        .collect::<Vec<_>>();
      let version = parser.version.unwrap_or(1);

      (method, path, version, headers, header_len, total)
    };

    let bytes = self.buf.split_to(total).freeze();
    Ok(Some(Request::new(
      bytes,
      method,
      path,
      version,
      headers,
      header_len..total,
    )))
  }

  /// Builds a response for one request.
  fn handle_request(&mut self, request: &Request) -> Payload {
    match request.method() {
      "GET" | "HEAD" => self.handle_file(request),
      "POST" => Payload::from(echo_body(request.body())),
      _ => Payload::from(empty_response(StatusCode::METHOD_NOT_ALLOWED)),
    }
  }

  /// Builds a response that serves a file for a GET or HEAD request.
  fn handle_file(&self, request: &Request) -> Payload {
    match request.path().parse::<Uri>() {
      Ok(uri) => match get_path(&uri) {
        RequestPath::Index => {
          let response = serve_file(
            &self.work_dir,
            &self.config.mime_types,
            "",
            request.method() == "HEAD",
          );
          Payload::from(response)
        },
        RequestPath::Concrete(path) => {
          let response = serve_file(
            &self.work_dir,
            &self.config.mime_types,
            path,
            request.method() == "HEAD",
          );
          Payload::from(response)
        },
        RequestPath::Asterisk => {
          Payload::from(empty_response(StatusCode::BAD_REQUEST))
        },
      },
      Err(_) => Payload::from(empty_response(StatusCode::BAD_REQUEST)),
    }
  }

  /// Writes as much pending response data as the current output budget allows.
  fn drain_output(&mut self, ctx: &mut Context<'_, ()>) -> bool {
    let mut wrote = false;

    loop {
      let budget = ctx.remaining_output();
      if budget == 0 {
        break;
      }

      let Some(front_len) = self.pending.front().map(Payload::len) else {
        break;
      };

      let chunk = if front_len <= budget {
        self.pending.pop_front().expect("checked front above")
      } else {
        self.pending.front_mut().expect("checked front above").split_to(budget)
      };

      match ctx.write_bytes(chunk) {
        Ok(()) => wrote = true,
        Err(chunk) => {
          self.pending.push_front(chunk);
          break;
        },
      }
    }

    wrote
  }

  /// Parses every complete request currently buffered and queues responses.
  fn process_buffer(
    &mut self, ctx: &mut Context<'_, ()>,
  ) -> Result<(), HttpError> {
    while let Some(request) = self.parse_request()? {
      let response = self.handle_request(&request);
      self.pending.push_back(response);
    }

    if self.drain_output(ctx) && self.pending.is_empty() {
      ctx.flush();
    }

    Ok(())
  }
}

/// Computes the byte range of `part` relative to `base`.
fn range_of(base: &[u8], part: &[u8]) -> Range<usize> {
  // SAFETY: `httparse` returns slices that point into `base`.
  let start = unsafe { part.as_ptr().offset_from(base.as_ptr()) } as usize;
  start..start + part.len()
}

impl Protocol for HttpProtocol {
  const NAME: &'static str = "courier:http";
  type Command = ();
  type Error = HttpError;
}

impl StreamProtocol for HttpProtocol {
  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Opened => Ok(()),
      Input::Command(()) => Ok(()),
      Input::Timer(_) => Ok(()),
      Input::Closed(_) => {
        self.buf.clear();
        Ok(())
      },
      Input::Data(payload) => {
        self.buf.extend_from_slice(&payload);
        self.process_buffer(ctx)
      },
    }
  }

  fn poll(
    &mut self, ctx: &mut Context<'_, Self::Command>, waker: &Waker,
  ) -> Poll<Result<(), Self::Error>> {
    let wrote = self.drain_output(ctx);
    if self.pending.is_empty() {
      if wrote {
        ctx.flush();
      }
      Poll::Ready(Ok(()))
    } else {
      waker.wake_by_ref();
      Poll::Pending
    }
  }
}

#[cfg(test)]
mod tests {
  use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    task::Poll,
  };

  use protocol::{CommandCell, NoopSpawner, Payload, stream::Output};

  use super::*;

  fn peer_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
  }

  fn take_output(output: &mut Output) -> Vec<u8> {
    let (parts, _) = output.take_bytes();
    parts.iter().flat_map(|part| part.iter().copied()).collect()
  }

  fn feed(
    proto: &mut HttpProtocol, input: Input<()>, budget: usize,
  ) -> Vec<u8> {
    let commands = CommandCell::<()>::new();
    let mut output = Output::new(budget);
    {
      let mut ctx =
        Context::new(peer_addr(), &mut output, &commands, &NoopSpawner);
      proto.step(&mut ctx, input).unwrap();
    }
    take_output(&mut output)
  }

  fn poll_once(
    proto: &mut HttpProtocol, budget: usize,
  ) -> (Vec<u8>, Poll<Result<(), HttpError>>) {
    let commands = CommandCell::<()>::new();
    let mut output = Output::new(budget);
    let polled = {
      let mut ctx =
        Context::new(peer_addr(), &mut output, &commands, &NoopSpawner);
      proto.poll(&mut ctx, Waker::noop())
    };
    (take_output(&mut output), polled)
  }

  #[test]
  fn waits_for_partial_headers_and_body() {
    let mut proto = HttpProtocol::new();

    let first = feed(
      &mut proto,
      Input::Data(Payload::from_static(
        b"POST /echo HTTP/1.1\r\nContent-Length: 5\r\n\r",
      )),
      1024,
    );
    assert!(first.is_empty());

    let second =
      feed(&mut proto, Input::Data(Payload::from_static(b"\nhello")), 1024);
    assert!(second.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(second.ends_with(b"hello"));
  }

  #[test]
  fn handles_multiple_requests_in_one_data_payload() {
    let mut proto = HttpProtocol::new();
    let out = feed(
      &mut proto,
      Input::Data(Payload::from_static(
        b"POST /a HTTP/1.1\r\nContent-Length: 1\r\n\r\na\
          POST /b HTTP/1.1\r\nContent-Length: 1\r\n\r\nb",
      )),
      4096,
    );
    let text = String::from_utf8(out).unwrap();

    assert_eq!(text.matches("HTTP/1.1 200 OK\r\n").count(), 2);
    assert!(text.contains("\r\n\r\naHTTP/1.1 200 OK\r\n"));
    assert!(text.ends_with("\r\n\r\nb"));
  }

  #[test]
  fn drains_response_larger_than_output_budget_through_poll() {
    let mut proto = HttpProtocol::new();
    let body = vec![b'x'; 4096];
    let mut request =
      format!("POST /echo HTTP/1.1\r\nContent-Length: {}\r\n\r\n", body.len())
        .into_bytes();
    request.extend_from_slice(&body);

    let mut received = feed(&mut proto, Input::Data(request.into()), 128);
    assert_eq!(received.len(), 128);

    for _ in 0..100 {
      let (chunk, polled) = poll_once(&mut proto, 128);
      received.extend_from_slice(&chunk);
      match polled {
        Poll::Pending => continue,
        Poll::Ready(Ok(())) => break,
        Poll::Ready(Err(error)) => panic!("poll failed: {error}"),
      }
    }

    let header =
      format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
    let mut expected = header.into_bytes();
    expected.extend_from_slice(&body);
    assert_eq!(received, expected);
  }
}
