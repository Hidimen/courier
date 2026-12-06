use std::error::Error;

#[derive(Debug, thiserror::Error)]
#[error("Listener error: {0}")]
pub struct ListenerError(Box<dyn Error + Send + Sync + 'static>);

impl ListenerError {
  pub fn new<E>(error: E) -> Self
  where
    E: Error + Send + Sync + 'static,
  {
    Self(Box::new(error))
  }

  pub fn message<S: Into<String>>(msg: S) -> Self {
    Self(msg.into().into())
  }
}

/// Reports why an event could not be handed to the dispatcher.
///
/// [`Dispatcher::emit`](crate::Dispatcher::emit) returns this instead of
/// dropping the event silently, so a producer can count, log or retry the
/// loss.
///
/// # Examples
///
/// ```rust
/// use event::EmitError;
///
/// assert_eq!(EmitError::Full.to_string(), "event queue is full");
/// assert_eq!(EmitError::Closed.to_string(), "event dispatcher is closed");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EmitError {
  /// The queue is full and the event was dropped.
  #[error("event queue is full")]
  Full,
  /// The dispatcher has stopped and the event was dropped.
  #[error("event dispatcher is closed")]
  Closed,
}
