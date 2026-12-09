//! The host handle, kept private to the crate.
//!
//! One dynamic library hosts one plugin instance, so the handle is a library
//! wide singleton. It is installed by the generated `create` entry point and
//! never exposed to plugin authors.

use std::sync::OnceLock;

use abi::{InterfaceClient, InterfaceId, InterfaceRef, Status};
use host_abi::{
  Events, EventsClient, HostService, Level, Logging, LoggingClient,
};

/// Wrapper that makes the raw host pointer storable in a static.
struct Api(*const HostService);

// SAFETY: the host guarantees the pointed-to value stays alive from `create`
// until `destroy`, and the callbacks it contains are thread safe.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Api> = OnceLock::new();

/// Installs the host for this library; called once by the generated `create`.
pub fn install(api: *const HostService) {
  let _ = API.set(Api(api));
}

fn api() -> Option<&'static HostService> {
  API.get().map(|api| {
    // SAFETY: `install` is only called with the pointer the host owns until
    // `destroy`, and the plugin never outlives that contract.
    unsafe { &*api.0 }
  })
}

fn resolve_raw(id: InterfaceId) -> Result<InterfaceRef, Status> {
  let Some(api) = api() else {
    return Err(Status::Unsupported);
  };

  let mut out = std::mem::MaybeUninit::<InterfaceRef>::uninit();
  let status = unsafe { (api.resolve)(api.ctx, id, out.as_mut_ptr()) };

  if status != Status::Ok {
    return Err(status);
  }

  // SAFETY: `Status::Ok` means the host wrote a live interface.
  Ok(unsafe { out.assume_init() })
}

/// Resolves one generated client.
pub fn resolve<C: InterfaceClient>() -> Result<C, Status> {
  let interface = resolve_raw(C::ID)?;

  // SAFETY: the host keeps the interface alive while this plugin is loaded.
  Ok(unsafe { C::from_raw(interface.this, interface.header) })
}

fn logging() -> Option<&'static LoggingClient> {
  static LOGGING: OnceLock<Option<LoggingClient>> = OnceLock::new();

  LOGGING.get_or_init(|| resolve::<LoggingClient>().ok()).as_ref()
}

fn events() -> Option<&'static EventsClient> {
  static EVENTS: OnceLock<Option<EventsClient>> = OnceLock::new();

  EVENTS.get_or_init(|| resolve::<EventsClient>().ok()).as_ref()
}

/// Sends a record to the host, if one has been installed.
pub(crate) fn log(level: Level, msg: &str) {
  if let Some(logging) = logging() {
    logging.log(level, msg);
  }
}

/// Hands a custom event to the host.
pub(crate) fn emit(topic: &str, payload: &[u8]) -> Status {
  match events() {
    Some(events) => events.emit(topic, payload),
    None => Status::Unsupported,
  }
}
