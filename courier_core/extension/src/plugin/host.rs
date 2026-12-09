//! The services lent to one plugin.

use std::{ffi::c_void, sync::Arc};

use abi::{
  ABI_VERSION, InterfaceId, InterfaceRef, ServiceRegistration, Status,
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
  namespace: &'static str,
}

impl Logging for PluginLogger {
  fn log(&self, level: Level, msg: &str) {
    let Some(logger) = Logger::instance() else {
      return;
    };

    logger.log(Record::new(
      LogLevel::from(level as u32),
      self.namespace,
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

/// Host state a plugin's callbacks need, kept opaque to the plugin.
pub(crate) struct PluginHostState {
  services: Arc<ServiceRegistry>,
  logging: LoggingRegistration<PluginLogger>,
  events: EventsRegistration<EventBridge>,
}

impl PluginHostState {
  /// Builds the host state handed to a single plugin.
  ///
  /// The namespace is leaked on purpose: log records are rendered
  /// asynchronously and may outlive the module that produced them.
  pub(crate) fn new(name: &str, services: Arc<ServiceRegistry>) -> Box<Self> {
    let namespace: &'static str =
      Box::leak(format!("{PREFIX}/{name}").into_boxed_str());

    Box::new(Self {
      services,
      logging: LoggingRegistration::new(PluginLogger { namespace }),
      events: EventsRegistration::new(EventBridge { source: name.to_owned() }),
    })
  }

  /// Returns the root service handed to the plugin.
  pub(crate) fn host_service(&self) -> HostService {
    HostService {
      abi_version: ABI_VERSION,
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

    let interface = if id == host_abi::LOGGING_ID {
      state.logging.interface()
    } else if id == host_abi::EVENTS_ID {
      state.events.interface()
    } else {
      return state.services.resolve(id, out);
    };

    if interface.header.is_null() {
      return Status::Failed;
    }

    // SAFETY: the registration keeps the header alive.
    let header = unsafe { &*interface.header };

    if header.abi_version != ABI_VERSION || header.id != id {
      return Status::Failed;
    }

    // SAFETY: the caller provided a valid `out` pointer.
    unsafe { out.write(interface) };

    Status::Ok
  }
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

    assert!(!interface.header.is_null());
    assert_eq!(unsafe { (*interface.header).id }, host_abi::LOGGING_ID);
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
