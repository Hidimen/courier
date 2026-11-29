/// Severity of a record sent to the host.
///
/// The discriminants are the numeric codes of the contract's
/// [`Log`](plugin_contract::logging::Log) callback, matching the host's own
/// `logger::Level` mapping, so a level crosses the boundary as `level as u32`.
///
/// # Examples
///
/// ```rust
/// use plugin_api::Level;
///
/// assert_eq!(Level::Info as u32, 2);
/// assert!(Level::Warn > Level::Info);
/// ```
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
  /// The finest-grained, most verbose level.
  Trace = 0,
  /// Diagnostic information useful for development.
  Debug = 1,
  /// General informational messages.
  Info = 2,
  /// Potential issues that do not stop the plugin.
  Warn = 3,
  /// Failures that should be investigated.
  Error = 4,
  /// Critical failures after which the plugin cannot continue.
  Fatal = 5,
}
