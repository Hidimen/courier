//! Interface identity, headers and clients.

use std::ffi::c_void;

use crate::string::StrRef;

/// A stable identifier for one interface.
///
/// The id comes from the string the author passes to
/// `#[abi_expose(id = "...")]`. There is no implicit derivation.
///
/// # Examples
///
/// ```rust
/// use abi::InterfaceId;
///
/// let id = InterfaceId::from_name("courier.logging");
/// assert_eq!(id, InterfaceId::from_name("courier.logging"));
/// ```
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct InterfaceId(u64);

impl InterfaceId {
  /// Derives an id with FNV-1a 64.
  pub const fn from_name(name: &str) -> Self {
    let bytes = name.as_bytes();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut index = 0;

    while index < bytes.len() {
      hash ^= bytes[index] as u64;
      hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
      index += 1;
    }

    Self(hash)
  }

  /// Wraps a raw identifier.
  pub const fn from_raw(raw: u64) -> Self {
    Self(raw)
  }

  /// Returns the raw identifier.
  pub const fn into_raw(self) -> u64 {
    self.0
  }
}

/// The prefix every generated VTable starts with.
///
/// A resolver returns a pointer to this header; the client casts it back to
/// the concrete VTable because the header is always the first field.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InterfaceHeader {
  /// The framework version the provider was built with.
  pub abi_version: u32,
  /// The interface id.
  pub id: InterfaceId,
  /// A diagnostic name pointing into the provider's static data.
  pub name: StrRef,
}

/// An interface resolved from the host.
///
/// The value borrows the provider: `this` points to the service instance and
/// `header` points to the first field of its VTable. The provider's
/// registration keeps both alive.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InterfaceRef {
  /// The service instance handed to every call.
  pub this: *const c_void,
  /// The VTable header.
  pub header: *const InterfaceHeader,
}

/// A generated client that resolves through an [`InterfaceRef`].
pub trait InterfaceClient: Sized {
  /// The interface this client speaks.
  const ID: InterfaceId;

  /// Builds a client from a resolved interface.
  ///
  /// # Safety
  ///
  /// `this` and `header` must come from the same live [`InterfaceRef`].
  unsafe fn from_raw(
    this: *const c_void, header: *const InterfaceHeader,
  ) -> Self;
}

/// A generated registration that owns a service instance and its VTable.
///
/// Only the host and builtins implement this trait. Plugins are consumers and
/// never expose interfaces.
pub trait ServiceRegistration: Send + Sync + 'static {
  /// Returns the interface the registration provides.
  fn interface(&self) -> InterfaceRef;
}
