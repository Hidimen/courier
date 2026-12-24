use std::{collections::VecDeque, fmt, mem::take};

use bytes::BytesMut;

use crate::Payload;

/// The error returned when an atomic write does not fit in the remaining
/// budget.
///
/// # Examples
///
/// ```rust
/// use protocol::stream::Output;
///
/// let mut output = Output::new(0);
/// assert!(output.write_all(b"hello").is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFull;

impl fmt::Display for OutputFull {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("output budget exceeded")
  }
}

impl std::error::Error for OutputFull {}

/// A buffer that collects the bytes a stream protocol wants to send.
///
/// # Examples
///
/// ```rust
/// use protocol::stream::Output;
///
/// let mut output = Output::new(1024);
/// output.write_all(b"hello").unwrap();
/// let (parts, len) = output.take_bytes();
/// assert_eq!(len, 5);
/// assert_eq!(parts.len(), 1);
/// ```
pub struct Output {
  parts: Vec<Payload>,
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
  /// use protocol::stream::Output;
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
  /// use protocol::stream::Output;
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
  /// use protocol::stream::Output;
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
  /// use protocol::stream::Output;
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
  /// use protocol::{Payload, stream::Output};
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
    self.parts.push(bytes.split_to(written));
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
  /// use protocol::{Payload, stream::Output};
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
        self.parts.push(bytes);
      }
      self.remaining -= len;
      Ok(())
    }
  }

  fn flush_copy_buf(&mut self) {
    if !self.copy_buf.is_empty() {
      self.parts.push(Payload::from(self.copy_buf.split().freeze()));
    }
  }

  /// Takes every buffered payload together with the total byte length.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{Payload, stream::Output};
  ///
  /// let mut output = Output::new(1024);
  /// output.write_bytes_all(Payload::from_static(b"hello")).unwrap();
  ///
  /// let (parts, len) = output.take_bytes();
  /// assert_eq!(len, 5);
  /// assert_eq!(parts.iter().map(|part| part.len()).sum::<usize>(), 5);
  /// ```
  pub fn take_bytes(&mut self) -> (Vec<Payload>, usize) {
    self.flush_copy_buf();
    let len = self.budget - self.remaining;
    self.remaining = self.budget;
    (take(&mut self.parts), len)
  }

  /// Moves every buffered payload into `dst` and returns the total byte
  /// length.
  ///
  /// Unlike [`take_bytes`](Self::take_bytes), the internal payload vector is
  /// drained in place so its capacity is kept for the next step.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::collections::VecDeque;
  ///
  /// use protocol::{Payload, stream::Output};
  ///
  /// let mut output = Output::new(1024);
  /// output.write_bytes_all(Payload::from_static(b"hello")).unwrap();
  ///
  /// let mut dst = VecDeque::new();
  /// let len = output.take_bytes_into(&mut dst);
  /// assert_eq!(len, 5);
  /// assert_eq!(dst.len(), 1);
  /// ```
  pub fn take_bytes_into(&mut self, dst: &mut VecDeque<Payload>) -> usize {
    self.flush_copy_buf();
    let len = self.budget - self.remaining;
    self.remaining = self.budget;
    dst.extend(self.parts.drain(..));
    len
  }
}

#[cfg(test)]
mod tests {
  use std::collections::VecDeque;

  use super::Output;
  use crate::Payload;

  #[test]
  fn write_bytes_never_emits_empty_payloads() {
    let mut output = Output::new(1024);
    output.write_bytes_all(Payload::from_static(b"hello")).unwrap();

    let (parts, len) = output.take_bytes();
    assert_eq!(len, 5);
    assert!(parts.iter().all(|part| !part.is_empty()));
  }

  #[test]
  fn write_bytes_still_flushes_bytes_from_write() {
    let mut output = Output::new(1024);
    assert_eq!(output.write(b"abc"), 3);
    output.write_bytes_all(Payload::from_static(b"def")).unwrap();

    let (parts, len) = output.take_bytes();
    assert_eq!(len, 6);
    assert_eq!(
      parts.iter().flat_map(|part| part.iter().copied()).collect::<Vec<_>>(),
      b"abcdef"
    );
  }

  #[test]
  fn write_bytes_stops_at_the_remaining_budget() {
    let mut output = Output::new(4);
    let mut bytes = Payload::from_static(b"hello");

    assert_eq!(output.write_bytes(&mut bytes), 4);
    assert_eq!(&bytes[..], b"o");
    assert_eq!(output.remaining(), 0);
    assert_eq!(output.write_bytes(&mut bytes), 0);
    assert_eq!(&bytes[..], b"o");

    let (parts, len) = output.take_bytes();
    assert_eq!(len, 4);
    assert_eq!(
      parts.iter().flat_map(|part| part.iter().copied()).collect::<Vec<_>>(),
      b"hell"
    );
  }

  #[test]
  fn write_bytes_all_is_atomic() {
    let mut output = Output::new(4);
    let mut bytes = Payload::from_static(b"hello");

    let returned = output.write_bytes_all(bytes.clone()).unwrap_err();
    assert_eq!(returned, bytes);
    assert_eq!(output.remaining(), 4);

    assert_eq!(output.write_bytes(&mut bytes), 4);
    let tail = bytes;
    assert_eq!(
      output.write_bytes_all(tail).unwrap_err(),
      Payload::from_static(b"o")
    );
    assert_eq!(output.remaining(), 0);
  }

  #[test]
  fn write_stops_at_the_remaining_budget() {
    let mut output = Output::new(4);
    assert_eq!(output.write(b"hello"), 4);
    assert_eq!(output.remaining(), 0);
    assert_eq!(output.write(b"more"), 0);
  }

  #[test]
  fn write_all_is_atomic() {
    let mut output = Output::new(4);
    assert!(output.write_all(b"hello").is_err());
    assert_eq!(output.remaining(), 4);
    assert!(output.write_all(b"hey").is_ok());
    assert_eq!(output.remaining(), 1);
  }

  #[test]
  fn take_bytes_into_reuses_parts_capacity() {
    let mut output = Output::new(1024);
    output.write_bytes_all(Payload::from_static(b"hello")).unwrap();

    let capacity = output.parts.capacity();
    assert!(capacity > 0);

    let mut dst = VecDeque::new();
    let len = output.take_bytes_into(&mut dst);
    assert_eq!(len, 5);
    assert_eq!(output.parts.capacity(), capacity);
    assert_eq!(dst.len(), 1);

    dst.clear();
    output.write_bytes_all(Payload::from_static(b"world")).unwrap();
    assert_eq!(output.parts.capacity(), capacity);
    let len = output.take_bytes_into(&mut dst);
    assert_eq!(len, 5);
    assert_eq!(&dst[0][..], b"world");
  }

  #[test]
  fn take_bytes_into_flushes_copy_buf() {
    let mut output = Output::new(1024);
    assert_eq!(output.write(b"abc"), 3);

    let mut dst = VecDeque::new();
    let len = output.take_bytes_into(&mut dst);
    assert_eq!(len, 3);
    assert_eq!(
      dst.iter().flat_map(|part| part.iter().copied()).collect::<Vec<_>>(),
      b"abc"
    );
  }
}
