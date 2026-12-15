//! Interfaces and the root service the host exposes to plugins.
//!
//! Everything host-specific lives here; `abi` only owns the primitives shared
//! by both sides.

use std::ffi::c_void;

use abi::{Abi, InterfaceId, InterfaceRef, Status, abi_expose};

/// Severity of a record a plugin sends to the host.
///
/// The discriminants are part of the contract and match the host's own level
/// mapping, so a level crosses the boundary as `level as u32`.
///
/// # Examples
///
/// ```rust
/// use host_abi::Level;
///
/// assert_eq!(Level::Info as u32, 2);
/// assert!(Level::Warn > Level::Info);
/// ```
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
  /// The finest-grained, most verbose level.
  Trace = 0,
  /// Diagnostic information useful for development.
  Debug = 1,
  /// General informational messages.
  Info = 2,
  /// Potential issues that do not stop the plugin.
  Warn = 3,
  /// Failures that should be investigated.
  Error = 4,
  /// Critical failures after which the plugin cannot continue.
  Fatal = 5,
}

impl Level {
  /// Converts a raw discriminant, rejecting values outside the contract.
  ///
  /// [`Abi::from_raw`] falls back to [`Info`](Self::Info) so that a malformed
  /// value can never produce an invalid enum. Callers that must not mask a
  /// broken peer use this instead and decide what to do.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use host_abi::Level;
  ///
  /// assert_eq!(Level::try_from_raw(4), Some(Level::Error));
  /// assert_eq!(Level::try_from_raw(99), None);
  /// ```
  pub const fn try_from_raw(raw: u32) -> Option<Self> {
    match raw {
      0 => Some(Self::Trace),
      1 => Some(Self::Debug),
      2 => Some(Self::Info),
      3 => Some(Self::Warn),
      4 => Some(Self::Error),
      5 => Some(Self::Fatal),
      _ => None,
    }
  }
}

// SAFETY: `Level` is `#[repr(u32)]`; an unknown discriminant is not a valid
// level, so it is mapped to `Info` rather than constructing an invalid enum.
unsafe impl Abi for Level {
  type Raw = u32;

  fn into_raw(self) -> Self::Raw {
    self as u32
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    Self::try_from_raw(raw).unwrap_or(Self::Info)
  }
}

/// Resolves an interface for one plugin.
///
/// The resolver writes both the service instance and its VTable header into
/// `out`. It returns [`Status::Unsupported`] when the interface is unknown and
/// [`Status::Failed`] when the request is malformed or the version differs.
pub type Resolve = unsafe extern "C" fn(
  ctx: *mut c_void,
  id: InterfaceId,
  out: *mut InterfaceRef,
) -> Status;

/// The root service handed to a plugin.
///
/// The value is the only hand-written ABI structure: every concrete interface,
/// including the host's logging and events, is resolved through `resolve`.
#[repr(C)]
pub struct HostService {
  /// The framework version the host was built with.
  pub abi_version: u32,
  /// The hash of this layout, so a plugin built against a different
  /// `host_abi` rejects the handle instead of calling through it.
  pub signature: u64,
  /// The per-plugin host state.
  pub ctx: *mut c_void,
  /// Resolves an interface by id.
  pub resolve: Resolve,
}

// A plugin reads these fields at fixed offsets, so the layout is part of the
// ABI. The padding after `abi_version` keeps every field aligned; the offsets
// depend on the pointer width, so each width is asserted separately.
const _: () = {
  assert!(core::mem::offset_of!(HostService, abi_version) == 0);
  assert!(core::mem::offset_of!(HostService, signature) == 8);
};

#[cfg(target_pointer_width = "64")]
const _: () = {
  assert!(core::mem::offset_of!(HostService, ctx) == 16);
  assert!(core::mem::offset_of!(HostService, resolve) == 24);
  assert!(core::mem::size_of::<HostService>() == 32);
};

#[cfg(target_pointer_width = "32")]
const _: () = {
  assert!(core::mem::offset_of!(HostService, ctx) == 16);
  assert!(core::mem::offset_of!(HostService, resolve) == 20);
  assert!(core::mem::size_of::<HostService>() == 24);
};

impl HostService {
  /// Checks whether the fields a plugin reads were built against its own
  /// `host_abi`.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use host_abi::{HostService, host_signature};
  ///
  /// assert!(HostService::matches(abi::ABI_VERSION, host_signature()));
  /// assert!(!HostService::matches(abi::ABI_VERSION, 0));
  /// ```
  pub const fn matches(abi_version: u32, signature: u64) -> bool {
    abi_version == abi::ABI_VERSION && signature == host_signature()
  }
}

/// The signature of the [`HostService`] layout.
///
/// # Examples
///
/// ```rust
/// use host_abi::host_signature;
///
/// assert_ne!(host_signature(), 0);
/// ```
pub const fn host_signature() -> u64 {
  abi::signature_hash(&[
    "HostService",
    "abi_version: u32",
    "signature: u64",
    "ctx: *mut c_void",
    "resolve: Resolve",
  ])
}

/// Log records a plugin sends to the host.
#[abi_expose(id = "courier:logging")]
pub trait Logging {
  /// Sends one record to the host.
  ///
  /// The message is borrowed for the call; the host copies what it keeps.
  fn log(&self, level: Level, msg: &str);
}

/// Custom events a plugin publishes to the host.
#[abi_expose(id = "courier:events")]
pub trait Events {
  /// Publishes an event with a topic and a byte payload.
  fn emit(&self, topic: &str, payload: &[u8]) -> Status;
}
