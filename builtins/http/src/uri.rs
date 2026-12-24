use http_base::Uri;

#[derive(Debug, PartialEq, Eq)]
pub enum RequestPath<'a> {
  Asterisk,
  Index,
  /// A path relative to the work directory.
  Concrete(&'a str),
}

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
}
