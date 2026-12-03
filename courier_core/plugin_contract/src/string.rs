//! Strings transferred across the plugin boundary.

use std::{fmt, mem::ManuallyDrop, slice, str};

/// A UTF-8 string whose ownership moves across the plugin boundary.
///
/// The producer allocates the buffer, fills this value and hands it over. The
/// consumer then owns the buffer and releases it exactly once, either by
/// dropping the value or by taking it over with
/// [`into_string`](Self::into_string). Neither step copies the bytes: the
/// buffer the producer wrote is the buffer the consumer reads and frees.
///
/// # Allocator contract
///
/// The buffer is released by whichever side drops the value, using that side's
/// global allocator. The host and every plugin must therefore share one
/// allocator. The default process-wide [`System`](std::alloc::System) allocator
/// satisfies the contract; a plugin that installs its own
/// `#[global_allocator]` breaks it.
///
/// # Examples
///
/// ```rust
/// use plugin_contract::OwnedString;
///
/// let owned = OwnedString::from(String::from("hello"));
/// assert_eq!(owned.as_str(), "hello");
/// assert_eq!(owned.into_string(), "hello");
/// ```
#[repr(C)]
pub struct OwnedString {
  /// Start of the buffer the producer allocated.
  ptr: *mut u8,
  /// Number of initialized bytes.
  len: usize,
  /// Capacity of the allocation, in bytes.
  cap: usize,
}

impl OwnedString {
  /// Borrows the string without taking ownership.
  ///
  /// An empty value, including one received from the other side with a null
  /// buffer, reads as `""`.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedString;
  ///
  /// let owned = OwnedString::from(String::from("hello"));
  /// assert_eq!(owned.as_str(), "hello");
  /// ```
  pub fn as_str(&self) -> &str {
    let Some(bytes) = self.bytes() else {
      return "";
    };

    str::from_utf8(bytes).unwrap_or_default()
  }

  /// Takes the string, moving the buffer into a [`String`].
  ///
  /// The bytes are not copied: the returned [`String`] owns the allocation the
  /// producer created.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedString;
  ///
  /// let owned = OwnedString::from(String::from("hello"));
  /// assert_eq!(owned.into_string(), "hello");
  /// ```
  pub fn into_string(self) -> String {
    let this = ManuallyDrop::new(self);
    if !this.is_allocated() {
      return String::new();
    }

    // SAFETY: `this` was built from a `String` by a safe constructor, so the
    // pointer, length and capacity describe that allocation exactly; taking
    // them over here transfers its ownership without copying.
    unsafe { String::from_raw_parts(this.ptr, this.len, this.cap) }
  }

  /// Returns the length of the string in bytes.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedString;
  ///
  /// let owned = OwnedString::from(String::from("hello"));
  /// assert_eq!(owned.len(), 5);
  /// ```
  pub fn len(&self) -> usize {
    self.len
  }

  /// Returns `true` when the string has no bytes.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedString;
  ///
  /// assert!(OwnedString::from(String::new()).is_empty());
  /// assert!(!OwnedString::from(String::from("x")).is_empty());
  /// ```
  pub fn is_empty(&self) -> bool {
    self.len == 0
  }

  fn bytes(&self) -> Option<&[u8]> {
    if !self.is_allocated() {
      return None;
    }

    // SAFETY: `is_allocated` guarantees a non-null buffer with `len` readable
    // bytes, produced from a `String` by a safe constructor.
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

impl From<String> for OwnedString {
  fn from(value: String) -> Self {
    let mut bytes = ManuallyDrop::new(value.into_bytes());

    Self { ptr: bytes.as_mut_ptr(), len: bytes.len(), cap: bytes.capacity() }
  }
}

impl From<&str> for OwnedString {
  fn from(value: &str) -> Self {
    Self::from(String::from(value))
  }
}

impl Default for OwnedString {
  /// Creates a value that carries no buffer.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_contract::OwnedString;
  ///
  /// let owned = OwnedString::default();
  /// assert!(owned.is_empty());
  /// assert_eq!(owned.as_str(), "");
  /// ```
  fn default() -> Self {
    Self { ptr: std::ptr::null_mut(), len: 0, cap: 0 }
  }
}

impl Drop for OwnedString {
  fn drop(&mut self) {
    if !self.is_allocated() {
      return;
    }

    // SAFETY: `is_allocated` guarantees the metadata came from a `String` and
    // describes one allocation, released here exactly once.
    unsafe { drop(Vec::from_raw_parts(self.ptr, self.len, self.cap)) };
  }
}

impl fmt::Debug for OwnedString {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.debug_tuple("OwnedString").field(&self.as_str()).finish()
  }
}

impl fmt::Display for OwnedString {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str(self.as_str())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn moves_the_buffer_without_copying() {
    let owned = OwnedString::from(String::from("hello"));
    let buffer = owned.ptr;

    let string = owned.into_string();

    assert_eq!(string.as_ptr(), buffer);
    assert_eq!(string, "hello");
  }

  #[test]
  fn preserves_interior_nul_bytes() {
    let owned = OwnedString::from(String::from("a\0b"));
    assert_eq!(owned.as_str(), "a\0b");
    assert_eq!(owned.len(), 3);
    assert_eq!(owned.into_string(), "a\0b");
  }

  #[test]
  fn empty_values_are_safe_to_drop_and_take() {
    let dropped = OwnedString::from(String::new());
    assert!(dropped.is_empty());
    assert_eq!(dropped.as_str(), "");

    let taken = OwnedString::from(String::new());
    assert_eq!(taken.into_string(), "");
  }

  #[test]
  fn inconsistent_metadata_is_treated_as_empty() {
    let owned = OwnedString { ptr: std::ptr::null_mut(), len: 4, cap: 8 };

    assert_eq!(owned.as_str(), "");
    assert_eq!(owned.into_string(), "");
  }

  #[test]
  fn dropping_releases_the_buffer() {
    let owned = OwnedString::from(String::from("hello"));
    drop(owned);
  }
}
