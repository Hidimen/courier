#![allow(clippy::type_complexity)]
//! The API a plugin uses to talk to the Courier host.
//!
//! A plugin is a type implementing [`Plugin`], annotated with the
//! [`plugin`](crate::plugin) attribute. Everything crossing the ABI is
//! generated; the author writes ordinary Rust:
//!
//! ```ignore
//! use plugin_api::{Plugin, event, info};
//!
//! struct Watcher;
//!
//! #[plugin_api::plugin]
//! impl Plugin for Watcher {
//!   const NAME: &'static str = "watcher";
//!   const DESCRIPTION: &'static str = "Watches the lifecycle";
//!   const VERSION: &'static str = "0.1.0";
//!
//!   fn init() -> Self {
//!     Self
//!   }
//!
//!   fn on_load(&mut self) {
//!     event::on(|event: &ServerStart| {
//!       info!("server started at {}", event.time);
//!     });
//!   }
//! }
//! ```
//!
//! The host handle is never part of the public surface: events go through
//! [`event`], logs through the macros, and both are no-ops until the host
//! installs itself.

pub mod event;
mod host;
#[macro_use]
mod logging;
mod plugin;

pub use event::emit;
pub use plugin::Plugin;
pub use plugin_contract::{
  ABI_VERSION, Level, OwnedBytes, OwnedString, PluginHooks, PluginInfo,
  PluginVTable, ServerStart, ServerStop, Status, StrRef,
};
pub use plugin_macro::plugin;

#[doc(hidden)]
pub use event::plugin_events as __events;
#[doc(hidden)]
pub use host::install as __install_host;
#[doc(hidden)]
pub use plugin::{__create, __destroy, __info, __on_load, __on_unload};

/// Forwards a record to the host; used by the logging macros.
#[doc(hidden)]
pub fn __log(level: Level, msg: impl Into<String>) {
  host::log(level, &msg.into());
}
