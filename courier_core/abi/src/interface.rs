//! Interface identity, headers and clients.

use std::ffi::c_void;

use crate::string::StrRef;

/// A stable identifier for one interface.
///
/// The id comes from the string the author passes to
/// `#[abi_expose(id = "...")]`. There is no implicit derivation.
///
/// **Note**: the id is a 64-bit FNV-1a hash, so two different names can in
/// principle collide. A collision cannot silently connect two unrelated
/// interfaces: a registry refuses a duplicate id, and the declarations carry
/// different [`InterfaceHeader::signature`] values, so a consumer that reached
/// the wrong provider refuses the table instead of casting it.
///
/// # Examples
///
/// ```rust
/// use abi::InterfaceId;
///
/// let id = InterfaceId::from_name("courier:logging");
/// assert_eq!(id, InterfaceId::from_name("courier:logging"));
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
  /// The hash of the trait declaration the provider was built from.
  ///
  /// The consumer compares it with the hash of its own declaration, which is
  /// the only way a layout change is detected while [`ABI_VERSION`] stays
  /// fixed. See [`signature_hash`](crate::signature_hash).
  pub signature: u64,
  /// A diagnostic name pointing into the provider's static data.
  ///
  /// The bytes belong to the provider and are only read when a mismatch is
  /// reported, so a provider that has already been unloaded must not be named
  /// from the string; the resolver copies it while the header is still valid.
  pub name: StrRef,
}

// The header is the first field of every generated VTable, so its layout is
// part of the ABI on both sides.
const _: () = {
  assert!(core::mem::size_of::<InterfaceHeader>() == 40);
  assert!(core::mem::offset_of!(InterfaceHeader, abi_version) == 0);
  assert!(core::mem::offset_of!(InterfaceHeader, id) == 8);
  assert!(core::mem::offset_of!(InterfaceHeader, signature) == 16);
  assert!(core::mem::offset_of!(InterfaceHeader, name) == 24);
};

/// An interface resolved from the host.
///
/// The value borrows the provider: it points to the service instance and to
/// the first field of its VTable. The provider's registration keeps both
/// alive. The fields are private so a resolved interface can only be built by
/// code that upholds that contract.
///
/// # Examples
///
/// ```rust
/// use abi::{InterfaceHeader, InterfaceId, InterfaceRef, StrRef};
///
/// let header = InterfaceHeader {
///   abi_version: abi::ABI_VERSION,
///   id: InterfaceId::from_name("doc.example"),
///   signature: 7,
///   name: StrRef::from_static("Doc"),
/// };
///
/// // SAFETY: `header` outlives the interface and no instance is needed here.
/// let interface = unsafe { InterfaceRef::from_raw(std::ptr::null(), &header) };
///
/// assert!(interface.this().is_null());
/// // SAFETY: `header` is still alive.
/// assert_eq!(unsafe { (*interface.header()).id }, header.id);
/// ```
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InterfaceRef {
  this: *const c_void,
  header: *const InterfaceHeader,
}

impl InterfaceRef {
  /// Builds an interface from the two pointers a provider owns.
  ///
  /// # Safety
  ///
  /// `this` must point to the service instance the VTable was built for, and
  /// `header` must point to the first field of that VTable. Both must stay
  /// valid, unmoved and untyped-erased-correctly until every client built from
  /// this value is dropped.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::{InterfaceHeader, InterfaceId, InterfaceRef, StrRef};
  ///
  /// let header = InterfaceHeader {
  ///   abi_version: abi::ABI_VERSION,
  ///   id: InterfaceId::from_name("doc.example"),
  ///   signature: 7,
  ///   name: StrRef::from_static("Doc"),
  /// };
  ///
  /// // SAFETY: the header outlives the value and no instance is needed.
  /// let interface = unsafe { InterfaceRef::from_raw(std::ptr::null(), &header) };
  ///
  /// assert!(interface.this().is_null());
  /// ```
  pub const unsafe fn from_raw(
    this: *const c_void, header: *const InterfaceHeader,
  ) -> Self {
    Self { this, header }
  }

