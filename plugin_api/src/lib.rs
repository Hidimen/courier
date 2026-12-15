#![allow(clippy::type_complexity)]
//! The API a plugin uses to talk to the Courier host.
//!
//! A plugin is a type implementing [`Plugin`], annotated with the
//! [`plugin`] attribute. Everything crossing the ABI is
//! generated; the author writes ordinary Rust:
//!
//! ```ignore
//! use plugin_api::{Plugin, event, info, marquage::data::Value};
//!
//! struct Watcher;
//!
//! #[plugin_api::plugin]
//! impl Plugin for Watcher {
//!   type Config = Value;
//!   const NAME: &'static str = "watcher";
//!   const DESCRIPTION: &'static str = "Watches the lifecycle";
//!   const VERSION: &'static str = "0.1.0";
//!
//!   fn init(config: Value) -> Self {
//!     let _ = config;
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
//! The host handle, interface refs and VTable types are implementation
//! details: plugins use [`mod@event`], the logging macros and the Rust API crates
//! of the interfaces they consume.
//!
//! ABI types are deliberately not reachable from the crate root:
//!
//! ```compile_fail
//! use plugin_api::PluginVTable;
//! ```
//!
//! ```compile_fail
//! use plugin_api::services;
//! ```

pub mod event;
mod host;
#[macro_use]
mod logging;
pub mod metrics;
mod plugin;

// The trampolines rely on `catch_unwind` to turn a plugin panic into
// `Status::Panicked`. With `panic = "abort"` the process dies instead, so the
// guard cannot be honoured and the build is rejected.
#[cfg(not(panic = "unwind"))]
compile_error!(
  "this crate must be built with `panic = \"unwind\"`: the ABI panic guard \
   requires unwinding"
);

pub use abi::{ServerStart, ServerStop};
pub use event::{EmitError, emit};
pub use host_abi::Level;
pub use marquage;
pub use metrics::*;
pub use plugin::Plugin;
pub use plugin_macro::plugin;

/// Runtime glue used by generated code and interface API crates.
///
/// Not part of the public plugin API: names here may change with the ABI.
#[doc(hidden)]
pub mod __private {
  pub use abi::{
    ABI_VERSION, InterfaceClient, PluginHooks, PluginInfo, PluginVTable,
    Status, StrRef, plugin_signature,
  };
  pub use host_abi::{EventsClient, LoggingClient};

  pub use crate::event::plugin_events as __events;
  pub use crate::host::install as __install_host;
  pub use crate::host::resolve;
  pub use crate::plugin::{
    __create, __destroy, __info, __on_load, __on_unload,
  };
}

/// Forwards a record to the host; used by the logging macros.
#[doc(hidden)]
pub fn __log(level: Level, msg: impl Into<String>) {
  host::log(level, &msg.into());
}
