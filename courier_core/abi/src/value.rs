//! Values transferred across the extension ABI.

use std::{mem::ManuallyDrop, slice, str};

use crate::{Abi, Dealloc, abi::Status, bytes::BytesRef, string::StrRef};

macro_rules! impl_abi_copy {
  ($($ty:ty),* $(,)?) => {
    $(
      // SAFETY: the raw representation is the value itself and both
      // conversions are lossless.
      unsafe impl Abi for $ty {
        type Raw = $ty;

        fn into_raw(self) -> Self::Raw {
          self
        }

        unsafe fn from_raw(raw: Self::Raw) -> Self {
          raw
        }
      }
    )*
  };
}

impl_abi_copy!(());
// `usize` and `isize` are deliberately absent: their width depends on the
// target, so a 32-bit and a 64-bit module would silently truncate each other's
// values. Use `u64` or `i64` in an interface instead.
impl_abi_copy!(bool, u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

// SAFETY: `StrRef` borrows the producer's bytes for the duration of the call;
// `from_raw` only re-borrows them.
//
// **Note**: a producer that sends bytes which are not UTF-8 has broken the
// contract, and reading them as `""` would hide that. `from_raw` panics
// instead: a panic inside a trampoline becomes [`Status::Panicked`], and on the
// consumer side it surfaces at the call that received the value.
unsafe impl Abi for &str {
  type Raw = StrRef;

  fn into_raw(self) -> Self::Raw {
    StrRef::from_str(self)
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    if raw.ptr.is_null() || raw.len == 0 {
      return "";
    }

    // SAFETY: the caller guarantees the bytes are readable for the call.
    let bytes = unsafe { slice::from_raw_parts(raw.ptr, raw.len) };

    match str::from_utf8(bytes) {
      Ok(text) => text,
      Err(_) => {
        panic!("producer sent a `&str` that is not valid UTF-8")
      },
    }
  }
}

// SAFETY: `BytesRef` borrows the producer's bytes for the duration of the
// call; `from_raw` only re-borrows them.
unsafe impl Abi for &[u8] {
  type Raw = BytesRef;

  fn into_raw(self) -> Self::Raw {
    BytesRef::from_slice(self)
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    if raw.ptr.is_null() || raw.len == 0 {
      return &[];
    }

    // SAFETY: the caller guarantees the bytes are readable for the call.
    unsafe { slice::from_raw_parts(raw.ptr, raw.len) }
  }
}

/// A UTF-8 buffer whose ownership is transferred across the ABI.
///
/// The buffer is allocated by the provider and released through the provider's
/// [`Dealloc`]. It deliberately does not implement [`Drop`]: releasing is an
/// explicit operation.
///
/// # Examples
///
/// ```rust
/// use abi::AbiString;
///
/// let owned = AbiString::from_string(String::from("hello"));
/// assert_eq!(owned.as_str(), "hello");
/// assert_eq!(owned.len(), 5);
/// ```
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AbiString {
  /// Start of the buffer the provider allocated.
  pub ptr: *mut u8,
  /// Number of initialized bytes.
  pub len: usize,
  /// Capacity of the allocation, in bytes.
  pub cap: usize,
}

impl AbiString {
  /// Borrows the text without taking ownership.
  ///
  /// Empty, null or non-UTF-8 values read as `""`.
  pub fn as_str(&self) -> &str {
    let Some(bytes) = self.as_bytes() else {
      return "";
    };

    str::from_utf8(bytes).unwrap_or_default()
  }

  /// Allocates a value in the current module.
  pub fn from_string(value: String) -> Self {
    let mut bytes = ManuallyDrop::new(value.into_bytes());

    Self { ptr: bytes.as_mut_ptr(), len: bytes.len(), cap: bytes.capacity() }
  }

  /// Returns the number of initialized bytes.
  pub fn len(&self) -> usize {
    self.len
  }

  /// Returns `true` when the value has no bytes.
  pub fn is_empty(&self) -> bool {
    self.len == 0
  }

  /// Releases the buffer with the provider's deallocator.
  ///
  /// # Safety
  ///
  /// `dealloc` must be the one that allocated this buffer, and the value must
  /// not be used afterwards.
  pub unsafe fn release_with(self, dealloc: Dealloc) {
    if !self.is_allocated() {
      return;
    }

    // SAFETY: `is_allocated` guarantees the metadata describes one allocation
    // made by the provider.
    unsafe { dealloc(self.ptr, self.len, self.cap) }
  }

  fn as_bytes(&self) -> Option<&[u8]> {
    if !self.is_allocated() || self.len == 0 {
      return None;
    }

    // SAFETY: `is_allocated` guarantees `len` readable bytes.
    Some(unsafe { slice::from_raw_parts(self.ptr.cast_const(), self.len) })
  }

  fn is_allocated(&self) -> bool {
    !self.ptr.is_null() && self.cap > 0 && self.len <= self.cap
  }
}

/// A byte buffer whose ownership is transferred across the ABI.
///
/// # Examples
///
/// ```rust
/// use abi::AbiBytes;
///
/// let owned = AbiBytes::from_vec(vec![1, 2, 3]);
/// assert_eq!(owned.as_slice(), &[1, 2, 3]);
/// ```
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AbiBytes {
  /// Start of the buffer the provider allocated.
  pub ptr: *mut u8,
  /// Number of initialized bytes.
  pub len: usize,
  /// Capacity of the allocation, in bytes.
  pub cap: usize,
}

impl AbiBytes {
  /// Borrows the bytes without taking ownership.
  pub fn as_slice(&self) -> &[u8] {
    let Some(bytes) = self.as_bytes() else {
      return &[];
    };

    bytes
  }

  /// Allocates a value in the current module.
  pub fn from_vec(value: Vec<u8>) -> Self {
    let mut bytes = ManuallyDrop::new(value);

    Self { ptr: bytes.as_mut_ptr(), len: bytes.len(), cap: bytes.capacity() }
  }

  /// Returns the number of initialized bytes.
  pub fn len(&self) -> usize {
    self.len
  }

  /// Returns `true` when the value has no bytes.
  pub fn is_empty(&self) -> bool {
    self.len == 0
  }

  /// Releases the buffer with the provider's deallocator.
  ///
  /// # Safety
  ///
  /// `dealloc` must be the one that allocated this buffer, and the value must
  /// not be used afterwards.
  pub unsafe fn release_with(self, dealloc: Dealloc) {
    if !self.is_allocated() {
      return;
    }

    // SAFETY: `is_allocated` guarantees the metadata describes one allocation
    // made by the provider.
    unsafe { dealloc(self.ptr, self.len, self.cap) }
  }

  fn as_bytes(&self) -> Option<&[u8]> {
    if !self.is_allocated() || self.len == 0 {
      return None;
    }

    // SAFETY: `is_allocated` guarantees `len` readable bytes.
    Some(unsafe { slice::from_raw_parts(self.ptr.cast_const(), self.len) })
  }

  fn is_allocated(&self) -> bool {
    !self.ptr.is_null() && self.cap > 0 && self.len <= self.cap
  }
}

// SAFETY: `String` allocates in the producing module and `release` frees with
// that module's deallocator. `from_raw` copies instead of adopting the buffer.
//
// **Note**: copying is not an oversight. Adopting the buffer would mean freeing
// it with the consumer's allocator, and a plugin is a separate dynamic library
// that may link its own allocator. The returned `String` is therefore one copy
// and the provider's buffer is released right after, which is the only shape
// that stays sound without an allocator agreement the framework cannot verify.
unsafe impl Abi for String {
  type Raw = AbiString;

  fn into_raw(self) -> Self::Raw {
    AbiString::from_string(self)
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    let Some(bytes) = raw.as_bytes() else {
      return String::new();
    };

    // `into_raw` only ever wraps a real `String`, so the bytes are valid
    // UTF-8. A producer that hand-built the buffer broke the contract, and
    // reading it as empty would hide that. `AbiString::as_str` stays lenient
    // because it is a plain accessor with no way to report the problem.
    match str::from_utf8(bytes) {
      Ok(text) => text.to_owned(),
      Err(_) => panic!("producer sent a `String` that is not valid UTF-8"),
    }
  }

  unsafe fn release(raw: Self::Raw, dealloc: Dealloc) {
    unsafe { raw.release_with(dealloc) }
  }
}

// SAFETY: same contract as `String`.
unsafe impl Abi for Vec<u8> {
  type Raw = AbiBytes;

  fn into_raw(self) -> Self::Raw {
    AbiBytes::from_vec(self)
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    raw.as_slice().to_vec()
  }

  unsafe fn release(raw: Self::Raw, dealloc: Dealloc) {
    unsafe { raw.release_with(dealloc) }
  }
}

/// The raw representation of `Option<T>`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AbiOption<T: Copy> {
  /// `0` means `None`, `1` means `Some`.
  pub tag: u32,
  /// The inner value when `tag == 1`.
  pub value: core::mem::MaybeUninit<T>,
}

