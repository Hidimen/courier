//! Read access to the host metrics monitor.

use host_abi::{Metrics, MetricsSnapshot};

/// Reports why a metrics snapshot could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricsError {
  /// The host did not register the `courier:metrics` interface.
  Unavailable,
  /// The host registered it but the monitor is disabled.
  Disabled,
}

impl std::fmt::Display for MetricsError {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Unavailable => {
        write!(formatter, "the metrics interface is unavailable")
      },
      Self::Disabled => write!(formatter, "the metrics monitor is disabled"),
    }
  }
}

impl std::error::Error for MetricsError {}

/// Returns the most recent metrics sample.
///
/// The interface is resolved on every call until it succeeds, so a plugin that
/// asks before the host registered it can ask again later.
///
/// # Errors
///
/// Returns [`MetricsError::Unavailable`] when the host does not expose the
/// interface and [`MetricsError::Disabled`] when the monitor is disabled.
///
/// # Examples
///
/// ```rust
/// use plugin_api::metrics::{self, MetricsError};
///
/// assert_eq!(metrics::snapshot(), Err(MetricsError::Unavailable));
/// ```
pub fn snapshot() -> Result<MetricsSnapshot, MetricsError> {
  let client = crate::host::metrics().ok_or(MetricsError::Unavailable)?;

  client.snapshot().ok_or(MetricsError::Disabled)
}
