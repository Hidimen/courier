use std::{future::Future, pin::Pin};

/// Spawns detached tasks on behalf of a protocol.
///
/// The protocol crate stays independent of any async runtime; the driver
/// provides an implementation backed by its runtime.
///
/// # Examples
///
/// ```rust
/// use std::{future::Future, pin::Pin};
///
/// use protocol::{NoopSpawner, Spawner};
///
/// let spawner = NoopSpawner;
/// spawner.spawn(Box::pin(async {}));
/// ```
pub trait Spawner: Send + Sync {
  /// Spawns `future` as a detached task.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::{NoopSpawner, Spawner};
  ///
  /// NoopSpawner.spawn(Box::pin(async {}));
  /// ```
  fn spawn(&self, future: Pin<Box<dyn Future<Output = ()> + Send + 'static>>);
}

/// A spawner that drops every future it is given.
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
  fn spawn(&self, _: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {}
}
