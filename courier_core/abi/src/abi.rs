//! Version, entry symbol and call status shared by every module.

use std::fmt;

/// Version of the extension ABI.
///
/// The host accepts a plugin only when it reports exactly this value. The
/// constant is kept fixed during development and is not incremented for every
/// layout change; every extension is rebuilt together instead.
pub const ABI_VERSION: u32 = 1;

/// Name of the symbol every plugin exposes to be discovered.
pub const ENTRY_SYMBOL: &[u8] = b"courier_plugin_entry\0";

/// Reports how a call across the extension boundary ended.
///
/// # Examples
///
/// ```rust
/// use abi::Status;
///
/// assert_eq!(Status::Ok as u32, 0);
/// ```
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
  /// The call completed.
  Ok = 0,
  /// The call ran but did not complete its work.
  Failed = 1,
  /// The receiver does not support this call.
  Unsupported = 2,
  /// The trampoline caught a panic.
  Panicked = 3,
}

impl fmt::Display for Status {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Ok => write!(formatter, "ok"),
      Self::Failed => write!(formatter, "failed"),
      Self::Unsupported => write!(formatter, "unsupported"),
      Self::Panicked => write!(formatter, "panicked"),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn status_values_are_part_of_the_contract() {
    assert_eq!(Status::Ok as u32, 0);
    assert_eq!(Status::Failed as u32, 1);
    assert_eq!(Status::Unsupported as u32, 2);
    assert_eq!(Status::Panicked as u32, 3);
  }
}
