use std::ffi::*;

use crate::HostVTable;

/// Opaque pointer to the plugin instance owned by the plugin library.
///
/// The host never dereferences it: it only hands it back to the lifecycle
/// hooks, which know what the pointer refers to. The plugin keeps the instance
/// alive until `destroy` releases it.
pub type PluginInstance = *mut c_void;

pub type PluginRegisterFunction = extern "C" fn() -> PluginVTable;

pub type PluginInitFunction = unsafe extern "C" fn(*const HostVTable);

/// Reports the contract version the plugin was compiled against.
pub type PluginVersionFunction = extern "C" fn() -> u32;

#[repr(C)]
pub struct PluginVTable {
  pub name: *const c_char,
  pub description: *const c_char,
  pub version: *const c_char,
  /// Instance the lifecycle hooks operate on.
  pub instance: PluginInstance,
  /// Missing hooks are reported as `None` instead of a null function pointer.
  pub on_load: Option<unsafe extern "C" fn(instance: PluginInstance)>,
  pub on_unload: Option<unsafe extern "C" fn(instance: PluginInstance)>,
  pub destroy: Option<unsafe extern "C" fn(instance: PluginInstance)>,
}
