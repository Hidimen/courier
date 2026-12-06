//! Log records a plugin sends to the host.

use std::ffi::c_void;

use crate::abi::StrRef;

/// Severity of a record sent to the host.
///
/// The discriminants are part of the contract and match the host's own level
/// mapping, so a level crosses the boundary as `level as u32`.
///
/// # Examples
///
/// ```rust
/// use plugin_contract::logging::Level;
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

/// Sends a record to the host.
///
/// `ctx` is the opaque host handle lent through
/// [`HostApi`](crate::HostApi); it must be echoed back unchanged and is never
/// dereferenced by the plugin. `msg` is borrowed for the duration of the call:
/// the host copies the bytes it keeps, so the plugin may free them as soon as
/// the call returns.
pub type Log =
  unsafe extern "C" fn(ctx: *mut c_void, level: Level, msg: StrRef);

/// The logging service offered by the host.
#[repr(C)]
pub struct HostLogging {
  pub log: Log,
}
