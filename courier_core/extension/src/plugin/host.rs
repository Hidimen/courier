//! The services lent to one plugin.

use std::ffi::c_void;

use event::{Dispatcher, Dynamic};
use logger::{Level as LogLevel, Logger, Record};
use plugin_contract::{
  HostApi, HostEvents, HostLogging, Level, OwnedBytes, OwnedString, Status,
  StrRef,
};

const PREFIX: &str = "plugin";
const FALLBACK_NAMESPACE: &str = "plugin";

/// Host state a plugin's callbacks need, kept opaque to the plugin.
pub(crate) struct HostState {
  namespace: &'static str,
  source: String,
}

/// Builds the host services handed to a single plugin.
///
/// The namespace is leaked on purpose: log records are rendered
/// asynchronously and may outlive the module that produced them.
pub(crate) fn build_host(name: &str) -> (Box<HostState>, HostApi) {
  let namespace: &'static str =
    Box::leak(format!("{PREFIX}/{name}").into_boxed_str());

  let state = Box::new(HostState { namespace, source: name.to_owned() });
  let context = (&*state as *const HostState).cast_mut().cast();

  let api = HostApi {
    ctx: context,
    logging: HostLogging { log },
    events: HostEvents { emit },
  };

  (state, api)
}

unsafe extern "C" fn log(ctx: *mut c_void, level: Level, msg: StrRef) {
  let Some(logger) = Logger::instance() else {
    return;
  };

  let namespace = if ctx.is_null() {
    FALLBACK_NAMESPACE
  } else {
    // SAFETY: `ctx` is the context built by `build_host`, echoed back
    // unchanged as the contract requires.
    unsafe { (*ctx.cast::<HostState>()).namespace }
  };

  // The text is lent to the host, which copies what it keeps.
  let text = unsafe { msg.as_str() };

  logger.log(Record::new(
    LogLevel::from(level as u32),
    namespace,
    text.to_owned(),
  ));
}

unsafe extern "C" fn emit(
  ctx: *mut c_void, topic: OwnedString, payload: OwnedBytes,
) -> Status {
  let Some(bus) = Dispatcher::try_get_instance() else {
    return Status::Unsupported;
  };

  let source = if ctx.is_null() {
    None
  } else {
    // SAFETY: as in `log`.
    Some(unsafe { (*ctx.cast::<HostState>()).source.clone() })
  };

  let event = Dynamic::new(topic.into_string(), payload.into_vec());
  let event = match source {
    Some(source) => event.with_source(source),
    None => event,
  };

  match bus.emit(event) {
    Ok(()) => Status::Ok,
    Err(_) => Status::Failed,
  }
}
