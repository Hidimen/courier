use std::{io, sync::Arc};

use bytes::Bytes;
use http::{
  StatusCode, Version,
  header::{CONTENT_LENGTH, CONTENT_TYPE},
};
use marquage::Map;
use protocol::{Payload, stream::FileSlice};

use crate::{
  mime::mime_type,
  response::{PreparedBody, Response, empty_response},
  uri::decode_percent,
  work_dir::{ResolveError, WorkDir},
};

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
      return PreparedBody::Bytes(Payload::from(empty_response(
        StatusCode::BAD_REQUEST,
      )));
    },
  };

  if path.as_bytes().contains(&0) {
    return PreparedBody::Bytes(Payload::from(empty_response(
      StatusCode::FORBIDDEN,
    )));
  }

  let (path, file, metadata) = match work_dir.resolve_and_open(&path).await {
    Ok(result) => result,
    Err(error) => {
      return PreparedBody::Bytes(Payload::from(resolve_error_response(error)));
    },
  };

  let len = metadata.len();
  let content_type = mime_type(mime_types, &path);
  let response = Response::builder()
    .status(StatusCode::OK)
    .version(Version::HTTP_11)
    .header(CONTENT_LENGTH, len.to_string())
    .header(CONTENT_TYPE, content_type)
    .body(Bytes::new())
    .expect("valid response");
  let head = Payload::from(Response::from(response).build_response_bytes());

  if head_only || len == 0 {
    PreparedBody::Bytes(head)
  } else {
    PreparedBody::File { head, file: FileSlice::new(Arc::new(file), 0, len) }
  }
}

fn resolve_error_response(error: ResolveError) -> Bytes {
  match error {
    ResolveError::Forbidden => empty_response(StatusCode::FORBIDDEN),
    ResolveError::NotFound => empty_response(StatusCode::NOT_FOUND),
    ResolveError::Io(error) => io_error_response(error),
  }
}

fn io_error_response(error: io::Error) -> Bytes {
  let status = match error.kind() {
    io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
    io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
    _ => StatusCode::INTERNAL_SERVER_ERROR,
  };
  empty_response(status)
}
