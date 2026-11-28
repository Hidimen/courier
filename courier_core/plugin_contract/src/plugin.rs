use std::ffi::*;

#[repr(C)]
pub struct PluginVTable {
  pub name: *const c_char,
  pub description: *const c_char,
  pub version: *const c_char,
  pub on_load: unsafe extern "C" fn(),
  pub on_unload: unsafe extern "C" fn(),
}