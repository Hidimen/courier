use std::ffi::{CStr, c_char, c_void};

use logger::{Level, Logger, Record};
use plugin_contract::HostVTable;

/// Namespace prefix reported for every record a plugin emits through the host.
const PREFIX: &str = "plugin";

/// Namespace used when the callback receives no context.
const FALLBACK_NAMESPACE: &str = "plugin";

/// Host state a plugin's log callback needs, kept opaque to the plugin.
struct Context {
  namespace: &'static str,
}

/// Builds the vtable handed to a single plugin.
///
/// The namespace and the context live for the process lifetime: log records are
/// rendered asynchronously and may outlive the module that produced them.
pub(crate) fn new_host(name: &str) -> Box<HostVTable> {
  let namespace: &'static str =
    Box::leak(format!("{PREFIX}/{name}").into_boxed_str());
  let context = Box::into_raw(Box::new(Context { namespace }));

  Box::new(HostVTable { userdata: context.cast(), log })
}

unsafe extern "C" fn log(
  userdata: *mut c_void, level: u32, msg: *const c_char,
) {
  let Some(logger) = Logger::instance() else {
    return;
  };

  if msg.is_null() {
    return;
  }

  let namespace = if userdata.is_null() {
    FALLBACK_NAMESPACE
  } else {
    // SAFETY: `userdata` is the context leaked by `new_host`, which the plugin
    // echoes back unchanged as the contract requires.
    unsafe { (*userdata.cast::<Context>()).namespace }
  };

  // SAFETY: `msg` is a NUL-terminated string owned by the plugin and only
  // guaranteed to live for the duration of this call. It is copied into an
  // owned `String` before returning, so the plugin stays free to release it.
  let msg = unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned();

  logger.log(Record::new(Level::from(level), namespace, msg));
}
