//! The host handle, kept private to the crate.
//!
//! One dynamic library hosts one plugin instance, so the handle is a library
//! wide singleton. It is installed by the generated `create` entry point and
//! never exposed to plugin authors.

use std::sync::OnceLock;

use plugin_contract::{
  HostApi, Level, OwnedBytes, OwnedString, Status, StrRef,
};

/// Wrapper that makes the raw host pointer storable in a static.
struct Api(*const HostApi);

// SAFETY: the host guarantees the pointed-to value stays alive from `create`
// until `destroy`, and the callbacks it contains are thread safe.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Api> = OnceLock::new();

/// Installs the host for this library; called once by the generated `create`.
pub fn install(api: *const HostApi) {
  let _ = API.set(Api(api));
}

fn api() -> Option<&'static HostApi> {
  API.get().map(|api| {
    // SAFETY: `install` is only called with the pointer the host owns until
    // `destroy`, and the plugin never outlives that contract.
    unsafe { &*api.0 }
  })
}

/// Sends a record to the host, if one has been installed.
pub(crate) fn log(level: Level, msg: &str) {
  let Some(api) = api() else {
    return;
  };

  let msg = StrRef::from_str(msg);

  // SAFETY: the callback and the context come from the host, which keeps them
  // valid while this plugin is loaded; `msg` is borrowed for the call only.
  unsafe { (api.logging.log)(api.ctx, level, msg) };
}

/// Hands a custom event to the host.
pub(crate) fn emit(topic: &str, payload: Vec<u8>) -> Status {
  let Some(api) = api() else {
    return Status::Unsupported;
  };

  let topic = OwnedString::from(topic);
  let payload = OwnedBytes::from(payload);

  // SAFETY: as in `log`; ownership of both buffers moves to the host.
  unsafe { (api.events.emit)(api.ctx, topic, payload) }
}
