use std::path::PathBuf;

use marquage::{Map, Parse};

use crate::mime::default_mime_types;

/// Configuration of the HTTP builtin module.
#[derive(Clone, Parse)]
pub struct Config {
  #[marquage(default = ".")]
  pub work_dir: PathBuf,

  #[marquage(default_with = default_mime_types)]
  pub mime_types: Map,

  #[marquage(default = 100)]
  pub max_header_count: usize,
  #[marquage(default = 4096)]
  pub max_header_size: usize,
  #[marquage(default = 1048576)]
  pub max_request_size: usize,

  /// Refers to the maximum duration for which idle connections are kept alive.
  #[marquage(default = 5000)]
  pub keep_alive_timeout: u64,
}

impl Default for Config {
  fn default() -> Self {
    Self {
      work_dir: PathBuf::from("."),

      mime_types: default_mime_types(),

      max_header_count: 100,
      max_header_size: 4096,
      max_request_size: 1048576,

      keep_alive_timeout: 5000,
    }
  }
}
