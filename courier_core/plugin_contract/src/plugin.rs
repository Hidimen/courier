use std::ffi::*;

use crate::HostVTable;

pub type PluginRegisterFunction = unsafe extern "C" fn(host: *const HostVTable);

#[repr(C)]
pub struct PluginVTable {
  pub name: *const c_char,
  pub description: *const c_char,
  pub version: *const c_char,
  pub on_load: unsafe extern "C" fn(),
  pub on_unload: unsafe extern "C" fn(),
}