impl<T: Copy> AbiOption<T> {
  /// The `None` value.
  pub const NONE: Self =
    Self { tag: 0, value: core::mem::MaybeUninit::uninit() };

  /// Builds a `Some` value.
  pub fn some(value: T) -> Self {
    Self { tag: 1, value: core::mem::MaybeUninit::new(value) }
  }

  /// Returns `true` when a value is present.
  ///
  /// A tag other than `0` or `1` cannot be produced by
  /// [`into_raw`](Abi::into_raw) and is read as `None` here; the [`Abi`] impl
  /// panics on it instead of silently dropping a value the producer meant to
  /// send.
  pub fn is_some(&self) -> bool {
    self.tag == 1
  }
}

// SAFETY: the raw representation carries an explicit tag; `release` forwards
// to the inner type so nested buffers are freed exactly once.
unsafe impl<T: Abi> Abi for Option<T>
where
  T::Raw: Copy,
{
  type Raw = AbiOption<T::Raw>;

  fn into_raw(self) -> Self::Raw {
    match self {
      Some(value) => AbiOption::some(value.into_raw()),
      None => AbiOption::NONE,
    }
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    match raw.tag {
      1 => {
        // SAFETY: `tag == 1` means the value was initialized by `into_raw`.
        Some(unsafe { T::from_raw(raw.value.assume_init()) })
      },
      0 => None,
      _ => panic!("producer sent an `Option` with an unknown tag"),
    }
  }

  unsafe fn release(raw: Self::Raw, dealloc: Dealloc) {
    if raw.is_some() {
      // SAFETY: `tag == 1` means the inner raw value is initialized.
      unsafe { T::release(raw.value.assume_init(), dealloc) }
    }
  }
}

