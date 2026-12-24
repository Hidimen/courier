#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
  LocalClose,
  Timeout,
  TransportError,
}

/// The close mode requested for a datagram socket.
///
/// # Examples
///
/// ```rust
/// use protocol::datagram::close::CloseMode;
///
/// assert_eq!(CloseMode::Graceful.merge(CloseMode::Abort), CloseMode::Abort);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseMode {
  /// Sends pending datagrams, then closes the socket.
  Graceful,
  /// Drops pending datagrams and closes immediately.
  Abort,
}

impl CloseMode {
  /// Merges two close requests, keeping the stronger one.
  ///
  /// The precedence is `Abort` > `Graceful`.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::datagram::close::CloseMode;
  ///
  /// assert_eq!(
  ///   CloseMode::Graceful.merge(CloseMode::Graceful),
  ///   CloseMode::Graceful
  /// );
  /// ```
  pub fn merge(self, other: Self) -> Self {
    match (self, other) {
      (Self::Abort, _) | (_, Self::Abort) => Self::Abort,
      _ => Self::Graceful,
    }
  }
}
