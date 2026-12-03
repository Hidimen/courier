#![allow(clippy::missing_safety_doc)]
/// Contract version shared by the host and its plugins.
///
/// Any change to the layout of [`HostVTable`], [`PluginVTable`] or the
/// signatures in [`logging`] must bump this value. Plugins export it through
/// `__courier_api_version`, and the host refuses plugins that do not match.
pub const API_VERSION: u32 = 5;

/// Name of the plugin symbol that reports [`API_VERSION`].
pub const API_VERSION_SYMBOL: &[u8] = b"__courier_api_version\0";

mod host;
pub mod logging;
pub mod plugin;
mod string;

pub use host::HostVTable;
pub use plugin::PluginVTable;
pub use string::OwnedString;
