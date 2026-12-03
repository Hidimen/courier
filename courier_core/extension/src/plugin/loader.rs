use std::path::Path;

use libloading::Library;
use plugin_contract::{
  API_VERSION, API_VERSION_SYMBOL,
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

  let mut vtable = entry();

  let Some(on_load) = vtable.on_load else {
    return Err(LoadError::InvalidVtable);
  };

  if vtable.on_unload.is_none()
    || vtable.destroy.is_none()
    || vtable.instance.is_null()
  {
    return Err(LoadError::InvalidVtable);
  }

  // Taking the metadata over moves the buffers the plugin allocated into the
  // host without copying a single byte. The vtable keeps empty placeholders:
  // the host never reads them again after this point.
  let name = std::mem::take(&mut vtable.name).into_string();
  let description = std::mem::take(&mut vtable.description).into_string();
  let version = std::mem::take(&mut vtable.version).into_string();

  let host = new_host(&name);

  // SAFETY: the host vtable outlives the plugin, and the entry point only
  // borrows it for the duration of the call.
  unsafe { init(&*host) };

  // SAFETY: the hook is present and the instance is live.
  unsafe { on_load(vtable.instance) };

  Ok(Module::new(name, description, version, vtable, host, library))
}