// SAFETY: `Status` is `#[repr(u32)]`; unknown discriminants map to `Failed`.
unsafe impl Abi for Status {
  type Raw = u32;

  fn into_raw(self) -> Self::Raw {
    self as u32
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    // An unknown discriminant can only come from a peer that drifted, and
    // `Failed` is the only safe reading of a call that did not report `Ok`.
    Self::try_from_raw(raw).unwrap_or(Self::Failed)
  }
}

/// Releases a `u8` buffer using the current module's global allocator.
///
/// This is the function every generated VTable uses as its `dealloc` field.
///
/// # Safety
///
/// The buffer must have been allocated by the same module, with the metadata
/// `Vec::from_raw_parts` expects.
pub unsafe extern "C" fn dealloc_bytes(ptr: *mut u8, len: usize, cap: usize) {
  if ptr.is_null() || cap == 0 || len > cap {
    return;
  }

  // SAFETY: the caller guarantees the buffer was allocated by this module.
  drop(unsafe { Vec::from_raw_parts(ptr, len, cap) });
}

#[cfg(test)]
mod tests {
  use super::*;

  unsafe extern "C" fn test_dealloc(ptr: *mut u8, len: usize, cap: usize) {
    // SAFETY: every test buffer comes from a `String` or `Vec` in this module.
    unsafe { dealloc_bytes(ptr, len, cap) }
  }

