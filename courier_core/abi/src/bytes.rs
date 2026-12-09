//! Borrowed byte views transferred across the ABI.

use std::slice;

/// A borrowed byte view valid for the duration of one call.
///
/// # Examples
///
/// ```rust
/// use abi::BytesRef;
///
/// let value = BytesRef::from_slice(b"ok");
///
/// assert_eq!(unsafe { value.as_slice() }, b"ok");
/// ```
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BytesRef {
  pub ptr: *const u8,
  pub len: usize,
}

// SAFETY: a `BytesRef` is equivalent to `&[u8]`: it points to immutable bytes
// kept alive by the producer for the duration of the call.
unsafe impl Send for BytesRef {}
unsafe impl Sync for BytesRef {}

impl BytesRef {
  /// Borrows bytes for the duration of a call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::BytesRef;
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
  /// use abi::BytesRef;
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_empty_reference_reads_as_empty() {
    let bytes = BytesRef { ptr: std::ptr::null(), len: 0 };

    // SAFETY: a null view is handled before any read.
    assert_eq!(unsafe { bytes.as_slice() }, b"");
  }

  #[test]
  fn borrowed_views_read_the_source() {
    let bytes = BytesRef::from_slice(b"ok");

    // SAFETY: the view borrows a live literal.
    assert_eq!(unsafe { bytes.as_slice() }, b"ok");
  }
}
