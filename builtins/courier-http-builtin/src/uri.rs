use http::Uri;

/// Classifies the request target path relative to the work directory.
#[derive(Debug, PartialEq, Eq)]
pub enum RequestPath<'a> {
  /// The asterisk-form target used by `OPTIONS`.
  Asterisk,
  /// The root or index target.
  Index,
  /// A path relative to the work directory.
  Concrete(&'a str),
}

/// Classifies the target path of `uri`.
pub fn get_path(uri: &Uri) -> RequestPath<'_> {
  let path = uri.path();

  if path == "*" {
    RequestPath::Asterisk
  } else if path.is_empty() || path == "/" {
    RequestPath::Index
  } else if let Some(rest) = path.strip_prefix('/') {
    RequestPath::Concrete(rest)
  } else {
    RequestPath::Concrete(path)
  }
}

/// Decodes percent-encoded bytes in a request path.
///
/// Returns `None` when an escape sequence is malformed or the decoded bytes
/// are not valid UTF-8.
pub(crate) fn decode_percent(input: &str) -> Option<String> {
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
  fn classifies_request_paths() {
    let uri: Uri = "/".parse().unwrap();
    assert_eq!(get_path(&uri), RequestPath::Index);

    let uri: Uri = "/a/b".parse().unwrap();
    assert_eq!(get_path(&uri), RequestPath::Concrete("a/b"));

    let uri: Uri = "*".parse().unwrap();
    assert_eq!(get_path(&uri), RequestPath::Asterisk);
  }

  #[test]
  fn decodes_valid_percent_escapes() {
    assert_eq!(decode_percent("a%20b%2Fc").as_deref(), Some("a b/c"));
    assert_eq!(decode_percent("bad%2"), None);
    assert_eq!(decode_percent("bad%zz"), None);
  }
}