  #[test]
  fn scalars_round_trip() {
    assert_eq!(<u32 as Abi>::into_raw(7), 7);

    // SAFETY: the raw value comes from `into_raw`.
    assert_eq!(unsafe { <u32 as Abi>::from_raw(7) }, 7);
  }

  #[test]
  fn strings_copy_and_release() {
    let raw = <String as Abi>::into_raw(String::from("hello"));
    assert_eq!(raw.as_str(), "hello");

    // SAFETY: the raw value was just produced by `into_raw`.
    let value = unsafe { <String as Abi>::from_raw(raw) };
    assert_eq!(value, "hello");

    // SAFETY: `raw` is released exactly once with its producer's deallocator.
    unsafe { <String as Abi>::release(raw, test_dealloc) };
  }

  #[test]
  fn bytes_copy_and_release() {
    let raw = <Vec<u8> as Abi>::into_raw(vec![1, 2, 3]);
    assert_eq!(raw.as_slice(), &[1, 2, 3]);

    // SAFETY: the raw value was just produced by `into_raw`.
    let value = unsafe { <Vec<u8> as Abi>::from_raw(raw) };
    assert_eq!(value, vec![1, 2, 3]);

    // SAFETY: `raw` is released exactly once.
    unsafe { <Vec<u8> as Abi>::release(raw, test_dealloc) };
  }

  #[test]
  fn options_round_trip() {
    let some = <Option<u32> as Abi>::into_raw(Some(9));
    let none = <Option<u32> as Abi>::into_raw(None);

    // SAFETY: both values come from `into_raw`.
    unsafe {
      assert_eq!(<Option<u32> as Abi>::from_raw(some), Some(9));
      assert_eq!(<Option<u32> as Abi>::from_raw(none), None);
    }
  }

  #[test]
  fn inconsistent_metadata_is_treated_as_empty() {
    let raw = AbiString { ptr: std::ptr::null_mut(), len: 4, cap: 8 };

    assert_eq!(raw.as_str(), "");

    // SAFETY: invalid metadata is ignored by `release_with`.
    unsafe { raw.release_with(test_dealloc) };
  }

  #[test]
  fn status_discriminants_round_trip() {
    for status in
      [Status::Ok, Status::Failed, Status::Unsupported, Status::Panicked]
    {
      let raw = <Status as Abi>::into_raw(status);
      // SAFETY: the raw value comes from `into_raw`.
      assert_eq!(unsafe { <Status as Abi>::from_raw(raw) }, status);
    }
  }

  #[test]
  fn a_non_utf8_str_panics_instead_of_reading_empty() {
    let bytes = [0xffu8, 0xfe];
    let raw = StrRef { ptr: bytes.as_ptr(), len: bytes.len() };

    // SAFETY: the slice is live for the whole call.
    let result =
      std::panic::catch_unwind(|| unsafe { <&str as Abi>::from_raw(raw) });

    assert!(result.is_err());
  }

  #[test]
  fn an_unknown_option_tag_panics_instead_of_reading_none() {
    let raw = AbiOption { tag: 7, value: core::mem::MaybeUninit::new(1u32) };

    // SAFETY: the tag is the only field `from_raw` reads for this branch.
    let result = std::panic::catch_unwind(|| unsafe {
      <Option<u32> as Abi>::from_raw(raw)
    });

    assert!(result.is_err());
  }

  #[test]
  fn borrowed_views_round_trip() {
    let text = <&str as Abi>::into_raw("hello");
    let bytes = <&[u8] as Abi>::into_raw(b"ok");

    // SAFETY: both views borrow live literals.
    unsafe {
      assert_eq!(<&str as Abi>::from_raw(text), "hello");
      assert_eq!(<&[u8] as Abi>::from_raw(bytes), b"ok");
    }
  }
}
