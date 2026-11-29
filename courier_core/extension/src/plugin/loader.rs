use std::{ffi::c_char, path::Path};

use libloading::Library;
use plugin_contract::{HostVTable, plugin::PluginRegisterFunction};

use crate::plugin::{error::LoadError, host::get_host, module::Module};

pub fn load_plugin_module(path: &Path) -> Result<Module, LoadError> {
  let library = unsafe { Library::new(path) }?;

  let entry = unsafe {
    library.get::<PluginRegisterFunction>(b"__courier_plugin_main\0")
  }
  .map_err(|_| LoadError::NoEntry)?;

  let vtable = unsafe { entry(get_host() as *const HostVTable) };

  let name = copy_str(vtable.name)?;
  let description = copy_str(vtable.description)?;
  let version = copy_str(vtable.version)?;

  (vtable.on_load)();

  Ok(Module::new(name, description, version, vtable.on_unload, library))
}

fn copy_str(value: *const c_char) -> Result<String, LoadError> {
  if value.is_null() {
    return Err(LoadError::InvalidVtable);
  }

  Ok(unsafe { std::ffi::CStr::from_ptr(value) }.to_string_lossy().into_owned())
}
