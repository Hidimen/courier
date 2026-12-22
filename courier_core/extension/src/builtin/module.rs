use std::fmt;

use super::capability::*;
use crate::service::ServiceRegistry;

/// A callback that registers the interfaces one module exposes.
type ServiceInstaller = Box<dyn Fn(&ServiceRegistry)>;

/// A builtin module and the capabilities it provides.
///
/// # Examples
///
/// ```rust
/// use extension::builtin::Module;
///
/// let module = Module::<()>::new("demo", "0.1.0", "A demo module");
/// assert_eq!(module.name(), "demo");
/// ```
pub struct Module<R> {
  name: &'static str,
  version: &'static str,
  description: &'static str,
  // Capabilities
  pub stream_provider: Option<Provider<R>>,
  pub datagram_provider: Option<Provider<R>>,
  services: Vec<ServiceInstaller>,
}

impl<R> Module<R> {
  /// Creates a module without capabilities.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use extension::builtin::Module;
  ///
  /// let module = Module::<()>::new("demo", "0.1.0", "A demo module");
  /// ```
  pub fn new(
    name: &'static str, version: &'static str, description: &'static str,
  ) -> Self {
    Self {
      name,
      version,
      description,
      stream_provider: None,
      datagram_provider: None,
      services: Vec::new(),
    }
  }

  pub fn stream_provider(mut self, provider: Provider<R>) -> Self {
    self.stream_provider = Some(provider);
    self
  }

  pub fn datagram_provider(mut self, provider: Provider<R>) -> Self {
    self.datagram_provider = Some(provider);
    self
  }

  /// Registers interfaces this module exposes to plugins.
  pub fn service(
    mut self, install: impl Fn(&ServiceRegistry) + 'static,
  ) -> Self {
    self.services.push(Box::new(install));
    self
  }

  /// Runs every service installer against the host registry.
  pub fn install_services(&self, services: &ServiceRegistry) {
    for install in &self.services {
      install(services);
    }
  }

  /// Returns the name of the module.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use extension::builtin::Module;
  ///
  /// assert_eq!(Module::<()>::new("demo", "0.1.0", "A demo module").name(), "demo");
  /// ```
  pub fn name(&self) -> &'static str {
    self.name
  }
}

impl<R> fmt::Display for Module<R> {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(formatter, "{} ({}) - {}", self.name, self.version, self.description)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  struct Noop;

  impl host_abi::Logging for Noop {
    fn log(&self, _level: host_abi::Level, _msg: &str) {}
  }

  #[test]
  fn service_installers_reach_the_registry() {
    let module =
      Module::<()>::new("demo", "0.1.0", "A demo module").service(|services| {
        let provider = host_abi::LoggingRegistration::new(Noop);

        assert!(services.register(Box::new(provider)).is_ok());
      });
    let registry = ServiceRegistry::new();

    module.install_services(&registry);

    // SAFETY: the test registry keeps the interface alive until it is dropped.
    assert!(unsafe { registry.get(host_abi::LOGGING_ID) }.is_some());
  }
}
