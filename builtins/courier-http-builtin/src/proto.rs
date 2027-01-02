use std::{
  collections::VecDeque, ops::Range, sync::Arc, task::Waker, time::Duration,
};

use bytes::BytesMut;
use http::{StatusCode, Uri};
use httparse::{EMPTY_HEADER, Status};
use protocol::{
  Pace, Payload, Protocol,
  stream::{
    Context, Input, StreamProtocol,
    close::{CloseMode, CloseReason},
  },
};

use crate::{
  config::Config,
  consts,
  error::HttpError,
  file::serve_file,
  request::Request,
  response::{
    PreparedBody, Response, ResponseContext, connection_context, empty_response,
  },
  uri::{RequestPath, get_path},
  work_dir::WorkDir,
};

/// Hard upper bound for the header scratch buffer allocated per parse.
///
/// The effective limit comes from [`Config::max_header_count`] and is clamped
/// to this value so that an oversized configuration cannot overflow the stack.
const MAX_HEADER_COUNT_CAP: usize = 128;

/// Maximum number of file responses that may be prepared concurrently.
///
/// Reading is paused while this many responses are awaited so that a large
/// pipelined request batch cannot spawn an unbounded number of tasks.
const MAX_IN_FLIGHT: usize = 8;

/// A command sent back to [`HttpProtocol`] by an asynchronous task.
///
/// # Examples
///
/// ```no_run
/// use courier_http_builtin::{HttpCommand, response::PreparedBody};
/// use protocol::Payload;
///
/// let command = HttpCommand::FileResponse {
///   id: 0,
///   response: PreparedBody::Bytes(Payload::from_static(
///     b"HTTP/1.1 200 OK\r\n\r\n",
///   )),
/// };
/// assert!(matches!(command, HttpCommand::FileResponse { id: 0, .. }));
/// ```
#[derive(Debug)]
pub enum HttpCommand {
  /// The prepared response for the file request `id`.
  FileResponse {
    /// The protocol-assigned identifier of the request.
    id: u64,
    /// The encoded headers and optional file slice.
    response: PreparedBody,
  },
}

/// A reserved position in the response order.
#[derive(Debug)]
enum ResponseSlot {
  /// The response is ready to be written.
  Ready(PreparedBody),
  /// The response is still being prepared by the task `u64`.
  Pending(u64),
}

/// Immutable resources shared by every request handled by one protocol.
struct Shared {
  config: Arc<Config>,
  work_dir: WorkDir,
}

/// Response slots kept in request order.
///
/// Commands may complete out of order, while responses must be written in the
/// order requests arrived. The queue owns the identifier space and the
/// in-flight count so that the ordering invariant stays in one place.
#[derive(Debug)]
struct ResponseQueue {
  slots: VecDeque<ResponseSlot>,
  next_id: u64,
  in_flight: usize,
}

impl ResponseQueue {
  fn new() -> Self {
    Self { slots: VecDeque::new(), next_id: 0, in_flight: 0 }
  }

  fn is_empty(&self) -> bool {
    self.slots.is_empty()
  }

  fn in_flight(&self) -> usize {
    self.in_flight
  }

  fn front(&self) -> Option<&ResponseSlot> {
    self.slots.front()
  }

  fn push_ready(&mut self, body: PreparedBody) {
    self.slots.push_back(ResponseSlot::Ready(body));
  }

  fn reserve(&mut self) -> u64 {
    let id = self.next_id;
    self.next_id = self.next_id.wrapping_add(1);
    self.in_flight += 1;
    self.slots.push_back(ResponseSlot::Pending(id));
    id
  }

  fn complete(&mut self, id: u64, response: PreparedBody) {
    let slot = self.slots.iter_mut().find(
      |slot| matches!(slot, ResponseSlot::Pending(waiting) if *waiting == id),
    );
    if let Some(slot) = slot {
      *slot = ResponseSlot::Ready(response);
      self.in_flight -= 1;
    }
  }

  fn drain(&mut self, ctx: &mut Context<'_, HttpCommand>) -> bool {
    let mut wrote = false;

    while let Some(ResponseSlot::Ready(body)) = self.slots.front_mut() {
      match body {
        PreparedBody::Bytes(payload) => {
          if ctx.write_bytes(payload) == 0 {
            break;
          }

          wrote = true;
          if payload.is_empty() {
            self.slots.pop_front();
          }
        },
        PreparedBody::File { head, file } => {
          if !head.is_empty() {
            if ctx.write_bytes(head) == 0 {
              break;
            }

            wrote = true;
            if !head.is_empty() {
              break;
            }
          }

          let file = file.clone();
          ctx.write_file(file);
          wrote = true;
          self.slots.pop_front();
          break;
        },
      }
    }

    wrote
  }
}

/// The connection lifecycle phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
  /// The connection accepts and answers requests.
  Active,
  /// The peer finished its write side; buffered requests are still answered,
  /// but no new idle timer is armed.
  PeerClosed,
  /// The connection closes gracefully after all queued responses drain.
  Closing,
  /// A graceful close has been requested or the driver is closing the
  /// connection; the protocol stays passive.
  Closed,
}

