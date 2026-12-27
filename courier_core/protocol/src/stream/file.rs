use std::{fs::File, sync::Arc};

/// A contiguous range of an opened file to send.
#[derive(Clone, Debug)]
pub struct FileSlice {
  /// The opened file handle.
  pub fd: Arc<File>,
  /// The starting byte offset in the file.
  pub offset: u64,
  /// The number of bytes to send.
  pub len: u64,
}

impl FileSlice {
  /// Creates a file slice from an opened file, offset, and length.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::{fs::File, sync::Arc};
  ///
  /// use protocol::stream::FileSlice;
  ///
  /// let file = Arc::new(File::open("/tmp/example").unwrap());
  /// let slice = FileSlice::new(file, 0, 10);
  /// assert_eq!(slice.len, 10);
  /// ```
  pub fn new(fd: Arc<File>, offset: u64, len: u64) -> Self {
    Self { fd, offset, len }
  }

  /// Returns `true` when the slice contains no bytes.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::{fs::File, sync::Arc};
  ///
  /// use protocol::stream::FileSlice;
  ///
  /// let file = Arc::new(File::open("/tmp/example").unwrap());
  /// assert!(FileSlice::new(file, 0, 0).is_empty());
  /// ```
  pub fn is_empty(&self) -> bool {
    self.len == 0
  }
}
