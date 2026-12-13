use marquage::{Generate, Parse};

/// Configuration of the metrics [`Monitor`](crate::Monitor).
///
/// # Examples
///
/// ```
/// use metrics::Config;
///
/// let config = Config::default();
/// assert!(config.enabled);
/// assert_eq!(config.interval().as_millis(), 1000);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Parse, Generate)]
pub struct Config {
  /// Whether a monitor is started for the server instance.
  #[marquage(default = true)]
  pub enabled: bool,
  /// Delay between two consecutive samples, in milliseconds.
  ///
  /// The monitor raises this value to the platform minimum when it is too
  /// small; see [`Monitor::interval`](crate::Monitor::interval).
  #[marquage(default = 1000)]
  pub interval: u64,
}

impl Default for Config {
  fn default() -> Self {
    Self { enabled: true, interval: 1000 }
  }
}
