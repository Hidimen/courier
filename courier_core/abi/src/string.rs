//! Borrowed string views transferred across the ABI.

use std::{slice, str};

/// A borrowed UTF-8 view valid for the duration of one call.
///
/// Ownership never moves with a `StrRef`: the sender keeps the buffer and the
/// receiver must copy the bytes it wants to keep.
///
/// # Examples
///
/// ```rust
/// use abi::StrRef;
///
/// let value = StrRef::from_static("hello");
///
/// assert_eq!(unsafe { value.as_str() }, "hello");
/// ```
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StrRef {
  pub ptr: *const u8,
  pub len: usize,
}

// SAFETY: a `StrRef` is equivalent to `&str`: it points to immutable bytes
// kept alive by the producer for the duration of the call.
unsafe impl Send for StrRef {}
unsafe impl Sync for StrRef {}

impl StrRef {
  /// Borrows a static string.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::StrRef;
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
  /// use abi::StrRef;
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
  /// use abi::StrRef;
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_empty_reference_reads_as_empty() {
    let text = StrRef { ptr: std::ptr::null(), len: 0 };

    // SAFETY: a null view is handled before any read.
    assert_eq!(unsafe { text.as_str() }, "");
  }

  #[test]
  fn borrowed_views_read_the_source() {
    let text = StrRef::from_static("hello");

    // SAFETY: the view borrows a live literal.
    assert_eq!(unsafe { text.as_str() }, "hello");
  }

  #[test]
  fn a_non_utf8_view_reads_as_empty() {
    let bytes = [0xffu8, 0xfe];
    let text = StrRef { ptr: bytes.as_ptr(), len: bytes.len() };

    // SAFETY: the slice is live.
    assert_eq!(unsafe { text.as_str() }, "");
  }
}
