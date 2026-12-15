//! The host handle, kept private to the crate.
//!
//! One dynamic library hosts one plugin instance, so the handle is a library
//! wide singleton. It is installed by the generated `create` entry point and
//! never exposed to plugin authors.

use std::sync::OnceLock;

use abi::{InterfaceClient, InterfaceId, InterfaceRef, Status, check_header};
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
///
/// Returns `false` when a host was already installed, which means the same
/// library was loaded twice and this handle must not be used.
///
/// The handle is rejected when the host reports a different version or a
/// different layout signature: the fields this crate reads would otherwise be
/// read at the wrong offsets.
///
/// # Safety
///
/// `api` must be null or point to a live `HostService` that stays alive and
/// unchanged until the host calls the plugin's `destroy`.
pub unsafe fn install(api: *const HostService) -> bool {
  if api.is_null() {
    return false;
  }

  // SAFETY: the host passes a live handle and keeps it alive until `destroy`.
  let host = unsafe { &*api };

  if !HostService::matches(host.abi_version, host.signature) {
    return false;
  }

  API.set(Api(api)).is_ok()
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

  // The host handle carries a signature, but the resolver may still be the one
  // of a drifted build; the version was already checked in `install`.

  let mut out = std::mem::MaybeUninit::<InterfaceRef>::uninit();
  let status = unsafe { (api.resolve)(api.ctx, id, out.as_mut_ptr()) };

  if status != Status::Ok {
    return Err(status);
  }

  // SAFETY: `Status::Ok` means the host wrote a live interface.
  Ok(unsafe { out.assume_init() })
}

/// Resolves one generated client.
///
/// The header is validated against the client's own declaration, so a provider
/// built from drifted source is rejected instead of being called through a
/// VTable of the wrong layout.
///
/// # Errors
///
/// Returns the status the host reported, or [`Status::Failed`] when the
/// resolved header does not match the requested id and signature.
pub fn resolve<C: InterfaceClient>() -> Result<C, Status> {
  let interface = resolve_raw(C::ID)?;
  let header = interface.header();

  if header.is_null() {
    return Err(Status::Failed);
  }

  // SAFETY: the host keeps the interface alive while this plugin is loaded.
  let header_ref = unsafe { &*header };

  if !check_header(header_ref, C::ID, C::SIGNATURE) {
    return Err(Status::Failed);
  }

  // SAFETY: the id and the signature were validated against the client's own
  // declaration, and the host keeps the interface alive while it is loaded.
  Ok(unsafe { C::from_raw(interface.this(), header) })
}

/// Caches a resolved client, retrying while the host reports it as missing.
///
/// A failed resolution is not cached: the host registers some interfaces after
/// the plugins are loaded, so a plugin that asks too early must be able to ask
/// again. Only a successful resolution is remembered.
fn cached<C: InterfaceClient>(
  cell: &'static OnceLock<Option<C>>,
) -> Option<&'static C> {
  if let Some(client) = cell.get() {
    return client.as_ref();
  }

  if let Ok(client) = resolve::<C>() {
    let _ = cell.set(Some(client));
  }

  cell.get().and_then(Option::as_ref)
}

fn logging() -> Option<&'static LoggingClient> {
  static LOGGING: OnceLock<Option<LoggingClient>> = OnceLock::new();

  cached(&LOGGING)
}

fn events() -> Option<&'static EventsClient> {
  static EVENTS: OnceLock<Option<EventsClient>> = OnceLock::new();

  cached(&EVENTS)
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

/// Resolves the metrics interface, bypassing the built-in caches.
pub(crate) fn metrics() -> Option<&'static host_abi::MetricsClient> {
  static METRICS: OnceLock<Option<host_abi::MetricsClient>> = OnceLock::new();

  cached(&METRICS)
}
