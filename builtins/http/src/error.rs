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
  /// A `Transfer-Encoding` other than the unsupported default was received.
  #[error("unsupported Transfer-Encoding header")]
  UnsupportedTransferEncoding,
}
