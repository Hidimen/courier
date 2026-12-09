//! Plugin-facing API for the Echo builtin.
//!
//! The generated client and the resolver are hidden here; plugin code only
//! calls [`echo`].

use std::{fmt, sync::OnceLock};

use echo_api::{Echo, EchoClient};
use plugin_api::__private::resolve;

/// Reports why the Echo interface could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EchoError {
  /// The host did not expose the Echo interface.
  Unavailable,
}

impl fmt::Display for EchoError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Unavailable => {
        write!(formatter, "the Echo interface is unavailable")
      },
    }
  }
}

impl std::error::Error for EchoError {}

fn client() -> Result<&'static EchoClient, EchoError> {
  static CLIENT: OnceLock<Option<EchoClient>> = OnceLock::new();

  CLIENT
    .get_or_init(|| resolve::<EchoClient>().ok())
    .as_ref()
    .ok_or(EchoError::Unavailable)
}

/// Echoes `message` through the builtin.
///
/// # Errors
///
/// Returns [`EchoError::Unavailable`] when the host does not expose Echo.
///
/// # Examples
///
/// ```rust
/// use echo_plugin::EchoError;
///
/// assert_eq!(echo_plugin::echo("hi"), Err(EchoError::Unavailable));
/// ```
pub fn echo(message: &str) -> Result<String, EchoError> {
  Ok(client()?.echo(message))
}

/// Appends `suffix` to every subsequent Echo response.
///
/// # Errors
///
/// Returns [`EchoError::Unavailable`] when the host does not expose Echo.
///
/// # Examples
///
/// ```rust
/// use echo_plugin::EchoError;
///
/// assert_eq!(echo_plugin::append("!"), Err(EchoError::Unavailable));
/// ```
pub fn append(suffix: &str) -> Result<(), EchoError> {
  client()?.append(suffix);

  Ok(())
}
