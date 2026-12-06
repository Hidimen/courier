//! Event registration and custom-event publishing.

use std::{
  any::{Any, TypeId},
  collections::HashMap,
  ffi::c_void,
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
  },
};

use plugin_contract::Status;

type Handler = Arc<dyn Fn(&dyn Any) + Send + Sync>;

static HANDLERS: OnceLock<Mutex<HashMap<TypeId, Vec<(u64, Handler)>>>> =
  OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn handlers() -> &'static Mutex<HashMap<TypeId, Vec<(u64, Handler)>>> {
  HANDLERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registers a handler for host events of type `E`.
///
/// The handler runs on the host's event task, so it must not block. Mutable
/// state is shared the same way as with the host's own listener API, for
/// example through an `Arc<Mutex<_>>` captured by the closure.
///
/// # Examples
///
/// ```rust
/// use plugin_api::{ServerStart, event};
///
/// let id = event::on(|event: &ServerStart| {
///   let _ = event.time;
/// });
///
/// event::off(id);
/// ```
pub fn on<E: 'static>(handler: impl Fn(&E) + Send + Sync + 'static) -> u64 {
  let erased: Handler = Arc::new(move |event: &dyn Any| {
    if let Some(event) = event.downcast_ref::<E>() {
      handler(event);
    }
  });

  let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);

  if let Ok(mut handlers) = handlers().lock() {
    handlers.entry(TypeId::of::<E>()).or_default().push((id, erased));
  }

  id
}

/// Removes the handler registered under `id`.
///
/// Unknown ids are ignored.
///
/// # Examples
///
/// ```rust
/// use plugin_api::event;
///
/// event::off(42);
/// ```
pub fn off(id: u64) {
  if let Ok(mut handlers) = handlers().lock() {
    for list in handlers.values_mut() {
      list.retain(|(handler, _)| *handler != id);
    }
  }
}

/// Publishes an event defined by the plugin.
///
/// The topic and the payload move to the host, which owns and releases both.
/// # Examples
///
/// ```rust
/// use plugin_api::{Status, event};
///
/// assert_eq!(event::emit("plugin:demo:ready", Vec::new()), Status::Unsupported);
/// ```
pub fn emit(topic: &str, payload: impl Into<Vec<u8>>) -> Status {
  super::host::emit(topic, payload.into())
}

/// Runs every handler registered for the event's type.
fn dispatch(event: &dyn Any) {
  let Ok(handlers) = handlers().lock() else {
    return;
  };

  if let Some(list) = handlers.get(&event.type_id()) {
    for (_, handler) in list {
      handler(event);
    }
  }
}

macro_rules! __define_events {
  ($($name:ident { $($field:ident : $ty:ty),* $(,)? } => $slot:ident),* $(,)?) => {
    $(
      /// Trampoline the host calls for one event type.
      #[doc(hidden)]
      pub unsafe extern "C" fn $slot(
        _instance: *mut c_void,
        event: ::plugin_contract::$name,
      ) -> ::plugin_contract::Status {
        dispatch(&event);

        ::plugin_contract::Status::Ok
      }
    )*

    /// Builds the event table for the plugin vtable.
    ///
    /// Every slot is populated: whether a handler is registered is known at
    /// run time, not at compile time.
    #[doc(hidden)]
    pub const fn plugin_events() -> ::plugin_contract::PluginEvents {
      ::plugin_contract::PluginEvents {
        $($slot: Some($slot),)*
      }
    }
  };
}

::plugin_contract::for_each_event!(__define_events);

/// Triggers an event from a plugin.
///
/// # Examples
///
/// ```rust
/// plugin_api::event!("plugin:demo:ready");
/// plugin_api::event!("plugin:demo:count", 1u64.to_le_bytes());
/// ```
#[macro_export]
macro_rules! event {
  ($topic:expr $(,)?) => {
    $crate::event::emit($topic, ::std::vec::Vec::new())
  };
  ($topic:expr, $payload:expr $(,)?) => {
    $crate::event::emit($topic, $payload)
  };
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::AtomicUsize;

  use super::*;
  use crate::ServerStart;

  #[test]
  fn a_registered_handler_receives_the_event() {
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = seen.clone();

    let id = on(move |event: &ServerStart| {
      assert_eq!(event.time, 7);

      counter.fetch_add(1, Ordering::SeqCst);
    });

    dispatch(&ServerStart { time: 7 });
    assert_eq!(seen.load(Ordering::SeqCst), 1);

    off(id);
    dispatch(&ServerStart { time: 7 });
    assert_eq!(seen.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn unregistered_events_are_ignored() {
    dispatch(&crate::ServerStop { time: 1 });
  }

  #[test]
  fn the_event_table_is_fully_populated() {
    let events = plugin_events();

    assert!(events.server_start.is_some());
    assert!(events.server_stop.is_some());
  }
}
