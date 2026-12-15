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
    // SAFETY: the registration upholds the interface contract, and it is
    // moved into the entry below so the pointers stay valid while registered.
    let interface = unsafe { service_registration.interface() };

    let header = interface.header();

    if header.is_null() {
      return Err(ServiceError::InvalidHeader);
    }

    // SAFETY: the provider keeps the header alive while it is registered.
    let header = unsafe { &*header };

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
  ///
  /// # Safety
  ///
  /// The returned [`InterfaceRef`] stays valid only while the registration
  /// that produced it is alive. [`unregister`](Self::unregister) drops it, and
  /// a consumer that cached an interface cannot be reached to tell it the
  /// pointers died, so removal is not something a caller may do lightly.
  pub(crate) unsafe fn get(&self, id: InterfaceId) -> Option<InterfaceRef> {
    self.entries.read().ok()?.get(&id.into_raw()).map(|entry| entry.interface)
  }

  /// Removes the interface registered under `id`.
  ///
  /// The registration — and with it the service instance and its VTable — is
  /// dropped, so every [`InterfaceRef`] that was ever handed out for it
  /// becomes invalid. That includes the refs cached inside plugins, which the
  /// host cannot enumerate, so there is no way to prove they are gone.
  ///
  /// Returns `true` when an entry was removed.
  ///
  /// # Safety
  ///
  /// No consumer may still hold an interface resolved for `id`. In practice
  /// this only holds while no plugin has been loaded that could have resolved
  /// it — a plugin caches its clients for the rest of its life.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::InterfaceId;
  /// use extension::ServiceRegistry;
  ///
  /// let registry = ServiceRegistry::new();
  ///
  /// // SAFETY: nothing was ever resolved out of this registry.
  /// assert!(!unsafe { registry.unregister(InterfaceId::from_name("doc.missing")) });
  /// ```
  pub unsafe fn unregister(&self, id: InterfaceId) -> bool {
    self
      .entries
      .write()
      .is_ok_and(|mut entries| entries.remove(&id.into_raw()).is_some())
  }

  /// Resolves `id` into `out`.
  pub(crate) fn resolve(
    &self, id: InterfaceId, out: *mut InterfaceRef,
  ) -> Status {
    if out.is_null() {
      return Status::Failed;
    }

    // SAFETY: the registry keeps the header alive for the process lifetime.
    let Some(interface) = (unsafe { self.get(id) }) else {
      return Status::Unsupported;
    };

    let header = interface.header();

    // SAFETY: the registry keeps the header alive.
    let header = unsafe { &*header };

    if header.abi_version != ABI_VERSION || header.id != id {
      return Status::Failed;
    }

    // SAFETY: the caller provided a valid `out` pointer.
    unsafe { out.write(interface) };

    Status::Ok
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  struct Seven;

  #[abi::abi_expose(id = "test.counter")]
  trait Counter {
    fn value(&self) -> u32;
  }

  impl Counter for Seven {
    fn value(&self) -> u32 {
      7
    }
  }

  #[test]
  fn a_registered_interface_resolves() {
    let registry = ServiceRegistry::new();

    assert!(
      registry.register(Box::new(CounterRegistration::new(Seven))).is_ok()
    );

    let mut out = std::mem::MaybeUninit::<InterfaceRef>::uninit();
    let status = registry.resolve(COUNTER_ID, out.as_mut_ptr());

    assert_eq!(status, Status::Ok);
  }

  #[test]
  fn a_second_registration_of_the_same_id_is_rejected() {
    let registry = ServiceRegistry::new();

    assert!(
      registry.register(Box::new(CounterRegistration::new(Seven))).is_ok()
    );

    let duplicate =
      registry.register(Box::new(CounterRegistration::new(Seven)));

    assert!(matches!(duplicate, Err(ServiceError::Duplicate(_))));
  }

  #[test]
  fn an_unregistered_interface_stops_resolving() {
    let registry = ServiceRegistry::new();

    assert!(
      registry.register(Box::new(CounterRegistration::new(Seven))).is_ok()
    );

    // SAFETY: no consumer was ever handed an interface built from this
    // registry, so nothing can still hold the pointers.
    assert!(unsafe { registry.unregister(COUNTER_ID) });

    let mut out = std::mem::MaybeUninit::<InterfaceRef>::uninit();

    assert_eq!(
      registry.resolve(COUNTER_ID, out.as_mut_ptr()),
      Status::Unsupported
    );
    // SAFETY: the removal above already proved the entry is gone.
    assert!(!unsafe { registry.unregister(COUNTER_ID) });
  }
}
