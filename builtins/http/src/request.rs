use std::ops::Range;

use bytes::Bytes;

/// A parsed HTTP request stored as byte ranges into its own buffer.
pub struct Request {
  bytes: Bytes,
  method: Range<usize>,
  path: Range<usize>,
  version: u8,
  headers: Vec<(Range<usize>, Range<usize>)>,
  body: Range<usize>,
}

impl Request {
  pub(crate) fn new(
    bytes: Bytes, method: Range<usize>, path: Range<usize>, version: u8,
    headers: Vec<(Range<usize>, Range<usize>)>, body: Range<usize>,
  ) -> Self {
    Self { bytes, method, path, version, headers, body }
  }

  /// Returns the request method.
  pub fn method(&self) -> &str {
    std::str::from_utf8(&self.bytes[self.method.clone()]).unwrap_or_default()
  }

  /// Returns the request target path.
  pub fn path(&self) -> &str {
    std::str::from_utf8(&self.bytes[self.path.clone()]).unwrap_or_default()
  }

  /// Returns the HTTP minor version.
  pub fn version(&self) -> u8 {
    self.version
  }

  /// Returns the first header value whose name matches `name`.
  ///
  /// Header name matching is ASCII case-insensitive.
  pub fn header(&self, name: &str) -> Option<&[u8]> {
    self.headers.iter().find_map(|(key, value)| {
      let key = &self.bytes[key.clone()];
      key
        .eq_ignore_ascii_case(name.as_bytes())
        .then(|| &self.bytes[value.clone()])
    })
  }

  /// Iterates over all request headers.
  pub fn headers(&self) -> impl Iterator<Item = (&str, &[u8])> + '_ {
    self.headers.iter().map(|(key, value)| {
      let key =
        std::str::from_utf8(&self.bytes[key.clone()]).unwrap_or_default();
      (key, &self.bytes[value.clone()])
    })
  }

  /// Returns the request body as a shared slice of the request buffer.
  pub fn body(&self) -> Bytes {
    self.bytes.slice(self.body.clone())
  }
}
