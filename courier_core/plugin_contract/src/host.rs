use std::ffi::c_void;

use crate::logging::Log;

/// Host services handed to a plugin at load time.
///
/// The host owns the vtable and lends it to the plugin for as long as the
/// plugin stays loaded. `userdata` is an opaque host context: the plugin must
/// hand it back unchanged on every log call and must never dereference it.
#[repr(C)]
pub struct HostVTable {
  pub userdata: *mut c_void,
  pub log: Log,
}
