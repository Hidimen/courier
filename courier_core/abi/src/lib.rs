#![allow(clippy::missing_safety_doc)]

mod abi;
mod bytes;
mod event;
mod host;
pub mod logging;
pub mod plugin;
mod string;

pub use abi::{ABI_VERSION, BytesRef, ENTRY_SYMBOL, Status, StrRef};
pub use bytes::OwnedBytes;
pub use event::{HostEvents, PluginEvents, ServerStart, ServerStop};
pub use host::HostApi;
pub use logging::{HostLogging, Level};
pub use plugin::{
  PluginEntry, PluginHooks, PluginInfo, PluginInstance, PluginVTable,
};
pub use string::OwnedString;
