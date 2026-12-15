//! Delivers host events to the plugins that handle them.

use std::{
  ffi::c_void,
  sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicU64, Ordering},
  },
};

use abi::{
  PluginEvents, ServerStart as PluginServerStart,
  ServerStop as PluginServerStop, Status,
};
use event::{
  Dispatcher,
  events::{ServerStart, ServerStop},
  listener::ListenerId,
};
use logger::error;

/// The instance one plugin registered for delivery, behind the guard that
/// keeps it alive during a call.
///
/// A dispatcher holds the read guard for the duration of a callback, so taking
/// the write guard is enough to prove no callback is running any more. The
/// module uses that to destroy the instance safely after detaching.
pub(crate) struct EventSlot {
  instance: RwLock<Option<*mut c_void>>,
  events: PluginEvents,
}

// SAFETY: the instance is only reached through the guard, and the module that
// owns it takes the write guard before destroying it.
unsafe impl Send for EventSlot {}
unsafe impl Sync for EventSlot {}

impl EventSlot {
  pub(crate) fn new(instance: *mut c_void, events: PluginEvents) -> Self {
    Self { instance: RwLock::new(Some(instance)), events }
  }

  /// Waits for any in-flight callback, then hands the instance over.
  ///
  /// Returns `None` when the instance was already taken. After this returns no
  /// callback can reach the instance again.
  pub(crate) fn take(&self) -> Option<*mut c_void> {
    let mut instance = self.instance.write().ok()?;

    instance.take()
  }

  fn call<T>(
    &self, slot: impl Fn(&PluginEvents) -> Slots<T>, payload: impl Fn() -> T,
  ) -> Option<Status> {
    let call = slot(&self.events)?;
    let instance = self.instance.read().ok()?;
    let instance = (*instance)?;

    // SAFETY: the read guard is held for the whole call, so `take` cannot have
    // destroyed the instance yet, and the slot outlives every dispatch because
    // the entry holding it is removed before the module drops it.
    Some(unsafe { call(instance, payload()) })
  }
}

/// One plugin registered for event delivery.
struct Entry {
  id: u64,
  name: String,
  slot: Arc<EventSlot>,
}

/// Routes host events to the plugins handling them.
///
/// Delivery happens on the dispatcher task itself: there is no per-plugin
/// queue or thread. A handler must therefore be fast and must never block.
pub(crate) struct EventRouter {
  entries: RwLock<Vec<Entry>>,
  next_id: AtomicU64,
  /// Ids of the bus listeners this router installed, so
  /// [`uninstall`](Self::uninstall) can take them back.
  listeners: Mutex<Vec<ListenerId>>,
}

impl EventRouter {
  pub(crate) fn new() -> Self {
    Self {
      entries: RwLock::new(Vec::new()),
      next_id: AtomicU64::new(1),
      listeners: Mutex::new(Vec::new()),
    }
  }

  /// Hooks the router into the event bus, once per process.
  ///
  /// The listener ids are kept so the router can remove itself from the bus
  /// again; a router that stayed installed would accumulate a listener per
  /// instance and deliver every event once per stale router.
  pub(crate) fn install(self: &Arc<Self>) {
    let Some(bus) = Dispatcher::try_get_instance() else {
      return;
    };

    let Ok(mut listeners) = self.listeners.lock() else {
      return;
    };

    if !listeners.is_empty() {
      return;
    }

    let router = Arc::clone(self);
    listeners.push(bus.on::<ServerStart, _>(move |event| {
      router.server_start(event);
    }));

    let router = Arc::clone(self);
    listeners.push(bus.on::<ServerStop, _>(move |event| {
      router.server_stop(event);
    }));
  }

  /// Removes the router's listeners from the event bus.
  ///
  /// Calling it more than once is a no-op.
  pub(crate) fn uninstall(&self) {
    let Some(bus) = Dispatcher::try_get_instance() else {
      return;
    };

    let Ok(mut listeners) = self.listeners.lock() else {
      return;
    };

    for id in listeners.drain(..) {
      bus.unregister(id);
    }
  }

