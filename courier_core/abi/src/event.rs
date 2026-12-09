//! Events crossing the plugin boundary.

use std::ffi::c_void;

use crate::abi::Status;

macro_rules! define_event {
  ($($name:ident { $($field:ident : $ty:ty),* $(,)? } => $slot:ident),* $(,)?) => {
    $(
      /// An event published by the host.
      #[repr(C)]
      #[derive(Debug)]
      pub struct $name {
        $(pub $field: $ty,)*
      }
    )*
  };
}

macro_rules! define_events {
  ($($name:ident { $($field:ident : $ty:ty),* $(,)? } => $slot:ident),* $(,)?) => {
    /// Callbacks a plugin implements, one slot per host event.
    ///
    /// A `None` slot means the plugin does not handle that event; the host
    /// never calls it.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct PluginEvents {
      $(
        pub $slot: Option<
          unsafe extern "C" fn(instance: *mut c_void, event: $name) -> Status,
        >,
      )*
    }
  };
}

/// Lists every event that crosses the plugin boundary.
///
/// The list is the single source of truth: the payload structs, the
/// [`PluginEvents`] table and the helpers generated from it all come from
/// here. Adding an event means adding one line.
///
/// # Examples
///
/// ```rust
/// macro_rules! count {
///   ($($name:ident { $($field:ident : $ty:ty),* } => $slot:ident),* $(,)?) => {
///     0 $(+ { let _ = stringify!($name); 1 })*
///   };
/// }
///
/// assert_eq!(abi::for_each_event!(count), 2);
/// ```
#[macro_export]
macro_rules! for_each_event {
  ($mac:ident) => {
    $mac! {
      ServerStart { time: i64 } => server_start,
      ServerStop { time: i64 } => server_stop,
    }
  };
}

for_each_event!(define_event);
for_each_event!(define_events);
