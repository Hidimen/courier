//! Services the host lends to a plugin.

use std::ffi::c_void;

use crate::{event::HostEvents, logging::HostLogging};

/// Services handed to a plugin at creation time.
///
/// The host owns this value and keeps it alive from `create` until `destroy`.
/// A plugin may store the pointer, but must not use it afterwards. `ctx` is
/// the opaque per-plugin host state: the plugin passes it back unchanged and
/// never dereferences it.
#[repr(C)]
pub struct HostApi {
  pub ctx: *mut c_void,
  pub logging: HostLogging,
  pub events: HostEvents,
}
