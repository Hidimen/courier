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

// SAFETY: `Level` is `#[repr(u32)]`; unknown discriminants fall back to `Info`
// instead of constructing an invalid enum.
unsafe impl Abi for Level {
  type Raw = u32;

  fn into_raw(self) -> Self::Raw {
    self as u32
  }

  unsafe fn from_raw(raw: Self::Raw) -> Self {
    match raw {
      0 => Self::Trace,
      1 => Self::Debug,
      2 => Self::Info,
      3 => Self::Warn,
      4 => Self::Error,
      5 => Self::Fatal,
      _ => Self::Info,
    }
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
  /// The per-plugin host state.
  pub ctx: *mut c_void,
  /// Resolves an interface by id.
  pub resolve: Resolve,
}

/// Log records a plugin sends to the host.
#[abi_expose(id = "courier.logging")]
pub trait Logging {
  /// Sends one record to the host.
  ///
  /// The message is borrowed for the call; the host copies what it keeps.
  fn log(&self, level: Level, msg: &str);
}

/// Custom events a plugin publishes to the host.
#[abi_expose(id = "courier.events")]
pub trait Events {
  /// Publishes an event with a topic and a byte payload.
  fn emit(&self, topic: &str, payload: &[u8]) -> Status;
}
