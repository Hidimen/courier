//! Interfaces the host and builtins expose to plugins.

use std::{collections::HashMap, sync::RwLock};

use abi::{
  ABI_VERSION, InterfaceId, InterfaceRef, ServiceRegistration, Status,
};
use thiserror::Error;

/// Reports why a service could not be registered.
#[derive(Debug, Error)]
pub enum ServiceError {
  /// The interface id is already registered.
  #[error("interface {0:#x} is already registered")]
  Duplicate(u64),
  /// The provider returned an inconsistent header.
  #[error("interface header is invalid")]
  InvalidHeader,
}

struct Entry {
  interface: InterfaceRef,
  /// Keeps the service instance and its VTable alive.
  _owner: Box<dyn ServiceRegistration>,
}

// SAFETY: `InterfaceRef` points into `_owner`; `ServiceRegistration` requires
// `Send + Sync + 'static`, and the entry owns it for as long as it lives.
unsafe impl Send for Entry {}
unsafe impl Sync for Entry {}

/// A process-wide table of interfaces plugins can resolve.
#[derive(Default)]
pub struct ServiceRegistry {
  entries: RwLock<HashMap<u64, Entry>>,
}

impl ServiceRegistry {
  /// Creates an empty registry.
  pub fn new() -> Self {
    Self::default()
  }

  /// Registers one service.
  ///
  /// # Errors
  ///
  /// Returns [`ServiceError::Duplicate`] when the id is already registered and
  /// [`ServiceError::InvalidHeader`] when the provider reports another ABI.
  pub fn register(
    &self, service_registration: Box<dyn ServiceRegistration>,
  ) -> Result<(), ServiceError> {
    let interface = service_registration.interface();

    if interface.header.is_null() {
      return Err(ServiceError::InvalidHeader);
    }

    // SAFETY: the provider keeps the header alive while it is registered.
    let header = unsafe { &*interface.header };

    if header.abi_version != ABI_VERSION {
      return Err(ServiceError::InvalidHeader);
    }

    let key = header.id.into_raw();
    let mut entries =
      self.entries.write().map_err(|_| ServiceError::InvalidHeader)?;

    if entries.contains_key(&key) {
      return Err(ServiceError::Duplicate(key));
    }

    entries.insert(key, Entry { interface, _owner: service_registration });

    Ok(())
  }

  /// Returns the interface registered under `id`.
  pub(crate) fn get(&self, id: InterfaceId) -> Option<InterfaceRef> {
    self.entries.read().ok()?.get(&id.into_raw()).map(|entry| entry.interface)
  }

  /// Resolves `id` into `out`.
  pub(crate) fn resolve(
    &self, id: InterfaceId, out: *mut InterfaceRef,
  ) -> Status {
    if out.is_null() {
      return Status::Failed;
    }

    let Some(interface) = self.get(id) else {
      return Status::Unsupported;
    };

    // SAFETY: the registry keeps the header alive.
    let header = unsafe { &*interface.header };

    if header.abi_version != ABI_VERSION || header.id != id {
      return Status::Failed;
    }

    // SAFETY: the caller provided a valid `out` pointer.
    unsafe { out.write(interface) };

    Status::Ok
  }
}