impl Phase {
  fn can_parse(self) -> bool {
    matches!(self, Self::Active | Self::PeerClosed)
  }

  fn can_arm_idle_timer(self) -> bool {
    matches!(self, Self::Active)
  }

  fn closes_after_drain(self) -> bool {
    matches!(self, Self::Closing)
  }

  fn stops_reading(self) -> bool {
    matches!(self, Self::Closing | Self::Closed)
  }

  fn begin_close(self) -> Self {
    match self {
      Self::Closed => Self::Closed,
      _ => Self::Closing,
    }
  }

  fn mark_peer_closed(self) -> Self {
    match self {
      Self::Active => Self::PeerClosed,
      _ => self,
    }
  }
}

/// Tracks whether the idle keep-alive timer has been armed with the driver.
///
/// The driver's `ArmTimer` replaces an existing deadline, so the protocol must
/// remember whether it already asked for the timer; re-arming on every idle
/// step would let slow partial requests extend their own timeout.
#[derive(Debug, Default)]
struct IdleTimer {
  armed: bool,
}

impl IdleTimer {
  fn is_armed(&self) -> bool {
    self.armed
  }

  fn mark_armed(&mut self) {
    self.armed = true;
  }

  fn clear(&mut self) {
    self.armed = false;
  }

  fn disarm(&mut self) -> bool {
    std::mem::replace(&mut self.armed, false)
  }
}

/// The HTTP/1.1 stream protocol.
pub struct HttpProtocol {
  shared: Shared,
  buf: BytesMut,
  responses: ResponseQueue,
  phase: Phase,
  idle_timer: IdleTimer,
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
  /// use courier_http_builtin::{HttpProtocol, config::Config};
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
    Self {
      shared: Shared { config, work_dir },
      buf: BytesMut::new(),
      responses: ResponseQueue::new(),
      phase: Phase::Active,
      idle_timer: IdleTimer::default(),
    }
  }

  /// Parses one complete request from the internal buffer when available.
  fn parse_request(&mut self) -> Result<Option<Request>, HttpError> {
    if self.buf.is_empty() {
      return Ok(None);
    }

    let Some(head) = parse_head(&self.buf, &self.shared.config)? else {
      return Ok(None);
    };
    let bytes = self.buf.split_to(head.total).freeze();
    Ok(Some(Request::new(
      bytes,
      head.method,
      head.path,
      head.version,
      head.headers,
      head.header_len..head.total,
    )))
  }

  /// Queues an immediately available response.
  fn respond(&mut self, response: Payload) {
    self.responses.push_ready(PreparedBody::Bytes(response));
  }

  /// Queues an empty response with `status` and `context`.
  fn respond_status(&mut self, status: StatusCode, context: ResponseContext) {
    self.respond(Payload::from(empty_response(status, context)));
  }

  /// Starts preparing a file response in a detached task.
  fn start_file_response(
    &mut self, target: String, head_only: bool, context: ResponseContext,
    ctx: &mut Context<'_, HttpCommand>,
  ) {
    let id = self.responses.reserve();

    let work_dir = self.shared.work_dir.clone();
    let config = Arc::clone(&self.shared.config);
    ctx.spawn_command(async move {
      let response =
        serve_file(&work_dir, &config.mime_types, &target, head_only, context)
          .await;
      HttpCommand::FileResponse { id, response }
    });
  }

  /// Handles one request, enqueuing its response slot in request order.
  fn handle_request(
    &mut self, request: &Request, ctx: &mut Context<'_, HttpCommand>,
  ) {
    let context = connection_context(request);
    if !context.keep_alive {
      self.phase = self.phase.begin_close();
    }

    match request.method() {
      "GET" | "HEAD" => self.handle_file_request(request, context, ctx),
      _ => self.respond_status(StatusCode::METHOD_NOT_ALLOWED, context),
    }
  }

  /// Starts serving the file targeted by a `GET` or `HEAD` request.
  fn handle_file_request(
    &mut self, request: &Request, context: ResponseContext,
    ctx: &mut Context<'_, HttpCommand>,
  ) {
    let Ok(uri) = request.path().parse::<Uri>() else {
      self.respond_status(StatusCode::BAD_REQUEST, context);
      return;
    };

    let target = match get_path(&uri) {
      RequestPath::Index => String::new(),
      RequestPath::Concrete(path) => path.to_owned(),
      RequestPath::Asterisk => {
        self.respond_status(StatusCode::BAD_REQUEST, context);
        return;
      },
    };

    let head_only = request.method() == "HEAD";
    self.start_file_response(target, head_only, context, ctx);
  }

  /// Stores a completed file response in its reserved slot.
  fn handle_command(
    &mut self, ctx: &mut Context<'_, HttpCommand>, command: HttpCommand,
  ) {
    let HttpCommand::FileResponse { id, response } = command;
    self.responses.complete(id, response);
    self.process_buffer(ctx);
  }

  /// Parses every complete request currently buffered and queues responses.
  fn process_buffer(&mut self, ctx: &mut Context<'_, HttpCommand>) {
    self.parse_buffered_requests(ctx);
    self.sync_read_pause(ctx);
    self.drain_and_flush(ctx);
  }

  /// Parses buffered requests until input is incomplete or the limit is hit.
  fn parse_buffered_requests(&mut self, ctx: &mut Context<'_, HttpCommand>) {
    while self.phase.can_parse() && self.responses.in_flight() < MAX_IN_FLIGHT {
      match self.parse_request() {
        Ok(Some(request)) => {
          self.cancel_idle_timer(ctx);
          self.handle_request(&request, ctx);
        },
        Ok(None) => break,
        Err(error) => {
          self.cancel_idle_timer(ctx);
          self.respond_error(error);
          self.buf.clear();
          break;
        },
      }
    }
  }

  /// Queues the encoded error response for a malformed request.
  fn respond_error(&mut self, error: HttpError) {
    let response =
      Response::from(error.into_response(())).build_no_body_response();
    self.phase = self.phase.begin_close();
    self.respond(Payload::from(response));
  }

  /// Declares the desired read-pause level to the driver.
  ///
  /// The desired level is derived from current protocol state on every call,
  /// so the driver remains the only owner of the paused flag.
  fn sync_read_pause(&self, ctx: &mut Context<'_, HttpCommand>) {
    if self.phase.stops_reading() || self.responses.in_flight() >= MAX_IN_FLIGHT
    {
      ctx.pause_read();
    } else {
      ctx.resume_read();
    }
  }

  /// Drains pending responses and flushes when the queue becomes empty.
  fn drain_and_flush(&mut self, ctx: &mut Context<'_, HttpCommand>) {
    if self.responses.drain(ctx) && self.responses.is_empty() {
      ctx.flush();
    }
    self.close_if_finished(ctx);
  }

  /// Requests a graceful close once every queued response has been drained,
  /// otherwise arms the idle keep-alive timer when the connection is idle.
  fn close_if_finished(&mut self, ctx: &mut Context<'_, HttpCommand>) {
    if self.phase.closes_after_drain() {
      if self.responses.is_empty() {
        self.phase = Phase::Closed;
        ctx.close(CloseMode::Graceful);
      }
      return;
    }

    self.arm_idle_timer_if_idle(ctx);
  }

  /// Cancels the idle keep-alive timer when it is armed.
  fn cancel_idle_timer(&mut self, ctx: &mut Context<'_, HttpCommand>) {
    if self.idle_timer.disarm() {
      ctx.cancel_timer(consts::IDLE_CONNECTION_GUARD_ID.into());
    }
  }

  /// Arms the idle keep-alive timer when the connection has no work left.
  fn arm_idle_timer_if_idle(&mut self, ctx: &mut Context<'_, HttpCommand>) {
    if !self.phase.can_arm_idle_timer()
      || self.idle_timer.is_armed()
      || !self.responses.is_empty()
      || self.shared.config.keep_alive_timeout == 0
    {
      return;
    }

    ctx.arm_timer(
      consts::IDLE_CONNECTION_GUARD_ID.into(),
      ctx.now() + Duration::from_millis(self.shared.config.keep_alive_timeout),
    );
    self.idle_timer.mark_armed();
  }
}

