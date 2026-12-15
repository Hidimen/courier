//! The services lent to one plugin.

use std::{ffi::c_void, sync::Arc};

use abi::{
  ABI_VERSION, InterfaceId, InterfaceRef, ServiceRegistration, Status,
  check_header,
};
use event::{Dispatcher, Dynamic};
use host_abi::{
  Events, EventsRegistration, HostService, Level, Logging, LoggingRegistration,
};
use logger::{Level as LogLevel, Logger, Record};

use crate::service::ServiceRegistry;

const PREFIX: &str = "plugin";

/// Log records a plugin sends to the host.
pub(crate) struct PluginLogger {
  namespace: String,
}

impl Logging for PluginLogger {
  fn log(&self, level: Level, msg: &str) {
    let Some(logger) = Logger::instance() else {
      return;
    };

    logger.log(Record::new(
      LogLevel::from(level as u32),
      self.namespace.clone(),
      msg.to_owned(),
    ));
  }
}

/// Custom events a plugin publishes to the host.
pub(crate) struct EventBridge {
  source: String,
}

impl Events for EventBridge {
  fn emit(&self, topic: &str, payload: &[u8]) -> Status {
    let Some(bus) = Dispatcher::try_get_instance() else {
      return Status::Unsupported;
    };

    let event = Dynamic::new(topic.to_owned(), payload.to_vec())
      .with_source(self.source.clone());

    match bus.emit(event) {
      Ok(()) => Status::Ok,
      Err(_) => Status::Failed,
    }
  }
}

/// Reads one of the per-plugin interfaces out of the state that owns it.
type Resolver = unsafe fn(&PluginHostState) -> InterfaceRef;

/// One interface this state provides: its id, its declaration signature and
/// how to read it out of the state.
struct Provided {
  id: InterfaceId,
  signature: u64,
  read: Resolver,
}

/// Host state a plugin's callbacks need, kept opaque to the plugin.
pub(crate) struct PluginHostState {
  services: Arc<ServiceRegistry>,
  logging: LoggingRegistration<PluginLogger>,
  events: EventsRegistration<EventBridge>,
  /// The per-plugin interfaces, keyed by id.
  ///
  /// Adding a host interface is one entry here instead of one branch in the
  /// resolver, which used to repeat the same check for every interface.
  table: [Provided; 2],
}

impl PluginHostState {
  /// Builds the host state handed to a single plugin.
  ///
  /// The namespace is owned by the state instead of being leaked: a record
  /// keeps its own copy of the namespace it was built with, so a log record
  /// outliving this state is safe.
  pub(crate) fn new(name: &str, services: Arc<ServiceRegistry>) -> Box<Self> {
    let namespace = format!("{PREFIX}/{name}");

    Box::new(Self {
      services,
      logging: LoggingRegistration::new(PluginLogger { namespace }),
      events: EventsRegistration::new(EventBridge { source: name.to_owned() }),
      table: [
        Provided {
          id: host_abi::LOGGING_ID,
          signature: host_abi::LOGGING_SIGNATURE,
          read: read_logging as Resolver,
        },
        Provided {
          id: host_abi::EVENTS_ID,
          signature: host_abi::EVENTS_SIGNATURE,
          read: read_events as Resolver,
        },
      ],
    })
  }

  /// Returns the root service handed to the plugin.
  pub(crate) fn host_service(&self) -> HostService {
    HostService {
      abi_version: ABI_VERSION,
      signature: host_abi::host_signature(),
      ctx: (self as *const Self).cast_mut().cast(),
      resolve: Self::resolve,
    }
  }

  unsafe extern "C" fn resolve(
    ctx: *mut c_void, id: InterfaceId, out: *mut InterfaceRef,
  ) -> Status {
    if ctx.is_null() || out.is_null() {
      return Status::Failed;
    }

    // SAFETY: `ctx` is the state pointer built by `host_service`, echoed back
    // unchanged as the contract requires.
    let state = unsafe { &*ctx.cast::<Self>() };

    let Some(provided) = state.table.iter().find(|entry| entry.id == id) else {
      return state.services.resolve(id, out);
    };

    // SAFETY: the table only names interfaces this state owns, and the state
    // outlives every call the plugin makes.
    let interface = unsafe { (provided.read)(state) };
    let header = interface.header();

    if header.is_null() {
      return Status::Failed;
    }

    // SAFETY: the registration keeps the header alive.
    let header = unsafe { &*header };

    // The registration was built by this binary, so a mismatch here means the
    // crate was mixed with a differently built one; refuse instead of handing
    // out a table the plugin would cast to its own layout.
    if !check_header(header, provided.id, provided.signature) {
      return Status::Failed;
    }

    // SAFETY: the caller provided a valid `out` pointer.
    unsafe { out.write(interface) };

    Status::Ok
  }
}

/// Reads the logging interface out of the state that owns it.
///
/// # Safety
///
/// `state` must be the one whose `table` names this resolver.
unsafe fn read_logging(state: &PluginHostState) -> InterfaceRef {
  // SAFETY: forwarded from the caller.
  unsafe { state.logging.interface() }
}

/// Reads the event interface out of the state that owns it.
///
/// # Safety
///
/// `state` must be the one whose `table` names this resolver.
unsafe fn read_events(state: &PluginHostState) -> InterfaceRef {
  // SAFETY: forwarded from the caller.
  unsafe { state.events.interface() }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn resolves_the_per_plugin_services() {
    let state = PluginHostState::new("demo", Arc::new(ServiceRegistry::new()));
    let host = state.host_service();

    let mut out = std::mem::MaybeUninit::<InterfaceRef>::uninit();
    let status = unsafe {
      (host.resolve)(host.ctx, host_abi::LOGGING_ID, out.as_mut_ptr())
    };

    assert_eq!(status, Status::Ok);

    let interface = unsafe { out.assume_init() };

    assert!(!interface.header().is_null());
    assert_eq!(unsafe { (*interface.header()).id }, host_abi::LOGGING_ID);
  }

  #[test]
  fn unknown_interfaces_are_unsupported() {
    let state = PluginHostState::new("demo", Arc::new(ServiceRegistry::new()));
    let host = state.host_service();

    let mut out = std::mem::MaybeUninit::<InterfaceRef>::uninit();
    let status = unsafe {
      (host.resolve)(
        host.ctx,
        InterfaceId::from_name("test.missing"),
        out.as_mut_ptr(),
      )
    };

    assert_eq!(status, Status::Unsupported);
  }
}
