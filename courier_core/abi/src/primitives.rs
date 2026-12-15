/// Releases a `u8` buffer allocated by the provider.
///
/// - A null pointer or a zero capacity is a no-op.
/// - The provider must free the buffer with its own global allocator.
/// - The metadata follows the `Vec::from_raw_parts` contract.
pub type Dealloc = unsafe extern "C" fn(ptr: *mut u8, len: usize, cap: usize);

/// A value that can cross the extension ABI.
///
/// # Safety
///
/// Implementors must guarantee that:
///
/// 1. `Raw` is a `#[repr(C)]` type or a fixed-width primitive with the same
///    layout in every module of the process.
/// 2. `into_raw` and `from_raw` are lossless and never panic. `from_raw` may
///    allocate when it copies data, but it must not free the raw buffer.
/// 3. `from_raw` only reads `raw`; `release` performs the deallocation.
/// 4. `release` is called at most once and uses the provider's `Dealloc`.
/// 5. A `Raw` that borrows (`StrRef`, `BytesRef`) is valid only for the
///    duration of the call that produced it: the peer may not keep it, and
///    `from_raw` may not extend the borrow beyond that call. The lifetime of
///    an `Abi` implementation for a borrowed type is anonymous, so the
///    compiler cannot enforce this; the receiver must copy what it keeps.
/// 6. `Raw` uses no type whose width depends on the target architecture —
///    `usize` and `isize` are deliberately not `Abi` implementations.
///
/// # Examples
///
/// ```rust
/// use abi::{Abi, AbiString};
///
/// let raw = <String as Abi>::into_raw(String::from("hello"));
/// assert_eq!(raw.as_str(), "hello");
/// ```
pub unsafe trait Abi: Sized {
  /// The ABI-stable representation.
  type Raw: Copy;

  /// Converts the value into its ABI representation.
  fn into_raw(self) -> Self::Raw;

  /// Rebuilds the Rust value from its ABI representation.
  ///
  /// For owned buffers this copies the data and leaves the raw buffer in
  /// place; call [`release`](Self::release) afterwards.
  ///
  /// # Safety
  ///
  /// `raw` must come from the peer through `into_raw` and must not have been
  /// released yet.
  unsafe fn from_raw(raw: Self::Raw) -> Self;

  /// Releases the buffer owned by `raw`.
  ///
  /// The default implementation is a no-op for scalars, borrowed views and
  /// structures without owned buffers.
  ///
  /// # Safety
  ///
  /// `raw` must be an owned return value and `dealloc` must be the provider's
  /// `dealloc`. Each raw value is released at most once.
  unsafe fn release(raw: Self::Raw, dealloc: Dealloc) {
    let _ = (raw, dealloc);
  }
}
