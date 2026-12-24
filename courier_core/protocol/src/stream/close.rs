#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
  PeerClose,
  PeerReset,
  LocalClose,
  Timeout,
  TransportError,
}

/// The close mode requested for a stream connection.
///
/// # Examples
///
/// ```rust
/// use protocol::stream::close::CloseMode;
///
/// assert_eq!(
///   CloseMode::Half.merge(CloseMode::Graceful),
///   CloseMode::Graceful
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseMode {
  /// Flushes pending output, then shuts down the write side.
  Graceful,
  /// Shuts down the write side while the read side keeps running.
  Half,
  /// Drops pending output and closes immediately.
  Abort,
}

impl CloseMode {
  /// Merges two close requests, keeping the stronger one.
  ///
  /// The precedence is `Abort` > `Graceful` > `Half`.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::close::CloseMode;
  ///
  /// assert_eq!(CloseMode::Half.merge(CloseMode::Abort), CloseMode::Abort);
  /// ```
  pub fn merge(self, other: Self) -> Self {
    match (self, other) {
      (Self::Abort, _) | (_, Self::Abort) => Self::Abort,
      (Self::Graceful, _) | (_, Self::Graceful) => Self::Graceful,
      _ => Self::Half,
    }
  }
}
