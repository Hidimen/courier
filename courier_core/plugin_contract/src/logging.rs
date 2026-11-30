use std::ffi::{c_char, c_void};

/// Sends a record to the host.
///
/// `userdata` is the opaque host context lent through
/// [`HostVTable`](crate::HostVTable); it must be echoed back unchanged and is
/// never dereferenced by the plugin. `msg` is a NUL-terminated string that is
/// only valid for the duration of the call, so the host must copy it before
/// returning.
///
/// The callback is `unsafe` because it reads both pointers, and the caller is
/// responsible for passing values obtained from the host.
pub type Log =
  unsafe extern "C" fn(userdata: *mut c_void, level: u32, msg: *const c_char);
