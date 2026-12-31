use bytes::{Bytes, BytesMut};
use http::{
  Extensions, HeaderMap, HeaderName, HeaderValue, Response as BaseResponse,
  StatusCode, Version,
  header::{CONNECTION, CONTENT_LENGTH},
  response::{Builder, Parts},
};
use protocol::{Payload, stream::FileSlice};

use crate::request::Request;

/// A wrapper around [`http::Response`] that exposes its accessors and
/// encodes responses into wire bytes.
///
/// # Examples
///
/// ```
/// use bytes::Bytes;
/// use courier_http_builtin::response::Response;
/// use http::{StatusCode, Version};
///
/// let response = Response::from(
///   Response::builder()
///     .status(StatusCode::OK)
///     .version(Version::HTTP_11)
///     .body(Bytes::from_static(b"hello"))
///     .unwrap(),
/// );
/// let bytes = response.build_response_bytes();
/// assert_eq!(&bytes[..], b"HTTP/1.1 200 OK\r\n\r\nhello");
/// ```
pub struct Response<B> {
  inner: BaseResponse<B>,
}

impl Response<()> {
  /// Creates a builder for a response.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::StatusCode;
  ///
  /// let response = Response::from(
  ///   Response::builder().status(StatusCode::CREATED).body(()).unwrap(),
  /// );
  /// assert_eq!(response.status(), StatusCode::CREATED);
  /// ```
  pub fn builder() -> Builder {
    BaseResponse::builder()
  }
}

impl<B> Response<B> {
  /// Creates a response with the given body and default status and version.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::StatusCode;
  ///
  /// let response = Response::new(());
  /// assert_eq!(response.status(), StatusCode::OK);
  /// ```
  pub fn new(body: B) -> Self {
    Self::from(BaseResponse::new(body))
  }

  /// Creates a response from its parts and body.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::StatusCode;
  ///
  /// let (mut parts, _) = http::Response::new(()).into_parts();
  /// parts.status = StatusCode::ACCEPTED;
  /// let response = Response::from_parts(parts, ());
  /// assert_eq!(response.status(), StatusCode::ACCEPTED);
  /// ```
  pub fn from_parts(parts: Parts, body: B) -> Self {
    Self::from(BaseResponse::from_parts(parts, body))
  }

  /// Returns the response status code.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::StatusCode;
  ///
  /// assert_eq!(Response::new(()).status(), StatusCode::OK);
  /// ```
  pub fn status(&self) -> StatusCode {
    self.inner.status()
  }

  /// Returns a mutable reference to the response status code.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::StatusCode;
  ///
  /// let mut response = Response::new(());
  /// *response.status_mut() = StatusCode::NOT_FOUND;
  /// assert_eq!(response.status(), StatusCode::NOT_FOUND);
  /// ```
  pub fn status_mut(&mut self) -> &mut StatusCode {
    self.inner.status_mut()
  }

  /// Returns the response HTTP version.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::Version;
  ///
  /// assert_eq!(Response::new(()).version(), Version::HTTP_11);
  /// ```
  pub fn version(&self) -> Version {
    self.inner.version()
  }

  /// Returns a mutable reference to the response HTTP version.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::Version;
  ///
  /// let mut response = Response::new(());
  /// *response.version_mut() = Version::HTTP_10;
  /// assert_eq!(response.version(), Version::HTTP_10);
  /// ```
  pub fn version_mut(&mut self) -> &mut Version {
    self.inner.version_mut()
  }

  /// Returns the response headers.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// let response = Response::new(());
  /// assert!(response.headers().is_empty());
  /// ```
  pub fn headers(&self) -> &HeaderMap {
    self.inner.headers()
  }

  /// Returns a mutable reference to the response headers.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::{HeaderName, HeaderValue};
  ///
  /// let mut response = Response::new(());
  /// response
  ///   .headers_mut()
  ///   .insert(HeaderName::from_static("x-a"), HeaderValue::from_static("1"));
  /// assert_eq!(response.headers()["x-a"], "1");
  /// ```
  pub fn headers_mut(&mut self) -> &mut HeaderMap {
    self.inner.headers_mut()
  }

  /// Returns the response extensions.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// let response = Response::new(());
  /// assert!(response.extensions().get::<u32>().is_none());
  /// ```
  pub fn extensions(&self) -> &Extensions {
    self.inner.extensions()
  }

  /// Returns a mutable reference to the response extensions.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// let mut response = Response::new(());
  /// response.extensions_mut().insert(7_u32);
  /// assert_eq!(response.extensions().get::<u32>(), Some(&7));
  /// ```
  pub fn extensions_mut(&mut self) -> &mut Extensions {
    self.inner.extensions_mut()
  }

  /// Returns a reference to the response body.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// let response = Response::new(5_u32);
  /// assert_eq!(*response.body(), 5);
  /// ```
  pub fn body(&self) -> &B {
    self.inner.body()
  }

