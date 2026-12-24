use std::{
  fmt::{self, Debug},
  future::Future,
  pin::Pin,
};

/// A detached task spawned on behalf of a protocol.
///
/// A task wraps a type-erased future whose output is discarded. It is recorded
/// as [`Effect::Spawn`](crate::effect::Effect::Spawn) and handed to the
/// driver's [`Spawner`] when the effect log is drained.
///
/// # Examples
///
/// ```rust
/// use protocol::spawn::Task;
///
/// let task = Task::new(async {});
/// let _future = task.into_future();
/// ```
pub struct Task(Pin<Box<dyn Future<Output = ()> + Send + 'static>>);

impl Debug for Task {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_tuple("Task").field(&format_args!("Future")).finish()
  }
}

impl Task {
  /// Wraps `future` into a detached task.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::spawn::Task;
  ///
  /// let _task = Task::new(async {});
  /// ```
  pub fn new(future: impl Future<Output = ()> + Send + 'static) -> Self {
    Self(Box::pin(future))
  }

  /// Consumes the task and returns the pinned future it wraps.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::spawn::Task;
  ///
  /// let task = Task::new(async {});
  /// let _future = task.into_future();
  /// ```
  pub fn into_future(
    self,
  ) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
    self.0
  }
}

/// Spawns detached tasks on behalf of a protocol.
///
/// The protocol crate stays independent of any async runtime; the driver
/// provides an implementation backed by its runtime.
///
/// # Examples
///
/// ```rust
/// use protocol::{NoopSpawner, Spawner, spawn::Task};
///
/// let spawner = NoopSpawner;
/// spawner.spawn(Task::new(async {}));
/// ```
pub trait Spawner: Send + Sync {
  /// Spawns `task` as a detached task.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{NoopSpawner, Spawner, spawn::Task};
  ///
  /// NoopSpawner.spawn(Task::new(async {}));
  /// ```
  fn spawn(&self, task: Task);
}

/// A spawner that drops every task it is given.
///
/// It is useful in doctests and in unit tests that do not need task
/// scheduling.
///
/// # Examples
///
/// ```rust
/// use protocol::NoopSpawner;
///
/// let _ = NoopSpawner;
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopSpawner;

impl Spawner for NoopSpawner {
  fn spawn(&self, _: Task) {}
}
