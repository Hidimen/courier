use std::{io, sync::Arc};

use bytes::Bytes;
use http::{
  StatusCode,
  header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE},
};
use marquage::Map;
use protocol::{Payload, stream::FileSlice};

use crate::{
  mime::mime_type,
  response::{PreparedBody, Response, ResponseContext, empty_response},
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
  context: ResponseContext,
) -> PreparedBody {
  let path = match decode_percent(target) {
    Some(path) => path,
    None => {
      return PreparedBody::Bytes(Payload::from(empty_response(
        StatusCode::BAD_REQUEST,
        context,
      )));
    },
  };

  if path.as_bytes().contains(&0) {
    return PreparedBody::Bytes(Payload::from(empty_response(
      StatusCode::FORBIDDEN,
      context,
    )));
  }

  let (path, file, metadata) = match work_dir.resolve_and_open(&path).await {
    Ok(result) => result,
    Err(error) => {
      return PreparedBody::Bytes(Payload::from(resolve_error_response(
        error, context,
      )));
    },
  };

  let len = metadata.len();
  let content_type = mime_type(mime_types, &path);
  let response = Response::builder()
    .status(StatusCode::OK)
    .version(context.version)
    .header(CONTENT_LENGTH, len.to_string())
    .header(CONTENT_TYPE, content_type)
    .header(CONNECTION, context.connection_header())
    .body(Bytes::new())
    .expect("valid response");
  let head = Payload::from(Response::from(response).build_response_bytes());

  if head_only || len == 0 {
    PreparedBody::Bytes(head)
  } else {
    PreparedBody::File { head, file: FileSlice::new(Arc::new(file), 0, len) }
  }
}

fn resolve_error_response(
  error: ResolveError, context: ResponseContext,
) -> Bytes {
  let status = match error {
    ResolveError::Forbidden => StatusCode::FORBIDDEN,
    ResolveError::NotFound => StatusCode::NOT_FOUND,
    ResolveError::Io(error) => match error.kind() {
      io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
      io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
      _ => StatusCode::INTERNAL_SERVER_ERROR,
    },
  };
  empty_response(status, context)
}
