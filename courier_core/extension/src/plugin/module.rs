use std::{ffi::c_void, marker::PhantomData, sync::Arc};

use abi::{PluginVTable, Status};
use host_abi::HostService;
use libloading::Library;
use logger::error;

use crate::plugin::{
  host::PluginHostState, router::EventRouter, router::EventSlot,
};

/// A plugin module loaded from a shared library.
///
/// The module owns the library handle, the host services lent to the plugin
/// and the plugin instance, so every symbol and callback taken from the plugin
/// stays valid for as long as the module lives. Dropping it without calling
/// [`shutdown`](Self::shutdown) first is a best-effort fallback: the contract
/// requires the unload hook to stop any thread the plugin started.
pub struct Module {
  pub name: String,
  pub description: String,
  pub version: String,
  pub(crate) vtable: PluginVTable,
  pub(crate) instance: *mut c_void,
  pub(crate) _state: Box<PluginHostState>,
  pub(crate) _host: Box<HostService>,
  pub(crate) router: Arc<EventRouter>,
  pub(crate) slot: Arc<EventSlot>,
  pub(crate) entry_id: u64,
  pub(crate) library: Option<Library>,
  pub(crate) _not_send: PhantomData<*mut ()>,
}

impl Module {
  /// Stops event delivery, runs the unload hook, releases the instance and
  /// unmaps the library.
  ///
  /// The order is part of the contract: the entry is removed from the router
  /// first, then the slot's instance is taken, which waits for any callback
  /// that was already running. Once that returns the plugin may stop its
  /// threads in `on_unload` and the instance is safe to destroy afterwards.
  /// Calling this more than once is a no-op.
  ///
  /// # Errors
  ///
  /// Returns the status the unload hook reported; the instance is released
  /// either way.
  pub fn shutdown(&mut self) -> Result<(), Status> {
    if self.instance.is_null() {
      return Ok(());
    }

    self.router.detach(self.entry_id);

    // Waits for an in-flight callback to leave the slot, then takes the
    // instance back so it is released exactly once, here.
    let Some(instance) = self.slot.take() else {
      self.instance = std::ptr::null_mut();
      self.library.take();

      return Ok(());
    };

    self.instance = std::ptr::null_mut();

    let mut status = Status::Ok;

    if let Some(unload) = self.vtable.hooks.unload {
      // SAFETY: the instance is live, no callback can reach it any more and
      // the library stays mapped until the function returns.
      let result = crate::plugin::loader::guarded(
        || unsafe { unload(instance) },
        Status::Panicked,
      );

      if result != Status::Ok {
        status = result;
      }
    }

    if let Some(destroy) = self.vtable.destroy {
      // SAFETY: the instance comes from the plugin's `create` and is released
      // exactly once, here.
      crate::plugin::loader::guarded(|| unsafe { destroy(instance) }, ());
    }

    // The library is unmapped only after the hooks ran and the instance was
    // released.
    self.library.take();

    match status {
      Status::Ok => Ok(()),
      failure => Err(failure),
    }
  }
}

impl Drop for Module {
  fn drop(&mut self) {
    if self.instance.is_null() {
      return;
    }

    if let Err(status) = self.shutdown() {
      error!(
        namespace = "plugin",
        "Plugin `{}` failed to unload: {status}", self.name
      );
    }
  }
}