  /// Returns the service instance handed to every call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::{InterfaceHeader, InterfaceId, InterfaceRef, StrRef};
  ///
  /// let header = InterfaceHeader {
  ///   abi_version: abi::ABI_VERSION,
  ///   id: InterfaceId::from_name("doc.example"),
  ///   signature: 7,
  ///   name: StrRef::from_static("Doc"),
  /// };
  ///
  /// // SAFETY: the header outlives the value and no instance is needed.
  /// let interface = unsafe { InterfaceRef::from_raw(std::ptr::null(), &header) };
  ///
  /// assert!(interface.this().is_null());
  /// ```
  pub const fn this(&self) -> *const c_void {
    self.this
  }

  /// Returns the pointer to the VTable header.
  ///
  /// The header is the first field of every generated VTable, so the pointer
  /// is the VTable pointer the client casts back.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::{InterfaceHeader, InterfaceId, InterfaceRef, StrRef};
  ///
  /// let header = InterfaceHeader {
  ///   abi_version: abi::ABI_VERSION,
  ///   id: InterfaceId::from_name("doc.example"),
  ///   signature: 7,
  ///   name: StrRef::from_static("Doc"),
  /// };
  ///
  /// // SAFETY: the header outlives the value and no instance is needed.
  /// let interface = unsafe { InterfaceRef::from_raw(std::ptr::null(), &header) };
  ///
  /// assert_eq!(interface.header(), &header as *const InterfaceHeader);
  /// ```
  pub const fn header(&self) -> *const InterfaceHeader {
    self.header
  }
}

/// A generated client that resolves through an [`InterfaceRef`].
pub trait InterfaceClient: Sized {
  /// The interface this client speaks.
  const ID: InterfaceId;

  /// The hash of the trait declaration this client was generated from.
  ///
  /// [`resolve`](crate::InterfaceClient::from_raw) rejects a provider whose
  /// header reports a different value, which catches a layout drift that
  /// [`ABI_VERSION`](crate::ABI_VERSION) cannot.
  const SIGNATURE: u64;

  /// Builds a client from a resolved interface.
  ///
  /// # Safety
  ///
  /// `this` and `header` must come from the same live [`InterfaceRef`], and
  /// the header must report [`ID`](Self::ID) and
  /// [`SIGNATURE`](Self::SIGNATURE).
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
  ///
  /// # Safety
  ///
  /// The returned [`InterfaceRef`] must point to data this registration owns
  /// and keeps alive until it is dropped, and the VTable it names must be the
  /// one built for that exact service instance.
  unsafe fn interface(&self) -> InterfaceRef;
}

/// Compares the header of a resolved interface with what the consumer expects.
///
/// Returns `true` when the version, the id and the declaration signature all
/// match. A provider that reports a different signature was built from drifted
/// source; its VTable cannot be cast to the local layout.
///
/// # Examples
///
/// ```rust
/// use abi::{InterfaceHeader, InterfaceId, StrRef, check_header};
///
/// let header = InterfaceHeader {
///   abi_version: abi::ABI_VERSION,
///   id: InterfaceId::from_name("doc.example"),
///   signature: 7,
///   name: StrRef::from_static("Doc"),
/// };
///
/// assert!(check_header(&header, InterfaceId::from_name("doc.example"), 7));
/// assert!(!check_header(&header, InterfaceId::from_name("doc.example"), 8));
/// assert!(!check_header(&header, InterfaceId::from_name("doc.other"), 7));
/// ```
pub fn check_header(
  header: &InterfaceHeader, id: InterfaceId, signature: u64,
) -> bool {
  header.abi_version == crate::ABI_VERSION
    && header.id == id
    && header.signature == signature
}
