use std::ffi::{CStr, c_char};

use logger::{Level, Logger, Record};
use plugin_contract::HostVTable;

/// Namespace reported for every record a plugin emits through the host.
const NAMESPACE: &str = "plugin";

static HOST: HostVTable = HostVTable { log };

/// Returns the vtable handed to plugins.
///
/// The vtable lives in the host's static storage for the whole process, so the
/// pointer given to a plugin never dangles and the plugin must only borrow it.
/// Ownership never crosses the FFI boundary in either direction.
pub fn get_host() -> &'static HostVTable {
  &HOST
}

extern "C" fn log(level: u32, msg: *const c_char) {
  let Some(logger) = Logger::instance() else {
    return;
  };

  if msg.is_null() {
    return;
  }

  let level = Level::from(level);

  // SAFETY: `msg` is a NUL-terminated string owned by the plugin and only
  // guaranteed to live for the duration of this call. It is copied into an
  // owned `String` before returning, so the plugin stays free to release it.
  let msg = unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned();

  logger.log(Record::new(level, NAMESPACE, msg));
}