impl Protocol for HttpProtocol {
  const NAME: &'static str = "courier:http";
  type Command = HttpCommand;
  type Error = HttpError;
}

impl StreamProtocol for HttpProtocol {
  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Opened => {
        self.arm_idle_timer_if_idle(ctx);
        Ok(())
      },
      Input::Timer(id) => {
        if id.0 == consts::IDLE_CONNECTION_GUARD_ID {
          self.idle_timer.clear();
          if self.phase == Phase::Active && self.responses.is_empty() {
            self.phase = self.phase.begin_close();
            self.close_if_finished(ctx);
          }
        }
        Ok(())
      },
      Input::Command(command) => {
        self.handle_command(ctx, command);
        Ok(())
      },
      Input::Closed(CloseReason::LocalClose) => {
        // The driver is already closing; do not parse new requests or
        // request another close while it finishes.
        self.phase = Phase::Closed;
        self.idle_timer.clear();
        Ok(())
      },
      Input::Closed(_) => {
        // Requests that were already buffered when the peer closed its write
        // side must still be answered. Only an incomplete trailing request
        // stays in the buffer.
        self.phase = self.phase.mark_peer_closed();
        self.idle_timer.clear();
        self.process_buffer(ctx);
        Ok(())
      },
      Input::Data(payload) => {
        self.buf.extend_from_slice(&payload);
        self.process_buffer(ctx);
        Ok(())
      },
    }
  }

  fn poll(
    &mut self, ctx: &mut Context<'_, Self::Command>, _waker: &Waker,
  ) -> Result<Pace, Self::Error> {
    let wrote = self.responses.drain(ctx);
    let Some(front) = self.responses.front() else {
      if wrote {
        ctx.flush();
      }
      self.close_if_finished(ctx);
      return Ok(Pace::Idle);
    };

    match front {
      // Output was cut short by the budget; the driver polls again promptly.
      ResponseSlot::Ready(_) => Ok(Pace::Continue),
      // Waiting for a command. The command cell wakes the driver when the
      // response arrives, so spinning here would only waste CPU.
      ResponseSlot::Pending(_) => Ok(Pace::Waiting),
    }
  }
}