  /// Returns a mutable reference to the response body.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// let mut response = Response::new(5_u32);
  /// *response.body_mut() = 7;
  /// assert_eq!(*response.body(), 7);
  /// ```
  pub fn body_mut(&mut self) -> &mut B {
    self.inner.body_mut()
  }

  /// Consumes the response and returns its body.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// assert_eq!(Response::new(5_u32).into_body(), 5);
  /// ```
  pub fn into_body(self) -> B {
    self.inner.into_body()
  }

  /// Consumes the response and returns its parts and body.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::StatusCode;
  ///
  /// let (parts, body) = Response::new(5_u32).into_parts();
  /// assert_eq!(parts.status, StatusCode::OK);
  /// assert_eq!(body, 5);
  /// ```
  pub fn into_parts(self) -> (Parts, B) {
    self.inner.into_parts()
  }

  /// Maps the response body using `f`.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  ///
  /// let mapped = Response::new(2_u32).map(|body| body * 2);
  /// assert_eq!(mapped.into_body(), 4);
  /// ```
  pub fn map<F, U>(self, f: F) -> Response<U>
  where
    F: FnOnce(B) -> U,
  {
    Response::from(self.inner.map(f))
  }
}

impl<B> From<BaseResponse<B>> for Response<B> {
  fn from(inner: BaseResponse<B>) -> Self {
    Self { inner }
  }
}

impl Response<Bytes> {
  /// Encodes the response, including its body, into wire bytes.
  ///
  /// # Examples
  ///
  /// ```
  /// use bytes::Bytes;
  /// use courier_http_builtin::response::Response;
  /// use http::{StatusCode, Version};
  ///
  /// let inner = http::Response::builder()
  ///   .status(StatusCode::OK)
  ///   .version(Version::HTTP_11)
  ///   .body(Bytes::from_static(b"hello"))
  ///   .unwrap();
  /// let bytes = Response::from(inner).build_response_bytes();
  /// assert_eq!(&bytes[..], b"HTTP/1.1 200 OK\r\n\r\nhello");
  /// ```
  pub fn build_response_bytes(self) -> Bytes {
    let (parts, body) = self.inner.into_parts();
    let mut buf = encode_head(parts);
    buf.extend_from_slice(&body);
    buf.freeze()
  }
}

impl Response<()> {
  /// Encodes the response head into wire bytes without a body.
  ///
  /// # Examples
  ///
  /// ```
  /// use courier_http_builtin::response::Response;
  /// use http::{StatusCode, Version};
  ///
  /// let inner = http::Response::builder()
  ///   .status(StatusCode::NO_CONTENT)
  ///   .version(Version::HTTP_11)
  ///   .body(())
  ///   .unwrap();
  /// let bytes = Response::from(inner).build_no_body_response();
  /// assert_eq!(&bytes[..], b"HTTP/1.1 204 No Content\r\n\r\n");
  /// ```
  pub fn build_no_body_response(self) -> Bytes {
    let (parts, _) = self.inner.into_parts();
    encode_head(parts).freeze()
  }
}

/// Encodes the status line, headers, and terminating blank line.
fn encode_head(parts: Parts) -> BytesMut {
  let mut buf = BytesMut::new();

  let version = match parts.version {
    Version::HTTP_10 => "HTTP/1.0",
    Version::HTTP_11 => "HTTP/1.1",
    _ => "HTTP/1.1",
  };
  buf.extend_from_slice(version.as_bytes());
  buf.extend_from_slice(b" ");
  buf.extend_from_slice(parts.status.as_u16().to_string().as_bytes());
  buf.extend_from_slice(b" ");
  buf.extend_from_slice(
    parts.status.canonical_reason().unwrap_or("").as_bytes(),
  );
  buf.extend_from_slice(b"\r\n");

  let mut current_name: Option<HeaderName> = None;
  let mut current_values: Vec<HeaderValue> = Vec::new();

  let flush =
    |name: &HeaderName, values: &mut Vec<HeaderValue>, buf: &mut BytesMut| {
      if name.as_str() == "set-cookie" {
        for v in values.drain(..) {
          buf.extend_from_slice(name.as_str().as_bytes());
          buf.extend_from_slice(b": ");
          buf.extend_from_slice(v.as_bytes());
          buf.extend_from_slice(b"\r\n");
        }
      } else {
        buf.extend_from_slice(name.as_str().as_bytes());
        buf.extend_from_slice(b": ");
        for (i, v) in values.drain(..).enumerate() {
          if i > 0 {
            buf.extend_from_slice(b", ");
          }
          buf.extend_from_slice(v.as_bytes());
        }
        buf.extend_from_slice(b"\r\n");
      }
    };

  for (opt_name, value) in parts.headers.into_iter() {
    if let Some(name) = opt_name {
      if let Some(ref prev) = current_name {
        flush(prev, &mut current_values, &mut buf);
      }
      current_name = Some(name);
      current_values.push(value);
    } else {
      current_values.push(value);
    }
  }
  if let Some(ref name) = current_name {
    flush(name, &mut current_values, &mut buf);
  }

  buf.extend_from_slice(b"\r\n");
  buf
}

