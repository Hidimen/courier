//! Types shared by every plugin and by the host.

use std::{fmt, slice, str};

/// Version of the plugin ABI.
///
/// The host accepts a plugin only when it reports exactly this value. The
/// contract is not kept backwards compatible: a mismatch means the plugin has
/// to be rebuilt.
pub const ABI_VERSION: u32 = 1;

/// Name of the symbol every plugin exposes to be discovered.
pub const ENTRY_SYMBOL: &[u8] = b"courier_plugin_entry\0";

/// A borrowed UTF-8 view valid for the duration of one call.
///
/// Ownership never moves with a `StrRef`: the sender keeps the buffer and the
/// receiver must copy the bytes it wants to keep.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StrRef {
  pub ptr: *const u8,
  pub len: usize,
}

impl StrRef {
  /// Borrows a static string.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::StrRef;
  ///
  /// let value = StrRef::from_static("hello");
  ///
  /// assert_eq!(unsafe { value.as_str() }, "hello");
  /// ```
  pub const fn from_static(value: &'static str) -> Self {
    Self { ptr: value.as_ptr(), len: value.len() }
  }

  /// Borrows a string for the duration of a call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::StrRef;
  ///
  /// let value = StrRef::from_str("hello");
  ///
  /// assert_eq!(unsafe { value.as_str() }, "hello");
  /// ```
  pub const fn from_str(value: &str) -> Self {
    Self { ptr: value.as_ptr(), len: value.len() }
  }

  /// Reads the borrowed text.
  ///
  /// Empty, null or non-UTF-8 values read as `""`.
  ///
  /// # Safety
  ///
  /// The bytes must come from the value the sender passed and must still be
  /// valid for the duration of the call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::StrRef;
  ///
  /// let value = StrRef::from_static("hello");
  ///
  /// assert_eq!(unsafe { value.as_str() }, "hello");
  /// ```
  pub unsafe fn as_str(&self) -> &str {
    // SAFETY: the caller guarantees the bytes are readable for this call.
    let Some(bytes) = (unsafe { self.as_bytes() }) else {
      return "";
    };

    str::from_utf8(bytes).unwrap_or_default()
  }

  unsafe fn as_bytes(&self) -> Option<&[u8]> {
    if self.ptr.is_null() || self.len == 0 {
      return None;
    }

    // SAFETY: the caller guarantees the bytes are readable for this call.
    Some(unsafe { slice::from_raw_parts(self.ptr, self.len) })
  }
}

/// A borrowed byte view valid for the duration of one call.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BytesRef {
  pub ptr: *const u8,
  pub len: usize,
}

impl BytesRef {
  /// Borrows bytes for the duration of a call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::BytesRef;
  ///
  /// let value = BytesRef::from_slice(b"ok");
  ///
  /// assert_eq!(unsafe { value.as_slice() }, b"ok");
  /// ```
  pub const fn from_slice(value: &[u8]) -> Self {
    Self { ptr: value.as_ptr(), len: value.len() }
  }

  /// Reads the borrowed bytes; null values read as empty.
  ///
  /// # Safety
  ///
  /// The bytes must come from the value the sender passed and must still be
  /// valid for the duration of the call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::ptr;
  ///
  /// use plugin_contract::BytesRef;
  ///
  /// let empty = BytesRef { ptr: ptr::null(), len: 0 };
  ///
  /// assert_eq!(unsafe { empty.as_slice() }, b"");
  /// ```
  pub unsafe fn as_slice(&self) -> &[u8] {
    if self.ptr.is_null() || self.len == 0 {
      return &[];
    }

    // SAFETY: the caller guarantees the bytes are readable for this call.
    unsafe { slice::from_raw_parts(self.ptr, self.len) }
  }
}

/// Reports how a call across the plugin boundary ended.
///
/// # Examples
///
/// ```rust
/// use plugin_contract::Status;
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
}

impl fmt::Display for Status {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Ok => write!(formatter, "ok"),
      Self::Failed => write!(formatter, "failed"),
      Self::Unsupported => write!(formatter, "unsupported"),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_empty_reference_reads_as_empty() {
    let text = StrRef { ptr: std::ptr::null(), len: 0 };
    let bytes = BytesRef { ptr: std::ptr::null(), len: 0 };

    // SAFETY: a null view is handled before any read.
    unsafe {
      assert_eq!(text.as_str(), "");
      assert_eq!(bytes.as_slice(), b"");
    }
  }

  #[test]
  fn borrowed_views_read_the_source() {
    let text = StrRef::from_static("hello");
    let bytes = BytesRef::from_slice(b"ok");

    // SAFETY: both views borrow live locals.
    unsafe {
      assert_eq!(text.as_str(), "hello");
      assert_eq!(bytes.as_slice(), b"ok");
    }
  }

  #[test]
  fn a_non_utf8_view_reads_as_empty() {
    let bytes = [0xffu8, 0xfe];
    let text = StrRef { ptr: bytes.as_ptr(), len: bytes.len() };

    // SAFETY: the slice is live.
    assert_eq!(unsafe { text.as_str() }, "");
  }

  #[test]
  fn status_values_are_part_of_the_contract() {
    assert_eq!(Status::Ok as u32, 0);
    assert_eq!(Status::Failed as u32, 1);
    assert_eq!(Status::Unsupported as u32, 2);
  }
}
