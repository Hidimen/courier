//! Version, entry symbol and call status shared by every module.

use std::fmt;

/// Version of the extension ABI.
///
/// The host accepts a plugin only when it reports exactly this value. The
/// constant is kept fixed during development and is not incremented for every
/// layout change; every extension is rebuilt together instead.
///
/// **Note**: a frozen version cannot detect layout drift, so every interface
/// and the plugin vtable carry a separately computed signature. See
/// [`signature_hash`].
pub const ABI_VERSION: u32 = 1;

/// Computes the signature of an interface or of a plugin table.
///
/// The value is derived from the source tokens of the declaration, so any
/// change to a method name, parameter type, return type or the set of methods
/// produces a different signature. Both sides of the boundary compute it from
/// the same declaration, which lets the resolver reject a provider that was
/// built against a drifted layout even though [`ABI_VERSION`] still matches.
///
/// # Examples
///
/// ```rust
/// use abi::signature_hash;
///
/// let before = signature_hash(&["Echo", "fn echo(&self, message: &str) -> String"]);
/// let after = signature_hash(&["Echo", "fn echo(&self, message: &[u8]) -> String"]);
///
/// assert_ne!(before, after);
/// ```
///
/// **Note**: the hash is a change detector, not a security primitive. A
/// collision is possible in principle; the id check and the version check
/// narrow it further.
pub const fn signature_hash(parts: &[&str]) -> u64 {
  let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
  let mut part = 0;

  while part < parts.len() {
    let bytes = parts[part].as_bytes();
    let mut index = 0;

    while index < bytes.len() {
      hash ^= bytes[index] as u64;
      hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
      index += 1;
    }

    // Separates parts so that `["ab", "c"]` and `["a", "bc"]` differ.
    hash ^= 0xff;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    part += 1;
  }

  hash
}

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

impl Status {
  /// Converts a raw discriminant, rejecting values outside the contract.
  ///
  /// [`Abi::from_raw`](crate::Abi::from_raw) has to return a value, so it maps
  /// an unknown discriminant to [`Failed`](Self::Failed). Callers that must not
  /// hide a broken peer use this instead and decide what to do.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::Status;
  ///
  /// assert_eq!(Status::try_from_raw(3), Some(Status::Panicked));
  /// assert_eq!(Status::try_from_raw(99), None);
  /// ```
  pub const fn try_from_raw(raw: u32) -> Option<Self> {
    match raw {
      0 => Some(Self::Ok),
      1 => Some(Self::Failed),
      2 => Some(Self::Unsupported),
      3 => Some(Self::Panicked),
      _ => None,
    }
  }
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

  #[test]
  fn signatures_change_with_the_declaration() {
    let base = signature_hash(&["Echo", "fn echo(&self, message: &str)"]);

    assert_eq!(
      base,
      signature_hash(&["Echo", "fn echo(&self, message: &str)"])
    );
    assert_ne!(base, signature_hash(&["Echo"]));
    assert_ne!(
      base,
      signature_hash(&["Echo", "fn echo(&self, message: &[u8])"])
    );
  }

  #[test]
  fn signatures_of_part_lists_do_not_collide() {
    assert_ne!(signature_hash(&["ab", "c"]), signature_hash(&["a", "bc"]));
    assert_ne!(signature_hash(&[]), signature_hash(&[""]));
  }
}
