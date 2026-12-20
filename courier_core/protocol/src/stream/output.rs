use std::{collections::VecDeque, mem::take, time::Instant};

use bytes::BytesMut;

use crate::{
  Payload, TimerId,
  stream::{
    close::CloseMode,
    effect::{EffectBuf, TimerOp},
  },
};

pub struct Output {
  parts: Vec<Payload>,
  copy_buf: BytesMut,
  effects: EffectBuf,
  budget: usize,
  remaining: usize,
}

impl Output {
  pub fn new(budget: usize) -> Self {
    Self {
      parts: Vec::new(),
      copy_buf: BytesMut::new(),
      effects: EffectBuf::new(),
      budget,
      remaining: budget,
    }
  }

  /// Returns the number of bytes still available in the current step.
  pub fn remaining(&self) -> usize {
    self.remaining
  }

  pub fn write(&mut self, src: &[u8]) -> usize {
    let n = src.len().min(self.remaining);
    self.copy_buf.extend_from_slice(&src[..n]);
    self.remaining -= n;
    n
  }

  /// Writes a whole [`Payload`] into this output.
  ///
  /// The write is atomic: the payload is accepted in full, or it is
  /// returned unchanged when it does not fit in the remaining budget.
  ///
  /// # Errors
  ///
  /// Returns the payload back when `payload.len()` is greater than the
  /// remaining budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{Payload, stream::Output};
  ///
  /// let mut output = Output::new(1024);
  /// output.write_bytes(Payload::from_static(b"hello")).unwrap();
  /// ```
  pub fn write_bytes(&mut self, bytes: Payload) -> Result<(), Payload> {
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
  /// output.write_bytes(Payload::from_static(b"hello")).unwrap();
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
  /// output.write_bytes(Payload::from_static(b"hello")).unwrap();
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

  pub fn flush(&mut self) {
    self.effects.flush();
  }

  pub fn pause_read(&mut self) {
    self.effects.pause_read();
  }

  pub fn resume_read(&mut self) {
    self.effects.resume_read();
  }

  pub fn close(&mut self, mode: CloseMode) {
    self.effects.close(mode);
  }

  pub fn arm_timer(&mut self, id: TimerId, at: Instant) {
    self.effects.arm_timer(id, at);
  }

  pub fn cancel_timer(&mut self, id: TimerId) {
    self.effects.cancel_timer(id);
  }

  pub fn take_timer_effect(&mut self) -> Vec<(TimerId, TimerOp)> {
    self.effects.take_timer_effect()
  }

  /// Returns `true` when at least one effect has been buffered.
  pub fn has_effects(&self) -> bool {
    self.effects.has_effects()
  }

  pub fn take_flush_effect(&mut self) -> bool {
    self.effects.take_flush_effect()
  }

  pub fn take_reader_effect(&mut self) -> Option<bool> {
    self.effects.take_reader_effect()
  }

  pub fn take_close_effect(&mut self) -> Option<CloseMode> {
    self.effects.take_close_effect()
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
    output.write_bytes(Payload::from_static(b"hello")).unwrap();

    let (parts, len) = output.take_bytes();
    assert_eq!(len, 5);
    assert!(parts.iter().all(|part| !part.is_empty()));
  }

  #[test]
  fn write_bytes_still_flushes_bytes_from_write() {
    let mut output = Output::new(1024);
    output.write(b"abc");
    output.write_bytes(Payload::from_static(b"def")).unwrap();

    let (parts, len) = output.take_bytes();
    assert_eq!(len, 6);
    assert_eq!(
      parts.iter().flat_map(|part| part.iter().copied()).collect::<Vec<_>>(),
      b"abcdef"
    );
  }

  #[test]
  fn take_bytes_into_reuses_parts_capacity() {
    let mut output = Output::new(1024);
    output.write_bytes(Payload::from_static(b"hello")).unwrap();

    let capacity = output.parts.capacity();
    assert!(capacity > 0);

    let mut dst = VecDeque::new();
    let len = output.take_bytes_into(&mut dst);
    assert_eq!(len, 5);
    assert_eq!(output.parts.capacity(), capacity);
    assert_eq!(dst.len(), 1);

    dst.clear();
    output.write_bytes(Payload::from_static(b"world")).unwrap();
    assert_eq!(output.parts.capacity(), capacity);
    let len = output.take_bytes_into(&mut dst);
    assert_eq!(len, 5);
    assert_eq!(&dst[0][..], b"world");
  }

  #[test]
  fn take_bytes_into_flushes_copy_buf() {
    let mut output = Output::new(1024);
    output.write(b"abc");

    let mut dst = VecDeque::new();
    let len = output.take_bytes_into(&mut dst);
    assert_eq!(len, 3);
    assert_eq!(
      dst.iter().flat_map(|part| part.iter().copied()).collect::<Vec<_>>(),
      b"abc"
    );
  }
}
