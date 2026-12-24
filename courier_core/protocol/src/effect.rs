//! Side effects requested by a protocol.
//!
//! A protocol records effects into an ordered log while it steps or polls.
//! The driver drains the log after each step and applies the effects in the
//! order they were recorded.

use std::time::Instant;

use crate::{TimerId, spawn::Task};

/// A side effect requested by a protocol.
///
/// `M` is the transport's close mode, so each transport only exposes the close
/// variants it actually supports.
#[derive(Debug)]
pub enum Effect<M> {
  /// Flushes buffered output to the transport.
  Flush,
  /// Pauses (`true`) or resumes (`false`) reading from the transport.
  SetReadPaused(bool),
  /// Requests closing the connection or socket.
  Close(M),
  /// Arms the timer `id` to fire at the given instant.
  ArmTimer(TimerId, Instant),
  /// Cancels the timer `id`.
  CancelTimer(TimerId),
  /// Spawns a detached task on the driver's runtime.
  Spawn(Task),
}

/// An ordered log of [`Effect`] values requested by a protocol.
///
/// # Examples
///
/// ```rust
/// use protocol::effect::{Effect, Effects};
///
/// let mut effects = Effects::<()>::new();
/// effects.flush();
/// effects.pause_read();
///
/// let log: Vec<_> = effects.drain().collect();
/// assert!(matches!(log[0], Effect::Flush));
/// assert!(matches!(log[1], Effect::SetReadPaused(true)));
/// assert!(effects.is_empty());
/// ```
#[derive(Debug)]
pub struct Effects<M> {
  log: Vec<Effect<M>>,
}

impl<M> Default for Effects<M> {
  fn default() -> Self {
    Self::new()
  }
}

impl<M> Effects<M> {
  /// Creates an empty effect log.
  pub fn new() -> Self {
    Self { log: Vec::new() }
  }

  /// Returns `true` when no effect has been recorded.
  pub fn is_empty(&self) -> bool {
    self.log.is_empty()
  }

  /// Records a raw effect at the end of the log.
  pub fn push(&mut self, effect: Effect<M>) {
    self.log.push(effect);
  }

  /// Drains the log in order, keeping its capacity for reuse.
  pub fn drain(&mut self) -> std::vec::Drain<'_, Effect<M>> {
    self.log.drain(..)
  }

  /// Requests flushing buffered output to the transport.
  pub fn flush(&mut self) {
    self.push(Effect::Flush);
  }

  /// Requests pausing reads from the transport.
  pub fn pause_read(&mut self) {
    self.push(Effect::SetReadPaused(true));
  }

  /// Requests resuming reads from the transport.
  pub fn resume_read(&mut self) {
    self.push(Effect::SetReadPaused(false));
  }

  /// Requests closing the connection or socket with `mode`.
  pub fn close(&mut self, mode: M) {
    self.push(Effect::Close(mode));
  }

  /// Requests arming timer `id` to fire at `at`.
  pub fn arm_timer(&mut self, id: TimerId, at: Instant) {
    self.push(Effect::ArmTimer(id, at));
  }

  /// Requests cancelling timer `id`.
  pub fn cancel_timer(&mut self, id: TimerId) {
    self.push(Effect::CancelTimer(id));
  }

  /// Requests spawning a detached task.
  pub fn spawn(
    &mut self, future: impl std::future::Future<Output = ()> + Send + 'static,
  ) {
    self.push(Effect::Spawn(Task::new(future)));
  }
}
