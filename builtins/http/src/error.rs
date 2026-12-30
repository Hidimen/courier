use http_base::{Response, StatusCode, Version, header::CONNECTION};
use thiserror::Error;

/// Represents an error produced by the HTTP protocol.
#[derive(Debug, Error)]
pub enum HttpError {
  /// The request could not be parsed by `httparse`.
  #[error("failed to parse HTTP request: {0}")]
  Parse(#[from] httparse::Error),
  /// The request exceeded the maximum accepted size.
  #[error("HTTP request exceeds the maximum accepted size")]
  TooLarge,
  /// The `Content-Length` header is not a valid number.
  #[error("invalid Content-Length header")]
  InvalidContentLength,
  /// A `Transfer-Encoding` header was received, which is not supported yet.
  #[error("unsupported Transfer-Encoding header")]
  UnsupportedTransferEncoding,
}

impl HttpError {
  pub fn into_response<T>(&self, body: T) -> Response<T> {
    match self {
      Self::Parse(_) => Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .version(Version::HTTP_11)
        .header(CONNECTION, "close")
        .body(body)
        .unwrap(),
      Self::InvalidContentLength => Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .version(Version::HTTP_11)
        .header(CONNECTION, "close")
        .body(body)
        .unwrap(),
      Self::TooLarge => Response::builder()
        .status(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE)
        .version(Version::HTTP_11)
        .header(CONNECTION, "close")
        .body(body)
        .unwrap(),
      Self::UnsupportedTransferEncoding => Response::builder()
        .status(StatusCode::NOT_IMPLEMENTED)
        .version(Version::HTTP_11)
        .header(CONNECTION, "close")
        .body(body)
        .unwrap(),
    }
  }
}
