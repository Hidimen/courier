use std::{marker::PhantomData, path::Path, sync::Arc};

use abi::{ABI_VERSION, ENTRY_SYMBOL, PluginEntry, PluginVTable, Status};
use libloading::Library;

use crate::{
  plugin::{
    error::LoadError, host::PluginHostState, module::Module,
    router::EventRouter,
  },
  service::ServiceRegistry,
};

/// Loads one plugin library and hands it to the router.
///
/// The library is validated before anything is called: the entry point must
/// exist, the vtable must match the ABI version and the mandatory callbacks
/// must be present. A plugin that fails its load hook is destroyed before the
/// error is returned, so no instance is leaked.
pub fn load_plugin_module(
  path: &Path, router: &Arc<EventRouter>, services: &Arc<ServiceRegistry>,
) -> Result<Module, LoadError> {
  let library = unsafe { Library::new(path) }?;

  let entry = unsafe { library.get::<PluginEntry>(ENTRY_SYMBOL) }
    .map_err(|_| LoadError::NoEntry)?;

  let vtable = unsafe { entry() };

  if vtable.is_null() {
    return Err(LoadError::InvalidVtable);
  }

  // SAFETY: the pointer is the static vtable the plugin owns for the whole
  // lifetime of the library, which is kept alive by `library`.
  let vtable: PluginVTable = unsafe { *vtable };

  if vtable.abi_version != ABI_VERSION {
    return Err(LoadError::VersionMismatch {
      expected: ABI_VERSION,
      found: vtable.abi_version,
    });
  }

  if vtable.info as usize == 0
    || vtable.create as usize == 0
    || vtable.destroy as usize == 0
  {
    return Err(LoadError::InvalidVtable);
  }

  let info = unsafe { (vtable.info)() };
  let name = unsafe { info.name.as_str() }.to_owned();
  let version = unsafe { info.version.as_str() }.to_owned();
  let description = unsafe { info.description.as_str() }.to_owned();

  if name.is_empty() {
    return Err(LoadError::InvalidVtable);
  }

  let state = PluginHostState::new(&name, Arc::clone(services));
  let host = Box::new(state.host_service());

  let instance =
    unsafe { (vtable.create)((&*host as *const host_abi::HostService).cast()) };

  if instance.is_null() {
    return Err(LoadError::CreateFailed);
  }

  if let Some(load) = vtable.hooks.load {
    let status = unsafe { load(instance) };

    if status != Status::Ok {
      unsafe { (vtable.destroy)(instance) };

      return Err(LoadError::HookFailed(status));
    }
  }

  let entry_id = router.attach(&name, instance, vtable.events);

  Ok(Module {
    name,
    description,
    version,
    vtable,
    instance,
    _state: state,
    _host: host,
    router: Arc::clone(router),
    entry_id,
    library: Some(library),
    _not_send: PhantomData,
  })
}
