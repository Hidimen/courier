use std::ffi::*;

use crate::HostVTable;

pub type PluginRegisterFunction =
  unsafe extern "C" fn(host: *const HostVTable) -> PluginVTable;

#[repr(C)]
pub struct PluginVTable {
  pub name: *const c_char,
  pub description: *const c_char,
  pub version: *const c_char,
  pub on_load: extern "C" fn(),
  pub on_unload: extern "C" fn(),
}
