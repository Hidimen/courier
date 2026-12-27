use std::{collections::VecDeque, mem::take};

use bytes::BytesMut;
use thiserror::Error;

use crate::{Payload, stream::FileSlice};

/// The error returned when an atomic write does not fit in the remaining
/// budget.
///
/// # Examples
///
/// ```rust
/// use protocol::stream::output::Output;
///
/// let mut output = Output::new(0);
/// assert!(output.write_all(b"hello").is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("Output budget exceeded")]
pub struct OutputFull;

#[derive(Debug)]
pub enum OutputPart {
  Payload(Payload),
  File(FileSlice),
}

impl OutputPart {
  /// Returns the logical byte length of this part.
  pub fn len(&self) -> usize {
    match self {
      Self::File(file) => usize::try_from(file.len).unwrap_or(usize::MAX),
      Self::Payload(bytes) => bytes.len(),
    }
  }

  /// Returns `true` when this part contains no bytes.
  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }
}

/// A buffer that collects the bytes a stream protocol wants to send.
///
/// # Examples
///
/// ```rust
/// use protocol::stream::output::Output;
///
/// let mut output = Output::new(1024);
/// output.write_all(b"hello").unwrap();
/// let (parts, len) = output.take_parts();
/// assert_eq!(len, 5);
/// assert_eq!(parts.len(), 1);
/// ```
pub struct Output {
  parts: Vec<OutputPart>,
  copy_buf: BytesMut,
  budget: usize,
  remaining: usize,
}

impl Output {
  /// Creates an empty output with the given byte budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::output::Output;
  ///
  /// let output = Output::new(1024);
  /// assert_eq!(output.remaining(), 1024);
  /// ```
  pub fn new(budget: usize) -> Self {
    Self {
      parts: Vec::new(),
      copy_buf: BytesMut::new(),
      budget,
      remaining: budget,
    }
  }

  /// Returns the number of bytes still available in the current step.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::output::Output;
  ///
  /// let mut output = Output::new(8);
  /// output.write_all(b"hello").unwrap();
  /// assert_eq!(output.remaining(), 3);
  /// ```
  pub fn remaining(&self) -> usize {
    self.remaining
  }

  /// Writes as many bytes as fit into this output and returns the number
  /// written.
  ///
  /// The write stops at the remaining budget, so the return value is smaller
  /// than `src.len()` when the budget runs out.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::output::Output;
  ///
  /// let mut output = Output::new(4);
  /// assert_eq!(output.write(b"hello"), 4);
  /// assert_eq!(output.write(b"more"), 0);
  /// ```
  pub fn write(&mut self, src: &[u8]) -> usize {
    let written = src.len().min(self.remaining);
    self.copy_buf.extend_from_slice(&src[..written]);
    self.remaining -= written;
    written
  }

  /// Writes a whole byte slice into this output atomically.
  ///
  /// The entire slice is accepted, or nothing is written when it does not fit
  /// in the remaining budget.
  ///
  /// # Errors
  ///
  /// Returns [`OutputFull`] when `src.len()` is greater than the remaining
  /// budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::output::Output;
  ///
  /// let mut output = Output::new(4);
  /// assert!(output.write_all(b"hello").is_err());
  /// assert!(output.write_all(b"hey").is_ok());
  /// ```
  pub fn write_all(&mut self, src: &[u8]) -> Result<(), OutputFull> {
    if src.len() > self.remaining {
      return Err(OutputFull);
    }

    self.copy_buf.extend_from_slice(src);
    self.remaining -= src.len();
    Ok(())
  }

  /// Writes as many bytes from `bytes` as fit into this output and returns
  /// the number written.
  ///
  /// The written prefix is split off from `bytes`, so the caller keeps the
  /// unwritten tail without copying it.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{Payload, stream::output::Output};
  ///
  /// let mut output = Output::new(4);
  /// let mut bytes = Payload::from_static(b"hello");
  /// assert_eq!(output.write_bytes(&mut bytes), 4);
  /// assert_eq!(&bytes[..], b"o");
  /// ```
  pub fn write_bytes(&mut self, bytes: &mut Payload) -> usize {
    let written = bytes.len().min(self.remaining);
    if written == 0 {
      return 0;
    }

    self.flush_copy_buf();
    self.parts.push(OutputPart::Payload(bytes.split_to(written)));
    self.remaining -= written;
    written
  }

