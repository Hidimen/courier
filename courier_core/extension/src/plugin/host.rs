use std::ffi::c_void;

use logger::{Level, Logger, Record};
use plugin_contract::{HostVTable, OwnedString};

const PREFIX: &str = "plugin";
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

  Box::new(HostVTable { context: context.cast(), log })
}

unsafe extern "C" fn log(context: *mut c_void, level: u32, msg: OwnedString) {
  let Some(logger) = Logger::instance() else {
    return;
  };

  let namespace = if context.is_null() {
    FALLBACK_NAMESPACE
  } else {
    // SAFETY: `context` is the context leaked by `new_host`, which the plugin
    // echoes back unchanged as the contract requires.
    unsafe { (*context.cast::<Context>()).namespace }
  };

  // The plugin moved the buffer to the host; taking it over keeps the bytes
  // without copying and lets the record own them until it is rendered.
  logger.log(Record::new(Level::from(level), namespace, msg.into_string()));
}
