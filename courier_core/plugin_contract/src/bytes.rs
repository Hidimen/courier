//! Byte buffers transferred across the plugin boundary.

use std::{fmt, mem::ManuallyDrop, slice};

/// A byte buffer whose ownership moves across the plugin boundary.
///
/// The producer allocates the buffer, fills this value and hands it over. The
/// consumer then owns the buffer and releases it exactly once, either by
/// dropping the value or by taking it over with [`into_vec`](Self::into_vec).
/// Neither step copies the bytes.
///
/// # Allocator contract
///
/// The buffer is released by whichever side drops the value, using that side's
/// global allocator. The host and every plugin must therefore share one
/// allocator. The default process-wide [`System`](std::alloc::System)
/// allocator satisfies the contract; a plugin that installs its own
/// `#[global_allocator]` breaks it.
///
/// # Examples
///
/// ```rust
/// use plugin_contract::OwnedBytes;
///
/// let owned = OwnedBytes::from(vec![1, 2, 3]);
///
/// assert_eq!(owned.as_slice(), &[1, 2, 3]);
/// assert_eq!(owned.into_vec(), vec![1, 2, 3]);
/// ```
#[repr(C)]
pub struct OwnedBytes {
  /// Start of the buffer the producer allocated.
  ptr: *mut u8,
  /// Number of initialized bytes.
  len: usize,
  /// Capacity of the allocation, in bytes.
  cap: usize,
}

impl OwnedBytes {
  /// Borrows the bytes without taking ownership.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedBytes;
  ///
  /// let owned = OwnedBytes::from(vec![1, 2, 3]);
  ///
  /// assert_eq!(owned.as_slice(), &[1, 2, 3]);
  /// ```
  pub fn as_slice(&self) -> &[u8] {
    let Some(bytes) = self.bytes() else {
      return &[];
    };

    bytes
  }

  /// Takes the bytes, moving the buffer into a [`Vec`].
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedBytes;
  ///
  /// let owned = OwnedBytes::from(vec![1, 2, 3]);
  ///
  /// assert_eq!(owned.into_vec(), vec![1, 2, 3]);
  /// ```
  pub fn into_vec(self) -> Vec<u8> {
    let this = ManuallyDrop::new(self);
    if !this.is_allocated() {
      return Vec::new();
    }

    // SAFETY: `this` was built from a `Vec` by a safe constructor, so the
    // metadata describes that allocation exactly; taking it over here
    // transfers its ownership without copying.
    unsafe { Vec::from_raw_parts(this.ptr, this.len, this.cap) }
  }

  /// Returns the number of bytes.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedBytes;
  ///
  /// assert_eq!(OwnedBytes::from(vec![1, 2, 3]).len(), 3);
  /// ```
  pub fn len(&self) -> usize {
    self.len
  }

  /// Returns `true` when the buffer has no bytes.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedBytes;
  ///
  /// assert!(OwnedBytes::from(Vec::new()).is_empty());
  /// ```
  pub fn is_empty(&self) -> bool {
    self.len == 0
  }

  fn bytes(&self) -> Option<&[u8]> {
    if !self.is_allocated() {
      return None;
    }

    // SAFETY: `is_allocated` guarantees a non-null buffer with `len` readable
    // bytes, produced from a `Vec` by a safe constructor.
    Some(unsafe { slice::from_raw_parts(self.ptr.cast_const(), self.len) })
  }

  /// Reports whether the stored metadata describes a freeable allocation.
  ///
  /// Values received from a misbehaving plugin may carry inconsistent
  /// metadata; such a value is treated as empty instead of being freed, which
  /// keeps the boundary free of undefined behavior.
  fn is_allocated(&self) -> bool {
    !self.ptr.is_null() && self.cap > 0 && self.len <= self.cap
  }
}

impl From<Vec<u8>> for OwnedBytes {
  fn from(value: Vec<u8>) -> Self {
    let mut bytes = ManuallyDrop::new(value);

    Self { ptr: bytes.as_mut_ptr(), len: bytes.len(), cap: bytes.capacity() }
  }
}

impl From<&[u8]> for OwnedBytes {
  fn from(value: &[u8]) -> Self {
    Self::from(value.to_vec())
  }
}

impl Default for OwnedBytes {
  fn default() -> Self {
    Self { ptr: std::ptr::null_mut(), len: 0, cap: 0 }
  }
}

impl Drop for OwnedBytes {
  fn drop(&mut self) {
    if !self.is_allocated() {
      return;
    }

    // SAFETY: `is_allocated` guarantees the metadata came from a `Vec` and
    // describes one allocation, released here exactly once.
    unsafe { drop(Vec::from_raw_parts(self.ptr, self.len, self.cap)) };
  }
}

impl fmt::Debug for OwnedBytes {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.debug_tuple("OwnedBytes").field(&self.as_slice()).finish()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn moves_the_buffer_without_copying() {
    let owned = OwnedBytes::from(vec![1, 2, 3]);
    let buffer = owned.ptr;

    let bytes = owned.into_vec();

    assert_eq!(bytes.as_ptr(), buffer);
    assert_eq!(bytes, vec![1, 2, 3]);
  }

  #[test]
  fn empty_values_are_safe_to_drop_and_take() {
    let dropped = OwnedBytes::from(Vec::new());
    assert!(dropped.is_empty());

    let taken = OwnedBytes::from(Vec::new());
    assert!(taken.into_vec().is_empty());
  }

  #[test]
  fn inconsistent_metadata_is_treated_as_empty() {
    let owned = OwnedBytes { ptr: std::ptr::null_mut(), len: 4, cap: 8 };

    assert_eq!(owned.as_slice(), b"");
    assert_eq!(owned.into_vec(), Vec::<u8>::new());
  }

  #[test]
  fn dropping_releases_the_buffer() {
    drop(OwnedBytes::from(vec![1, 2, 3]));
  }
}