  /// Writes a whole [`Payload`] into this output atomically.
  ///
  /// The payload is accepted in full, or it is returned unchanged when it
  /// does not fit in the remaining budget.
  ///
  /// # Errors
  ///
  /// Returns the payload back when its length is greater than the remaining
  /// budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{Payload, stream::output::Output};
  ///
  /// let mut output = Output::new(1024);
  /// output.write_bytes_all(Payload::from_static(b"hello")).unwrap();
  /// ```
  pub fn write_bytes_all(&mut self, bytes: Payload) -> Result<(), Payload> {
    if bytes.len() > self.remaining {
      Err(bytes)
    } else {
      let len = bytes.len();
      self.flush_copy_buf();
      if !bytes.is_empty() {
        self.parts.push(OutputPart::Payload(bytes));
      }
      self.remaining -= len;
      Ok(())
    }
  }

  /// Appends a file slice to the output queue without consuming the byte
  /// budget.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::{fs::File, sync::Arc};
  ///
  /// use protocol::stream::{FileSlice, output::Output};
  ///
  /// let mut output = Output::new(8);
  /// output.write_all(b"head").unwrap();
  /// let file = Arc::new(File::open("/tmp/example").unwrap());
  /// output.write_file(FileSlice::new(file, 0, 1024));
  /// assert_eq!(output.remaining(), 4);
  /// ```
  pub fn write_file(&mut self, file: FileSlice) {
    if file.is_empty() {
      return;
    }
    self.flush_copy_buf();
    self.parts.push(OutputPart::File(file));
  }

  fn flush_copy_buf(&mut self) {
    if !self.copy_buf.is_empty() {
      self.parts.push(OutputPart::Payload(Payload::from(
        self.copy_buf.split().freeze(),
      )));
    }
  }

  /// Takes every buffered part together with the total logical byte length.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{Payload, stream::output::Output};
  ///
  /// let mut output = Output::new(1024);
  /// output.write_bytes_all(Payload::from_static(b"hello")).unwrap();
  ///
  /// let (parts, len) = output.take_parts();
  /// assert_eq!(len, 5);
  /// assert_eq!(parts.iter().map(|part| part.len()).sum::<usize>(), 5);
  /// ```
  pub fn take_parts(&mut self) -> (Vec<OutputPart>, usize) {
    self.flush_copy_buf();
    let len = self
      .parts
      .iter()
      .fold(0_usize, |acc, part| acc.saturating_add(part.len()));
    self.remaining = self.budget;
    (take(&mut self.parts), len)
  }

  /// Moves every buffered part into `dst` and returns the total logical byte
  /// length.
  ///
  /// Unlike [`take_parts`](Self::take_parts), the internal parts vector is
  /// drained in place so its capacity is kept for the next step.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::collections::VecDeque;
  ///
  /// use protocol::{Payload, stream::output::Output};
  ///
  /// let mut output = Output::new(1024);
  /// output.write_bytes_all(Payload::from_static(b"hello")).unwrap();
  ///
  /// let mut dst = VecDeque::new();
  /// let len = output.take_parts_into(&mut dst);
  /// assert_eq!(len, 5);
  /// assert_eq!(dst.len(), 1);
  /// ```
  pub fn take_parts_into(&mut self, dst: &mut VecDeque<OutputPart>) -> usize {
    self.drain_parts(|part| dst.push_back(part))
  }

  /// Drains every buffered part into `f` and returns the total logical byte
  /// length.
  ///
  /// The internal parts vector is drained in place so its capacity is kept
  /// for the next step.
  pub fn drain_parts(&mut self, mut f: impl FnMut(OutputPart)) -> usize {
    self.flush_copy_buf();
    let mut len = 0_usize;
    for part in self.parts.drain(..) {
      len = len.saturating_add(part.len());
      f(part);
    }
    self.remaining = self.budget;
    len
  }
}
