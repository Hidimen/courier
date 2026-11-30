use std::{ffi::c_char, path::Path};

use libloading::Library;
use plugin_contract::{
  API_VERSION, API_VERSION_SYMBOL, PluginVTable,
  plugin::{PluginInitFunction, PluginRegisterFunction, PluginVersionFunction},
};

use crate::plugin::{error::LoadError, host::new_host, module::Module};

pub fn load_plugin_module(path: &Path) -> Result<Module, LoadError> {
  let library = unsafe { Library::new(path) }?;

  // The version is checked before anything else: a plugin built against another
  // contract layout would make every later read or call undefined.
  let version =
    unsafe { library.get::<PluginVersionFunction>(API_VERSION_SYMBOL) }
      .map_err(|_| LoadError::NoVersion)?;

  let found = version();
  if found != API_VERSION {
    return Err(LoadError::VersionMismatch { expected: API_VERSION, found });
  }

  let entry = unsafe {
    library.get::<PluginRegisterFunction>(b"__courier_plugin_main\0")
  }
  .map_err(|_| LoadError::NoEntry)?;
  let init =
    unsafe { library.get::<PluginInitFunction>(b"__courier_plugin_init\0") }
      .map_err(|_| LoadError::NoInit)?;

  let vtable = entry();
  validate(&vtable)?;

  let (Some(on_load), Some(destroy)) = (vtable.on_load, vtable.destroy) else {
    return Err(LoadError::InvalidVtable);
  };

  let (name, description, version) = match metadata(&vtable) {
    Ok(metadata) => metadata,
    Err(error) => {
      // The entry point already leaked the instance, so the host is the only
      // owner left to release it.
      // SAFETY: the hooks were validated and the instance is live.
      unsafe { destroy(vtable.instance) };
      return Err(error);
    },
  };

  let host = new_host(&name);

  // SAFETY: the host vtable outlives the plugin, and the entry point only
  // borrows it for the duration of the call.
  unsafe { init(&*host) };

  // SAFETY: the hook was validated and the instance is live.
  unsafe { on_load(vtable.instance) };

  Ok(Module::new(name, description, version, vtable, host, library))
}

/// Rejects vtables whose metadata or lifecycle hooks are missing.
fn validate(vtable: &PluginVTable) -> Result<(), LoadError> {
  let metadata_ok = !vtable.name.is_null()
    && !vtable.description.is_null()
    && !vtable.version.is_null()
    && !vtable.instance.is_null();

  let hooks_ok = vtable.on_load.is_some()
    && vtable.on_unload.is_some()
    && vtable.destroy.is_some();

  if metadata_ok && hooks_ok { Ok(()) } else { Err(LoadError::InvalidVtable) }
}

fn metadata(
  vtable: &PluginVTable,
) -> Result<(String, String, String), LoadError> {
  Ok((
    copy_str(vtable.name)?,
    copy_str(vtable.description)?,
    copy_str(vtable.version)?,
  ))
}

fn copy_str(value: *const c_char) -> Result<String, LoadError> {
  if value.is_null() {
    return Err(LoadError::InvalidVtable);
  }

  Ok(unsafe { std::ffi::CStr::from_ptr(value) }.to_string_lossy().into_owned())
}
