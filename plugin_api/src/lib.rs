//! The API a plugin uses to talk to the Courier host.
//!
//! A plugin is a type implementing [`Plugin`], annotated with the [`plugin`]
//! attribute. The attribute generates the single entry point the host resolves
//! (`__courier_plugin_main`), installs the host through [`init`] and hands it
//! the plugin's [`PluginInner`] together with C-ABI lifecycle thunks. Nothing
//! in the author's code mentions the C ABI.
//!
//! ```ignore
//! use plugin_api::{Plugin, info};
//!
//! struct Echo;
//!
//! #[plugin_api::plugin]
//! impl Plugin for Echo {
//!   const NAME: &'static str = "echo";
//!   const DESCRIPTION: &'static str = "Echoes every message back";
//!   const VERSION: &'static str = "0.1.0";
//!
//!   fn on_load() {
//!     info!("echo plugin loaded");
//!   }
//! }
//! ```
//!
//! Once loaded, the plugin logs through the [`trace!`](crate::trace),
//! [`debug!`](crate::debug), [`info!`](crate::info), [`warn!`](crate::warn),
//! [`error!`](crate::error) and [`fatal!`](crate::fatal) macros.
//!
//! Everything in the raw contract ([`HostVTable`], [`PluginVTable`],
//! [`plugin_contract::logging::Log`]) is re-exported, so a plugin only depends
//! on this crate. The contract types stay `unsafe` to build by hand; this crate
//! is the safe surface on top of them.

mod host;
mod level;
#[macro_use]
mod macros;
mod plugin;
mod vtable;

pub use host::{Host, InitError, init, log};
pub use level::Level;
pub use plugin::{Plugin, PluginInner};
pub use plugin_contract::{API_VERSION, HostVTable, PluginVTable};
pub use plugin_macro::plugin;

#[doc(hidden)]
pub use vtable::{__guard, __to_vtable};