  /// Registers a plugin for delivery and returns its id and slot.
  ///
  /// The caller keeps the slot so it can stop delivery and wait for in-flight
  /// callbacks before destroying the instance. A plugin that handles no event
  /// still gets a slot — the instance has to be reachable for `take` — but no
  /// entry, so it is not visited on every dispatch.
  pub(crate) fn attach(
    &self, name: &str, instance: *mut c_void, events: PluginEvents,
  ) -> (u64, Arc<EventSlot>) {
    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
    let relevant = !events.is_empty();
    let slot = Arc::new(EventSlot::new(instance, events));

    if relevant && let Ok(mut entries) = self.entries.write() {
      entries.push(Entry {
        id,
        name: name.to_owned(),
        slot: Arc::clone(&slot),
      });
    }

    (id, slot)
  }

  /// Stops delivery to a plugin.
  ///
  /// The entry is removed immediately; callbacks already running are waited
  /// for by [`EventSlot::take`], not by this method.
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
    // The targets are cloned out first and the read guard is released before
    // any plugin code runs: a handler that attaches or detaches a plugin would
    // otherwise wait for a lock this loop holds. Delivery itself stays serial —
    // the bus hands one event to one task, and plugins run in the order they
    // were attached.
    let targets = {
      let Ok(entries) = self.entries.read() else {
        return;
      };

      entries
        .iter()
        .map(|entry| (Arc::clone(&entry.slot), entry.name.clone()))
        .collect::<Vec<_>>()
    };

    for (target, name) in targets {
      let Some(status) = target.call(&slot, &payload) else {
        continue;
      };

      if status != Status::Ok {
        error!(
          namespace = "plugin",
          "Plugin `{}` failed to handle an event: {status}", name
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

  // Every test gets its own counter: the tests run in parallel and share no
  // state through the router.
  static ATTACHED: AtomicUsize = AtomicUsize::new(0);
  static TAKEN: AtomicUsize = AtomicUsize::new(0);
  static SILENT: AtomicUsize = AtomicUsize::new(0);

  unsafe extern "C" fn count_attached(
    _instance: *mut c_void, _event: PluginServerStart,
  ) -> Status {
    ATTACHED.fetch_add(1, Ordering::SeqCst);

    Status::Ok
  }

  unsafe extern "C" fn count_taken(
    _instance: *mut c_void, _event: PluginServerStart,
  ) -> Status {
    TAKEN.fetch_add(1, Ordering::SeqCst);

    Status::Ok
  }

  unsafe extern "C" fn count_silent(
    _instance: *mut c_void, _event: PluginServerStart,
  ) -> Status {
    SILENT.fetch_add(1, Ordering::SeqCst);

    Status::Ok
  }

  fn events(
    slot: unsafe extern "C" fn(*mut c_void, PluginServerStart) -> Status,
  ) -> PluginEvents {
    PluginEvents { server_start: Some(slot), server_stop: None }
  }

  #[test]
  fn delivers_to_attached_plugins_only() {
    let router = EventRouter::new();
    let (id, _slot) =
      router.attach("demo", std::ptr::null_mut(), events(count_attached));

    router.server_start(&ServerStart { time: 1 });
    assert_eq!(ATTACHED.load(Ordering::SeqCst), 1);

    router.detach(id);
    router.server_start(&ServerStart { time: 2 });
    assert_eq!(ATTACHED.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn a_plugin_without_events_is_not_visited() {
    let router = EventRouter::new();
    let empty = PluginEvents { server_start: None, server_stop: None };
    let (id, slot) = router.attach("silent", std::ptr::null_mut(), empty);

    // A registered neighbour proves the dispatch really ran.
    router.attach("loud", std::ptr::null_mut(), events(count_silent));
    router.server_start(&ServerStart { time: 1 });

    assert_eq!(SILENT.load(Ordering::SeqCst), 1);

    // The slot still owns the instance, so the module can release it.
    assert!(slot.take().is_some());
    router.detach(id);
  }

  #[test]
  fn a_taken_slot_is_never_called() {
    let router = EventRouter::new();
    let (id, slot) =
      router.attach("demo", std::ptr::null_mut(), events(count_taken));

    assert!(slot.take().is_some());
    assert!(slot.take().is_none());

    router.detach(id);
    router.server_start(&ServerStart { time: 1 });

    assert_eq!(TAKEN.load(Ordering::SeqCst), 0);
  }
}
