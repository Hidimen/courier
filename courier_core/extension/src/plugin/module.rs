use std::marker::PhantomData;

use libloading::Library;
use plugin_contract::{HostVTable, PluginVTable};

/// A plugin module loaded from a shared library.
///
/// The module owns the library handle and the host vtable handed to the
/// plugin, so every symbol and callback taken from the plugin stays valid for
/// as long as the module lives. It also keeps the plugin vtable, whose instance
/// pointer the lifecycle hooks operate on: dropping the module runs the
/// plugin's `on_unload` hook and releases the instance while the library is
/// still mapped, then unmaps it.
pub struct Module {
  pub name: String,
  pub description: String,
  pub version: String,
  vtable: PluginVTable,
  // Declared before the library so both are dropped only after the hooks ran.
  _host: Box<HostVTable>,
  _library: Library,
  // The plugin state and its hooks are created and destroyed on the loading
  // thread, so the module must not move across threads.
  _not_send: PhantomData<*mut ()>,
}

impl Module {
  pub(crate) fn new(
    name: String, description: String, version: String, vtable: PluginVTable,
    host: Box<HostVTable>, library: Library,
  ) -> Self {
    Self {
      name,
      description,
      version,
      vtable,
      _host: host,
      _library: library,
      _not_send: PhantomData,
    }
  }
}

impl Drop for Module {
  fn drop(&mut self) {
    let (Some(on_unload), Some(destroy)) =
      (self.vtable.on_unload, self.vtable.destroy)
    else {
      return;
    };

    // SAFETY: both hooks were validated at load time, the instance is live and
    // the library stays mapped until this function returns.
    unsafe {
      on_unload(self.vtable.instance);
      destroy(self.vtable.instance);
    }
  }
}
