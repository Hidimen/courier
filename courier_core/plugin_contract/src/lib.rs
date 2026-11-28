#![allow(clippy::missing_safety_doc)]
pub const API_VERSION: u32 = 1;

pub mod plugin;
mod host;
pub mod logging;

pub use plugin::PluginVTable;
pub use host::HostVTable;