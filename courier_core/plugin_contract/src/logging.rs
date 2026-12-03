use std::ffi::c_void;

use crate::string::OwnedString;

/// Sends a record to the host.
///
/// `context` is the opaque host context lent through
/// [`HostVTable`](crate::HostVTable); it must be echoed back unchanged and is
/// never dereferenced by the plugin. `msg` carries the record text and moves
/// its ownership to the host: the plugin must not read or free the buffer
/// after the call returns, and the host owns it from then on.
///
/// The callback is `unsafe` because it reads `context` and takes over the
/// buffer behind `msg`; the caller is responsible for passing values obtained
/// from the host.
pub type Log =
  unsafe extern "C" fn(context: *mut c_void, level: u32, msg: OwnedString);
