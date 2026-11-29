#![allow(clippy::missing_safety_doc)]
pub const API_VERSION: u32 = 1;

mod host;
pub mod logging;
pub mod plugin;

pub use host::HostVTable;
pub use plugin::PluginVTable;
