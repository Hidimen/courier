//! The static description a plugin exports.

use std::ffi::c_void;

use crate::{
  abi::{Status, StrRef},
  event::PluginEvents,
  host::HostApi,
};

/// An opaque plugin instance created by the host.
///
/// The host never dereferences it: it only hands it back to the callbacks,
/// which know what it refers to. The plugin releases it through `destroy`.
pub type PluginInstance = *mut c_void;

/// Identity a plugin reports to the host.
///
/// Every string is borrowed from the plugin's static data and stays valid for
/// as long as the library is loaded; the host copies what it keeps.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginInfo {
  pub name: StrRef,
  pub version: StrRef,
  pub description: StrRef,
}

/// Lifecycle callbacks a plugin may implement.
///
/// A missing callback is `None`; the host never calls a null pointer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginHooks {
  pub load: Option<unsafe extern "C" fn(instance: PluginInstance) -> Status>,
  pub unload: Option<unsafe extern "C" fn(instance: PluginInstance) -> Status>,
}

/// Everything the host needs to run a plugin.
///
/// The value is static data owned by the plugin library: the host copies the
/// fields it needs and never frees it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginVTable {
  pub abi_version: u32,
  pub info: unsafe extern "C" fn() -> PluginInfo,
  pub create: unsafe extern "C" fn(host: *const HostApi) -> PluginInstance,
  pub destroy: unsafe extern "C" fn(instance: PluginInstance),
  pub hooks: PluginHooks,
  pub events: PluginEvents,
}

/// Signature of the symbol every plugin exports.
pub type PluginEntry = unsafe extern "C" fn() -> *const PluginVTable;
