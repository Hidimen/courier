//! Errors returned while building a [`Monitor`](crate::Monitor).

use thiserror::Error;

/// An error raised when a [`Monitor`](crate::Monitor) cannot be started.
///
/// # Examples
///
/// ```
/// use metrics::BuildError;
///
/// let error = BuildError::Spawn(std::io::Error::other("thread"));
/// assert!(error.to_string().contains("thread"));
/// ```
#[derive(Debug, Error)]
pub enum BuildError {
  /// The OS information the sampler reads cannot be initialized.
  #[error("cannot initialize system information: {0}")]
  System(#[from] sysinfo::Error),
  /// The sampling thread cannot be started.
  #[error("cannot spawn the metrics thread: {0}")]
  Spawn(#[from] std::io::Error),
}