/// The HTTP version and connection persistence used when encoding a response.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResponseContext {
  /// The HTTP version echoed in the response status line.
  pub(crate) version: Version,
  /// Whether the connection should stay open after this response.
  pub(crate) keep_alive: bool,
}

impl ResponseContext {
  /// Returns the value of the response `Connection` header.
  pub(crate) fn connection_header(self) -> &'static str {
    if self.keep_alive { "keep-alive" } else { "close" }
  }
}

/// Encodes an empty response with `status`, `context`, and zero content length.
pub(crate) fn empty_response(
  status: StatusCode, context: ResponseContext,
) -> Bytes {
  let response = Response::builder()
    .status(status)
    .version(context.version)
    .header(CONTENT_LENGTH, "0")
    .header(CONNECTION, context.connection_header())
    .body(())
    .expect("valid response");
  Response::from(response).build_no_body_response()
}

/// The body prepared for an HTTP file request.
#[derive(Debug)]
pub enum PreparedBody {
  /// An in-memory response, including error responses and `HEAD` replies.
  Bytes(Payload),
  /// A response head followed by a file slice sent by the driver.
  File {
    /// The encoded response headers.
    head: Payload,
    /// The file range to send after `head`.
    file: FileSlice,
  },
}

/// Derives the response version and keep-alive semantics from `request`.
pub(crate) fn connection_context(request: &Request) -> ResponseContext {
  let version =
    if request.version() == 0 { Version::HTTP_10 } else { Version::HTTP_11 };

  let mut close = false;
  let mut keep_alive = false;
  for (name, value) in request.headers() {
    if !name.eq_ignore_ascii_case("connection") {
      continue;
    }

    let value = std::str::from_utf8(value).unwrap_or_default();
    for token in value.split(',') {
      let token = token.trim();
      if token.eq_ignore_ascii_case("close") {
        close = true;
      } else if token.eq_ignore_ascii_case("keep-alive") {
        keep_alive = true;
      }
    }
  }

  let keep_alive =
    if request.version() == 0 { keep_alive && !close } else { !close };

  ResponseContext { version, keep_alive }
}

#[cfg(test)]
mod tests {
  use http::StatusCode;

  use super::*;

  #[test]
  fn encodes_body_and_merges_headers() {
    let inner = BaseResponse::builder()
      .status(StatusCode::OK)
      .version(Version::HTTP_11)
      .header("x-value", "one")
      .header("x-value", "two")
      .body(Bytes::from_static(b"hi"))
      .unwrap();

    let bytes = Response::from(inner).build_response_bytes();
    assert_eq!(&bytes[..], b"HTTP/1.1 200 OK\r\nx-value: one, two\r\n\r\nhi");
  }

  #[test]
  fn encodes_set_cookie_as_separate_lines() {
    let inner = BaseResponse::builder()
      .status(StatusCode::OK)
      .version(Version::HTTP_11)
      .header("set-cookie", "a=1")
      .header("set-cookie", "b=2")
      .body(())
      .unwrap();

    let bytes = Response::from(inner).build_no_body_response();
    assert_eq!(
      &bytes[..],
      b"HTTP/1.1 200 OK\r\nset-cookie: a=1\r\nset-cookie: b=2\r\n\r\n"
    );
  }

  #[test]
  fn encodes_http_10_head_without_body() {
    let inner = BaseResponse::builder()
      .status(StatusCode::NOT_FOUND)
      .version(Version::HTTP_10)
      .body(())
      .unwrap();

    let bytes = Response::from(inner).build_no_body_response();
    assert_eq!(&bytes[..], b"HTTP/1.0 404 Not Found\r\n\r\n");
  }

  #[test]
  fn delegates_accessors_to_the_inner_response() {
    let mut response = Response::new(Bytes::from_static(b"body"));
    *response.status_mut() = StatusCode::CREATED;
    *response.version_mut() = Version::HTTP_10;
    response
      .headers_mut()
      .insert(HeaderName::from_static("x-a"), HeaderValue::from_static("1"));
    response.extensions_mut().insert(7_u32);
    *response.body_mut() = Bytes::from_static(b"changed");

    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.version(), Version::HTTP_10);
    assert_eq!(response.headers()["x-a"], "1");
    assert_eq!(response.extensions().get::<u32>(), Some(&7));
    assert_eq!(&response.body()[..], b"changed");

    let (parts, body) = response.into_parts();
    assert_eq!(parts.status, StatusCode::CREATED);
    assert_eq!(&body[..], b"changed");
  }

  #[test]
  fn maps_the_body_into_a_new_response() {
    let mapped = Response::new(2_u32).map(|body| body * 2);
    assert_eq!(mapped.into_body(), 4);
  }
}