/// A parsed request head and the total number of bytes it occupies.
struct ParsedHead {
  method: Range<usize>,
  path: Range<usize>,
  version: u8,
  headers: Vec<(Range<usize>, Range<usize>)>,
  header_len: usize,
  total: usize,
}

/// Parses the request head and determines its total length including body.
fn parse_head(
  base: &[u8], config: &Config,
) -> Result<Option<ParsedHead>, HttpError> {
  let max_header_count = config.max_header_count.clamp(1, MAX_HEADER_COUNT_CAP);
  let mut header_buf = [EMPTY_HEADER; MAX_HEADER_COUNT_CAP];
  let mut parser = httparse::Request::new(&mut header_buf[..max_header_count]);

  let header_len = match parser.parse(base) {
    Ok(Status::Complete(header_len)) => header_len,
    Ok(Status::Partial) => {
      if base.len() > config.max_header_size {
        return Err(HttpError::TooLarge);
      }
      return Ok(None);
    },
    Err(httparse::Error::TooManyHeaders) => return Err(HttpError::TooLarge),
    Err(error) => return Err(error.into()),
  };

  let body_len = parse_content_length(parser.headers)?;
  let total = header_len.checked_add(body_len).ok_or(HttpError::TooLarge)?;
  if total > config.max_request_size {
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
    .collect();

  Ok(Some(ParsedHead {
    method,
    path,
    version: parser.version.unwrap_or(1),
    headers,
    header_len,
    total,
  }))
}

/// Extracts the body length declared by the request headers.
fn parse_content_length(
  headers: &[httparse::Header<'_>],
) -> Result<usize, HttpError> {
  let mut content_length: Option<usize> = None;
  for header in headers {
    if header.name.eq_ignore_ascii_case("transfer-encoding") {
      // Chunked and other streaming transfer encodings are not supported.
      return Err(HttpError::UnsupportedTransferEncoding);
    }

    if !header.name.eq_ignore_ascii_case("content-length") {
      continue;
    }

    if content_length.is_some() {
      return Err(HttpError::InvalidContentLength);
    }

    let value = std::str::from_utf8(header.value)
      .map_err(|_| HttpError::InvalidContentLength)?
      .trim();
    content_length =
      Some(value.parse().map_err(|_| HttpError::InvalidContentLength)?);
  }
  Ok(content_length.unwrap_or(0))
}

/// Computes the byte range of `part` relative to `base`.
fn range_of(base: &[u8], part: &[u8]) -> Range<usize> {
  // SAFETY: `httparse` returns slices that point into `base`.
  let start = unsafe { part.as_ptr().offset_from(base.as_ptr()) } as usize;
  start..start + part.len()
}

#[cfg(test)]
mod tests {
  use std::{
    future::poll_fn,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Instant,
  };

  use bytes::Bytes;
  use http::{StatusCode, Version, header::CONTENT_LENGTH};
  use protocol::{
    CommandCell, Payload,
    effect::{Effect, Effects},
    stream::{
      close::{CloseMode, CloseReason},
      output::*,
    },
  };
  use tokio::task::JoinHandle;

  use super::*;

  fn peer_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
  }

  fn flatten_bytes(parts: Vec<OutputPart>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for part in parts {
      match part {
        OutputPart::Payload(payload) => bytes.extend_from_slice(&payload),
        OutputPart::File(_) => panic!("unexpected file part"),
      }
    }
    bytes
  }

  /// Drives a protocol while spawning the tasks it records as effects.
  struct Harness {
    proto: HttpProtocol,
    commands: CommandCell<HttpCommand>,
    tasks: Vec<JoinHandle<()>>,
    read_paused: bool,
    close_mode: Option<CloseMode>,
  }

  impl Harness {
    fn new(proto: HttpProtocol) -> Self {
      Self {
        proto,
        commands: CommandCell::new(),
        tasks: Vec::new(),
        read_paused: false,
        close_mode: None,
      }
    }

    fn feed_parts(
      &mut self, input: Input<HttpCommand>, budget: usize,
    ) -> Vec<OutputPart> {
      let mut output = Output::new(budget);
      let mut effects = Effects::new();
      {
        let mut ctx = Context::new(
          Instant::now(),
          peer_addr(),
          &mut output,
          &mut effects,
          &self.commands,
        );
        self.proto.step(&mut ctx, input).unwrap();
      }
      let parts = output.take_parts().0;
      self.apply(&mut effects);
      parts
    }

    fn feed(&mut self, input: Input<HttpCommand>, budget: usize) -> Vec<u8> {
      flatten_bytes(self.feed_parts(input, budget))
    }

    fn poll_parts(
      &mut self, budget: usize,
    ) -> (Vec<OutputPart>, Result<Pace, HttpError>) {
      let mut output = Output::new(budget);
      let mut effects = Effects::new();
      let polled = {
        let mut ctx = Context::new(
          Instant::now(),
          peer_addr(),
          &mut output,
          &mut effects,
          &self.commands,
        );
        self.proto.poll(&mut ctx, Waker::noop())
      };
      let parts = output.take_parts().0;
      self.apply(&mut effects);
      (parts, polled)
    }

    fn apply(&mut self, effects: &mut Effects<CloseMode>) {
      for effect in effects.drain() {
        match effect {
          Effect::Spawn(task) => {
            self.tasks.push(tokio::spawn(task.into_future()));
          },
          Effect::SetReadPaused(paused) => self.read_paused = paused,
          Effect::Close(mode) => self.close_mode = Some(mode),
          _ => {},
        }
      }
    }

    async fn next_command(&self) -> HttpCommand {
      poll_fn(|cx| self.commands.poll_recv(cx))
        .await
        .expect("the protocol still holds a command sender")
    }

    async fn finish_tasks(&mut self) {
      for task in self.tasks.drain(..) {
        task.await.unwrap();
      }
    }
  }

  /// Feeds one input without spawning the tasks it requested.
  fn feed_without_spawning(
    proto: &mut HttpProtocol, input: Input<HttpCommand>, budget: usize,
  ) -> Vec<u8> {
    let commands = CommandCell::<HttpCommand>::new();
    let mut output = Output::new(budget);
    let mut effects = Effects::new();
    {
      let mut ctx = Context::new(
        Instant::now(),
        peer_addr(),
        &mut output,
        &mut effects,
        &commands,
      );
      proto.step(&mut ctx, input).unwrap();
    }
    flatten_bytes(output.take_parts().0)
  }

  fn poll_once(
    proto: &mut HttpProtocol, budget: usize,
  ) -> (Vec<u8>, Result<Pace, HttpError>) {
    let commands = CommandCell::<HttpCommand>::new();
    let mut output = Output::new(budget);
    let mut effects = Effects::new();
    let polled = {
      let mut ctx = Context::new(
        Instant::now(),
        peer_addr(),
        &mut output,
        &mut effects,
        &commands,
      );
      proto.poll(&mut ctx, Waker::noop())
    };
    (flatten_bytes(output.take_parts().0), polled)
  }

  fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
      .join(format!("courier-http-proto-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }

  fn proto_for(root: &Path) -> HttpProtocol {
    HttpProtocol::with_config(Config {
      work_dir: root.to_path_buf(),
      ..Default::default()
    })
  }

  fn command_id(command: &HttpCommand) -> u64 {
    match command {
      HttpCommand::FileResponse { id, .. } => *id,
    }
  }

  #[test]
  fn response_queue_tracks_in_flight_while_completing_out_of_order() {
    let mut queue = ResponseQueue::new();
    let first = queue.reserve();
    let second = queue.reserve();
    assert_eq!((first, second), (0, 1));
    assert_eq!(queue.in_flight(), 2);

    queue
      .complete(second, PreparedBody::Bytes(Payload::from_static(b"second")));
    assert_eq!(queue.in_flight(), 1);
    assert!(matches!(queue.front(), Some(ResponseSlot::Pending(0))));

    queue.complete(first, PreparedBody::Bytes(Payload::from_static(b"first")));
    assert_eq!(queue.in_flight(), 0);
    assert!(matches!(queue.front(), Some(ResponseSlot::Ready(_))));

    queue.complete(99, PreparedBody::Bytes(Payload::from_static(b"stale")));
    assert_eq!(queue.in_flight(), 0);
  }

  #[test]
  fn waits_for_partial_headers_and_body() {
    let mut proto = HttpProtocol::new();

    let first = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"POST /echo HTTP/1.1\r\nContent-Length: 5\r\n\r",
      )),
      1024,
    );
    assert!(first.is_empty());

    let second = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(b"\nhello")),
      1024,
    );
    let text = String::from_utf8(second).unwrap();
    assert!(text.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
    assert_eq!(text.matches("HTTP/1.1 ").count(), 1);
  }

  #[test]
  fn handles_multiple_requests_in_one_data_payload() {
    let mut proto = HttpProtocol::new();
    let out = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"POST /a HTTP/1.1\r\nContent-Length: 1\r\n\r\na\
          POST /b HTTP/1.1\r\nContent-Length: 1\r\n\r\nb",
      )),
      4096,
    );
    let text = String::from_utf8(out).unwrap();

    assert_eq!(text.matches("HTTP/1.1 405 Method Not Allowed\r\n").count(), 2);
    assert_eq!(text.matches("HTTP/1.1 ").count(), 2);
  }

  #[test]
  fn drains_response_larger_than_output_budget_through_poll() {
    let body = vec![b'x'; 4096];
    let response = Response::builder()
      .status(StatusCode::OK)
      .version(Version::HTTP_11)
      .header(CONTENT_LENGTH, body.len().to_string())
      .body(Bytes::from(body))
      .unwrap();
    let expected = Response::from(response).build_response_bytes().to_vec();

    let mut proto = HttpProtocol::new();
    proto.respond(Payload::from(expected.clone()));

    let mut received = Vec::new();
    for _ in 0..100 {
      let (chunk, polled) = poll_once(&mut proto, 128);
      received.extend_from_slice(&chunk);
      match polled {
        Ok(Pace::Continue | Pace::Waiting) => continue,
        Ok(Pace::Idle) => break,
        Err(error) => panic!("poll failed: {error}"),
      }
    }

    assert_eq!(received, expected);
  }

  #[tokio::test]
  async fn serves_get_and_head_through_async_commands() {
    let root = temp_dir("serve");
    std::fs::write(root.join("hello.txt"), b"hello").unwrap();
    let mut harness = Harness::new(proto_for(&root));

    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n",
      )),
      4096,
    );
    assert!(output.is_empty());
    assert_eq!(harness.tasks.len(), 1);

    let command = harness.next_command().await;
    let parts = harness.feed_parts(Input::Command(command), 4096);
    assert_eq!(parts.len(), 2);
    let head = match &parts[0] {
      OutputPart::Payload(payload) => {
        String::from_utf8(payload.to_vec()).unwrap().to_ascii_lowercase()
      },
      OutputPart::File(_) => panic!("expected the response head first"),
    };
    assert!(head.starts_with("http/1.1 200 ok\r\n"));
    assert!(head.contains("content-length: 5\r\n"));
    assert!(head.contains("content-type: text/plain"));
    assert!(head.ends_with("\r\n\r\n"));
    match &parts[1] {
      OutputPart::File(file) => {
        assert_eq!(file.offset, 0);
        assert_eq!(file.len, 5);
      },
      OutputPart::Payload(_) => panic!("expected a file part second"),
    }

    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"HEAD /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n",
      )),
      4096,
    );
    assert!(output.is_empty());
    let command = harness.next_command().await;
    let parts = harness.feed_parts(Input::Command(command), 4096);
    assert_eq!(parts.len(), 1);
    let response =
      String::from_utf8(flatten_bytes(parts)).unwrap().to_ascii_lowercase();
    assert!(response.starts_with("http/1.1 200 ok\r\n"));
    assert!(response.contains("content-length: 5\r\n"));
    assert!(response.ends_with("\r\n\r\n"));

    harness.finish_tasks().await;
    std::fs::remove_dir_all(root).unwrap();
  }

  #[tokio::test]
  async fn serves_not_found_without_blocking_a_following_response() {
    let root = temp_dir("missing");
    std::fs::write(root.join("present.txt"), b"ok").unwrap();
    let mut harness = Harness::new(proto_for(&root));

    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"GET /missing.txt HTTP/1.1\r\n\r\nGET /present.txt HTTP/1.1\r\n\r\n",
      )),
      4096,
    );
    assert!(output.is_empty());
    assert_eq!(harness.tasks.len(), 2);

    // Deliver the second slot's command first: its response must wait for the
    // first slot to be filled even though it finished earlier.
    let command_a = harness.next_command().await;
    let command_b = harness.next_command().await;
    let (first, second) = if command_id(&command_a) == 0 {
      (command_a, command_b)
    } else {
      (command_b, command_a)
    };
    let output = harness.feed_parts(Input::Command(second), 4096);
    assert!(output.is_empty());

    let parts = harness.feed_parts(Input::Command(first), 4096);
    let mut text = String::new();
    let mut files = Vec::new();
    for part in parts {
      match part {
        OutputPart::Payload(payload) => {
          text.push_str(std::str::from_utf8(&payload).unwrap());
        },
        OutputPart::File(file) => files.push(file),
      }
    }
    assert!(text.starts_with("HTTP/1.1 404 Not Found\r\n"));
    assert_eq!(text.matches("HTTP/1.1 200 OK\r\n").count(), 1);
    assert!(text.ends_with("\r\n\r\n"));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].offset, 0);
    assert_eq!(files[0].len, 2);

    harness.finish_tasks().await;
    std::fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn keeps_pipelined_responses_in_request_order() {
    let mut proto = HttpProtocol::new();
    let output = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"GET /first HTTP/1.1\r\n\r\nGET /second HTTP/1.1\r\n\r\n",
      )),
      4096,
    );
    assert!(output.is_empty());

    let output = feed_without_spawning(
      &mut proto,
      Input::Command(HttpCommand::FileResponse {
        id: 1,
        response: PreparedBody::Bytes(Payload::from_static(
          b"HTTP/1.1 200 OK\r\n\r\nsecond",
        )),
      }),
      4096,
    );
    assert!(
      output.is_empty(),
      "the second response must wait for the first slot"
    );

    let output = feed_without_spawning(
      &mut proto,
      Input::Command(HttpCommand::FileResponse {
        id: 0,
        response: PreparedBody::Bytes(Payload::from_static(
          b"HTTP/1.1 200 OK\r\n\r\nfirst",
        )),
      }),
      4096,
    );
    assert_eq!(
      String::from_utf8(output).unwrap(),
      "HTTP/1.1 200 OK\r\n\r\nfirstHTTP/1.1 200 OK\r\n\r\nsecond"
    );
  }

  #[tokio::test]
  async fn pauses_reading_at_the_in_flight_limit_and_resumes() {
    let mut harness = Harness::new(HttpProtocol::new());
    let mut requests = Vec::new();
    for index in 0..MAX_IN_FLIGHT {
      requests.extend_from_slice(
        format!("GET /missing-{index} HTTP/1.1\r\n\r\n").as_bytes(),
      );
    }

    let output = harness.feed(Input::Data(requests.into()), 4096);
    assert!(output.is_empty());
    assert_eq!(harness.tasks.len(), MAX_IN_FLIGHT);
    assert!(harness.read_paused);

    let command = harness.next_command().await;
    harness.feed(Input::Command(command), 4096);
    assert!(!harness.read_paused);

    harness.finish_tasks().await;
  }

  #[tokio::test]
  async fn answers_buffered_requests_after_peer_eof() {
    let root = temp_dir("eof");
    std::fs::write(root.join("file.txt"), b"ok").unwrap();
    let mut harness = Harness::new(proto_for(&root));
    let total = MAX_IN_FLIGHT + 2;

    let mut requests = Vec::new();
    for _ in 0..total {
      requests.extend_from_slice(
        b"GET /file.txt HTTP/1.1\r\nHost: localhost\r\n\r\n",
      );
    }
    let output = harness.feed(Input::Data(requests.into()), 64 * 1024);
    assert!(output.is_empty());
    assert_eq!(harness.tasks.len(), MAX_IN_FLIGHT);
    assert!(harness.read_paused);

    // The peer half-closed while two complete requests are still buffered.
    let output = harness.feed(Input::Closed(CloseReason::PeerClose), 64 * 1024);
    assert!(output.is_empty());
    assert_eq!(harness.tasks.len(), MAX_IN_FLIGHT);

    let mut responses = Vec::new();
    let mut file_count = 0_usize;
    for _ in 0..total {
      let command = harness.next_command().await;
      for part in harness.feed_parts(Input::Command(command), 64 * 1024) {
        match part {
          OutputPart::Payload(payload) => {
            responses.extend_from_slice(&payload);
          },
          OutputPart::File(file) => {
            assert_eq!(file.offset, 0);
            assert_eq!(file.len, 2);
            file_count += 1;
          },
        }
      }
    }

    loop {
      let (parts, polled) = harness.poll_parts(64 * 1024);
      for part in parts {
        match part {
          OutputPart::Payload(payload) => {
            responses.extend_from_slice(&payload);
          },
          OutputPart::File(file) => {
            assert_eq!(file.offset, 0);
            assert_eq!(file.len, 2);
            file_count += 1;
          },
        }
      }

      match polled {
        Ok(Pace::Continue | Pace::Waiting) => continue,
        Ok(Pace::Idle) => break,
        Err(error) => panic!("poll failed: {error}"),
      }
    }

    let text = String::from_utf8(responses).unwrap();
    assert_eq!(text.matches("HTTP/1.1 200 OK\r\n").count(), total);
    assert_eq!(file_count, total);

    harness.finish_tasks().await;
    std::fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn rejects_requests_exceeding_header_count_limit() {
    let mut proto = HttpProtocol::with_config(Config {
      max_header_count: 2,
      ..Default::default()
    });
    let output = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"GET / HTTP/1.1\r\nA: 1\r\nB: 2\r\nC: 3\r\n\r\n",
      )),
      1024,
    );
    let text = String::from_utf8(output).unwrap();
    assert!(text.starts_with("HTTP/1.1 431 "), "unexpected: {text}");
  }

  #[test]
  fn rejects_request_headers_exceeding_header_size_limit() {
    let mut proto = HttpProtocol::with_config(Config {
      max_header_size: 16,
      ..Default::default()
    });
    let output = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"GET / HTTP/1.1\r\nX-Long-Header: 0123456789\r\n",
      )),
      1024,
    );
    let text = String::from_utf8(output).unwrap();
    assert!(text.starts_with("HTTP/1.1 431 "), "unexpected: {text}");
  }

  #[test]
  fn rejects_requests_exceeding_request_size_limit() {
    let mut proto = HttpProtocol::with_config(Config {
      max_request_size: 32,
      ..Default::default()
    });
    let output = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"POST / HTTP/1.1\r\nContent-Length: 64\r\n\r\n",
      )),
      1024,
    );
    let text = String::from_utf8(output).unwrap();
    assert!(text.starts_with("HTTP/1.1 431 "), "unexpected: {text}");
  }

  #[test]
  fn clamps_header_count_limit_to_hard_cap() {
    let mut proto = HttpProtocol::with_config(Config {
      max_header_count: usize::MAX,
      ..Default::default()
    });
    let output = feed_without_spawning(
      &mut proto,
      Input::Data(Payload::from_static(
        b"PUT / HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
      )),
      1024,
    );
    let text = String::from_utf8(output).unwrap();
    assert!(text.starts_with("HTTP/1.1 405 "), "unexpected: {text}");
  }

  #[test]
  fn keeps_connection_alive_by_default_for_http_11() {
    let mut harness = Harness::new(HttpProtocol::new());
    let output = harness
      .feed(Input::Data(Payload::from_static(b"PUT / HTTP/1.1\r\n\r\n")), 1024);
    let text = String::from_utf8(output).unwrap().to_ascii_lowercase();
    assert!(text.starts_with("http/1.1 405 "), "unexpected: {text}");
    assert!(text.contains("\r\nconnection: keep-alive\r\n"));
    assert_eq!(harness.close_mode, None);
  }

  #[test]
  fn closes_connection_when_requested_and_ignores_following_requests() {
    let mut harness = Harness::new(HttpProtocol::new());
    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"PUT /a HTTP/1.1\r\nConnection: close\r\n\r\nPUT /b HTTP/1.1\r\n\r\n",
      )),
      4096,
    );
    let text = String::from_utf8(output).unwrap().to_ascii_lowercase();
    assert_eq!(text.matches("http/1.1 405 ").count(), 1);
    assert!(text.contains("\r\nconnection: close\r\n"));
    assert_eq!(harness.close_mode, Some(CloseMode::Graceful));
  }

  #[test]
  fn closes_http_10_connection_by_default() {
    let mut harness = Harness::new(HttpProtocol::new());
    let output = harness
      .feed(Input::Data(Payload::from_static(b"PUT / HTTP/1.0\r\n\r\n")), 1024);
    let text = String::from_utf8(output).unwrap().to_ascii_lowercase();
    assert!(text.starts_with("http/1.0 405 "), "unexpected: {text}");
    assert!(text.contains("\r\nconnection: close\r\n"));
    assert_eq!(harness.close_mode, Some(CloseMode::Graceful));
  }

  #[test]
  fn keeps_http_10_connection_alive_when_requested() {
    let mut harness = Harness::new(HttpProtocol::new());
    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"PUT / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n",
      )),
      1024,
    );
    let text = String::from_utf8(output).unwrap().to_ascii_lowercase();
    assert!(text.starts_with("http/1.0 405 "), "unexpected: {text}");
    assert!(text.contains("\r\nconnection: keep-alive\r\n"));
    assert_eq!(harness.close_mode, None);
  }

  #[test]
  fn closes_connection_after_parse_error() {
    let mut harness = Harness::new(HttpProtocol::with_config(Config {
      max_header_count: 2,
      ..Default::default()
    }));
    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"GET / HTTP/1.1\r\nA: 1\r\nB: 2\r\nC: 3\r\n\r\n",
      )),
      1024,
    );
    let text = String::from_utf8(output).unwrap().to_ascii_lowercase();
    assert!(text.starts_with("http/1.1 431 "), "unexpected: {text}");
    assert!(text.contains("\r\nconnection: close\r\n"));
    assert_eq!(harness.close_mode, Some(CloseMode::Graceful));
  }

  #[tokio::test]
  async fn closes_after_in_flight_response_drains() {
    let root = temp_dir("connection-close");
    std::fs::write(root.join("file.txt"), b"ok").unwrap();
    let mut harness = Harness::new(proto_for(&root));

    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"GET /file.txt HTTP/1.1\r\nConnection: close\r\n\r\n",
      )),
      4096,
    );
    assert!(output.is_empty());
    assert_eq!(harness.close_mode, None);

    let command = harness.next_command().await;
    let parts = harness.feed_parts(Input::Command(command), 4096);
    let head = match &parts[0] {
      OutputPart::Payload(payload) => {
        String::from_utf8(payload.to_vec()).unwrap().to_ascii_lowercase()
      },
      OutputPart::File(_) => panic!("expected the response head first"),
    };
    assert!(head.contains("\r\nconnection: close\r\n"));
    assert_eq!(harness.close_mode, Some(CloseMode::Graceful));

    harness.finish_tasks().await;
    std::fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn idle_timeout_closes_an_idle_connection_gracefully() {
    let mut harness = Harness::new(HttpProtocol::new());
    let output = harness.feed(Input::Opened, 1024);
    assert!(output.is_empty());

    let output =
      harness.feed(Input::Timer(consts::IDLE_CONNECTION_GUARD_ID.into()), 1024);
    assert!(output.is_empty());
    assert_eq!(harness.close_mode, Some(CloseMode::Graceful));

    let output = harness.feed(Input::Closed(CloseReason::LocalClose), 1024);
    assert!(output.is_empty());
  }

  #[test]
  fn local_close_event_does_not_trigger_close_or_output() {
    let mut harness = Harness::new(HttpProtocol::new());
    let output = harness.feed(Input::Closed(CloseReason::LocalClose), 1024);
    assert!(output.is_empty());
    assert_eq!(harness.close_mode, None);
  }

  #[tokio::test]
  async fn idle_timeout_waits_for_in_flight_response() {
    let root = temp_dir("idle-timeout-inflight");
    std::fs::write(root.join("file.txt"), b"ok").unwrap();
    let mut harness = Harness::new(proto_for(&root));
    let output = harness.feed(Input::Opened, 4096);
    assert!(output.is_empty());

    let output = harness.feed(
      Input::Data(Payload::from_static(
        b"GET /file.txt HTTP/1.1\r\nHost: localhost\r\n\r\n",
      )),
      4096,
    );
    assert!(output.is_empty());

    let output =
      harness.feed(Input::Timer(consts::IDLE_CONNECTION_GUARD_ID.into()), 4096);
    assert!(output.is_empty());
    assert_eq!(harness.close_mode, None);

    let command = harness.next_command().await;
    let _ = harness.feed_parts(Input::Command(command), 4096);
    assert_eq!(harness.close_mode, None);

    let output =
      harness.feed(Input::Timer(consts::IDLE_CONNECTION_GUARD_ID.into()), 4096);
    assert!(output.is_empty());
    assert_eq!(harness.close_mode, Some(CloseMode::Graceful));

    harness.finish_tasks().await;
    std::fs::remove_dir_all(root).unwrap();
  }
}
