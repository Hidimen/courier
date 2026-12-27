use std::{io, path::Path, sync::Arc};

use bytes::Bytes;
use http_base::{
  Response, StatusCode, Version,
  header::{CONTENT_LENGTH, CONTENT_TYPE},
};
use marquage::Map;
use protocol::{Payload, stream::FileSlice};

use crate::{
  response::{build_response_bytes, build_response_bytes_with_no_body},
  work_dir::{ResolveError, WorkDir},
};

/// The body prepared for an HTTP file request.
#[doc(hidden)]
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

/// Builds a response that serves a file below `work_dir`.
///
/// Only `GET` and `HEAD` are served. Unsafe paths return `403`, malformed
/// percent escapes return `400`, missing files return `404`, and unexpected
/// filesystem failures return `500`.
pub(crate) async fn serve_file(
  work_dir: &WorkDir, mime_types: &Map, target: &str, head_only: bool,
) -> PreparedBody {
  let path = match decode_percent(target) {
    Some(path) => path,
    None => {
      return PreparedBody::Bytes(Payload::from(error_response(
        StatusCode::BAD_REQUEST,
      )));
    },
  };

  if path.as_bytes().contains(&0) {
    return PreparedBody::Bytes(Payload::from(error_response(
      StatusCode::FORBIDDEN,
    )));
  }

  let path = match work_dir.resolve(&path).await {
    Ok(path) => path,
    Err(error) => {
      return PreparedBody::Bytes(Payload::from(resolve_error_response(error)));
    },
  };

  match fs::open(&path).await {
    Ok(file) => match file.metadata() {
      Ok(metadata) if metadata.is_file() => {
        let len = metadata.len();
        let content_type = mime_type(mime_types, &path);
        let response = Response::builder()
          .status(StatusCode::OK)
          .version(Version::HTTP_11)
          .header(CONTENT_LENGTH, len.to_string())
          .header(CONTENT_TYPE, content_type)
          .body(Bytes::new())
          .expect("valid response");
        let head = Payload::from(build_response_bytes(response));

        if head_only || len == 0 {
          PreparedBody::Bytes(head)
        } else {
          PreparedBody::File {
            head,
            file: FileSlice::new(Arc::new(file), 0, len),
          }
        }
      },
      Ok(_) => PreparedBody::Bytes(Payload::from(error_response(
        StatusCode::NOT_FOUND,
      ))),
      Err(error) => {
        PreparedBody::Bytes(Payload::from(io_error_response(error)))
      },
    },
    Err(error) => PreparedBody::Bytes(Payload::from(io_error_response(error))),
  }
}

/// Builds a response echoing the request body back to the client.
pub(crate) fn echo_body(body: Bytes) -> Bytes {
  let len = body.len();
  let response = Response::builder()
    .status(StatusCode::OK)
    .version(Version::HTTP_11)
    .header(CONTENT_LENGTH, len.to_string())
    .body(body)
    .expect("valid response");
  build_response_bytes(response)
}

/// Builds a response with a status code and no body.
pub(crate) fn empty_response(status: StatusCode) -> Bytes {
  error_response(status)
}

fn error_response(status: StatusCode) -> Bytes {
  let response = Response::builder()
    .status(status)
    .version(Version::HTTP_11)
    .header(CONTENT_LENGTH, "0")
    .body(())
    .expect("valid response");
  build_response_bytes_with_no_body(response)
}

fn resolve_error_response(error: ResolveError) -> Bytes {
  match error {
    ResolveError::Forbidden => error_response(StatusCode::FORBIDDEN),
    ResolveError::NotFound => error_response(StatusCode::NOT_FOUND),
    ResolveError::Io(error) => io_error_response(error),
  }
}

fn io_error_response(error: io::Error) -> Bytes {
  let status = match error.kind() {
    io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
    io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
    _ => StatusCode::INTERNAL_SERVER_ERROR,
  };
  error_response(status)
}

fn mime_type(mime_types: &Map, path: &Path) -> String {
  path
    .extension()
    .and_then(|extension| extension.to_str())
    .map(str::to_ascii_lowercase)
    .and_then(|extension| {
      mime_types
        .get(extension.as_str())
        .and_then(|value| value.as_string_ref())
        .cloned()
    })
    .unwrap_or_else(|| "application/octet-stream".to_string())
}

fn decode_percent(input: &str) -> Option<String> {
  let bytes = input.as_bytes();
  let mut decoded = Vec::with_capacity(bytes.len());
  let mut index = 0;

  while index < bytes.len() {
    if bytes[index] == b'%' {
      let hi = *bytes.get(index + 1)?;
      let lo = *bytes.get(index + 2)?;
      decoded.push((hex_value(hi)? << 4) | hex_value(lo)?);
      index += 3;
    } else {
      decoded.push(bytes[index]);
      index += 1;
    }
  }

  String::from_utf8(decoded).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
  match byte {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    b'A'..=b'F' => Some(byte - b'A' + 10),
    _ => None,
  }
}

#[cfg(test)]
mod tests {

  use super::*;

  #[test]
  fn decodes_valid_percent_escapes() {
    assert_eq!(decode_percent("a%20b%2Fc").as_deref(), Some("a b/c"));
    assert_eq!(decode_percent("bad%2"), None);
    assert_eq!(decode_percent("bad%zz"), None);
  }

  #[test]
  fn resolves_mime_types_case_insensitively() {
    let config = crate::config::Config {
      mime_types: marquage::Map::new(),
      ..Default::default()
    };

    assert_eq!(
      mime_type(&config.mime_types, Path::new("file.unknown")),
      "application/octet-stream"
    );
    assert_eq!(
      mime_type(
        &crate::config::Config::default().mime_types,
        Path::new("A.TXT")
      ),
      "text/plain"
    );
  }
}
