use std::{fs::File, sync::Arc};

#[derive(Debug)]
pub struct FileSlice {
  pub fd: Arc<File>,
  pub offset: u64,
  pub len: u64,
}
