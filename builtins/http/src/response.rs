use bytes::{Bytes, BytesMut};
use http_base::{HeaderName, HeaderValue, Response, Version};

pub fn build_response_bytes(res: Response<Bytes>) -> Bytes {
  let mut buf = BytesMut::new();
  let (parts, body) = res.into_parts();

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
  buf.extend(body);
  buf.freeze()
}

pub fn build_response_bytes_with_no_body(res: Response<()>) -> Bytes {
  let mut buf = BytesMut::new();
  let (parts, _) = res.into_parts();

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

  // 按名称分组：Some(name) 开启新组，None 追加到当前组
  let mut current_name: Option<HeaderName> = None;
  let mut current_values: Vec<HeaderValue> = Vec::new();

  let flush =
    |name: &HeaderName, values: &mut Vec<HeaderValue>, buf: &mut BytesMut| {
      if name.as_str() == "set-cookie" {
        // Set-Cookie 每条单独一行，不合并
        for v in values.drain(..) {
          buf.extend_from_slice(name.as_str().as_bytes());
          buf.extend_from_slice(b": ");
          buf.extend_from_slice(v.as_bytes());
          buf.extend_from_slice(b"\r\n");
        }
      } else {
        // 其余头用逗号合并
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
  buf.freeze()
}
