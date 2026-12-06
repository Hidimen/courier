//! Delivers host events to the plugins that handle them.

use std::{
  ffi::c_void,
  sync::{
    Arc, RwLock,
    atomic::{AtomicU64, Ordering},
  },
};

use event::{
  Dispatcher,
  events::{ServerStart, ServerStop},
};
use logger::error;
use plugin_contract::{
  PluginEvents, ServerStart as PluginServerStart,
  ServerStop as PluginServerStop, Status,
};

/// One plugin registered for event delivery.
struct Entry {
  id: u64,
  name: String,
  instance: *mut c_void,
  events: PluginEvents,
}

// SAFETY: the instance is only used while the owning module keeps it alive;
// the entry is removed before the module destroys the instance, and removal
// takes the write lock, which waits for any in-flight call.
unsafe impl Send for Entry {}
unsafe impl Sync for Entry {}

/// Routes host events to the plugins handling them.
///
/// Delivery happens on the dispatcher task itself: there is no per-plugin
/// queue or thread. A handler must therefore be fast and must never block.
pub(crate) struct EventRouter {
  entries: RwLock<Vec<Entry>>,
  next_id: AtomicU64,
}

impl EventRouter {
  pub(crate) fn new() -> Self {
    Self { entries: RwLock::new(Vec::new()), next_id: AtomicU64::new(1) }
  }

  /// Hooks the router into the event bus, once per process.
  pub(crate) fn install(self: &Arc<Self>) {
    let Some(bus) = Dispatcher::try_get_instance() else {
      return;
    };

    let router = Arc::clone(self);
    let _ = bus.on::<ServerStart, _>(move |event| {
      router.server_start(event);
    });

    let router = Arc::clone(self);
    let _ = bus.on::<ServerStop, _>(move |event| {
      router.server_stop(event);
    });
  }

  /// Registers a plugin for delivery and returns its id.
  pub(crate) fn attach(
    &self, name: &str, instance: *mut c_void, events: PluginEvents,
  ) -> u64 {
    let id = self.next_id.fetch_add(1, Ordering::Relaxed);

    if let Ok(mut entries) = self.entries.write() {
      entries.push(Entry { id, name: name.to_owned(), instance, events });
    }

    id
  }

  /// Stops delivery to a plugin.
  ///
  /// Takes the write lock, so an in-flight handler finishes before this
  /// returns.
  pub(crate) fn detach(&self, id: u64) {
    if let Ok(mut entries) = self.entries.write() {
      entries.retain(|entry| entry.id != id);
    }
  }

  fn server_start(&self, event: &ServerStart) {
    let time = event.time;

    self.dispatch(|events| events.server_start, || PluginServerStart { time });
  }

  fn server_stop(&self, event: &ServerStop) {
    let time = event.time;

    self.dispatch(|events| events.server_stop, || PluginServerStop { time });
  }

  fn dispatch<T>(
    &self, slot: impl Fn(&PluginEvents) -> Slots<T>, payload: impl Fn() -> T,
  ) {
    let Ok(entries) = self.entries.read() else {
      return;
    };

    for entry in entries.iter() {
      let Some(call) = slot(&entry.events) else {
        continue;
      };

      // SAFETY: the entry is alive while the read lock is held, and the
      // module detaches it before destroying the instance.
      let status = unsafe { call(entry.instance, payload()) };

      if status != Status::Ok {
        error!(
          namespace = "plugin",
          "Plugin `{}` failed to handle an event: {status}", entry.name
        );
      }
    }
  }
}

type Slots<T> = Option<unsafe extern "C" fn(*mut c_void, T) -> Status>;

#[cfg(test)]
mod tests {
  use std::sync::atomic::{AtomicUsize, Ordering};

  use super::*;

  static CALLS: AtomicUsize = AtomicUsize::new(0);

  unsafe extern "C" fn on_start(
    _instance: *mut c_void, _event: PluginServerStart,
  ) -> Status {
    CALLS.fetch_add(1, Ordering::SeqCst);

    Status::Ok
  }

  fn events() -> PluginEvents {
    PluginEvents { server_start: Some(on_start), server_stop: None }
  }

  #[test]
  fn delivers_to_attached_plugins_only() {
    let router = EventRouter::new();
    let id = router.attach("demo", std::ptr::null_mut(), events());

    router.server_start(&ServerStart { time: 1 });
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);

    router.detach(id);
    router.server_start(&ServerStart { time: 2 });
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
  }
}
