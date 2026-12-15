use std::fmt;

use marquage::{Map, data::Value};

use super::capability::*;
use crate::service::ServiceRegistry;

/// A callback that registers the interfaces one module exposes.
type ServiceInstaller = Box<dyn Fn(&ServiceRegistry)>;

/// A callback that receives a module's configuration object at startup.
type Initializer = Box<dyn Fn(&Value)>;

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
  initializer: Option<Initializer>,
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
      initializer: None,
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

  /// Sets a callback that receives this module's configuration object.
  ///
  /// The callback runs during [`initialize`](Self::initialize), before the
  /// module's services and providers are installed.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use extension::builtin::Module;
  ///
  /// let module = Module::<()>::new("demo", "0.1.0", "A demo module")
  ///   .init(|config| assert!(config.is_object()));
  ///
  /// module.initialize(None);
  /// ```
  pub fn init(mut self, init: impl Fn(&Value) + 'static) -> Self {
    self.initializer = Some(Box::new(init));
    self
  }

  /// Runs the module initializer with its configuration object.
  ///
  /// When no configuration was supplied, the initializer receives an empty
  /// object. Modules without an initializer ignore this call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use extension::builtin::Module;
  ///
  /// let module = Module::<()>::new("demo", "0.1.0", "A demo module");
  /// module.initialize(None);
  /// ```
  pub fn initialize(&self, config: Option<&Value>) {
    let Some(initializer) = &self.initializer else {
      return;
    };

    match config {
      Some(config) => initializer(config),
      None => {
        let empty = Value::Object(Map::new());
        initializer(&empty);
      },
    }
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

  #[test]
  fn initializer_receives_configuration_or_empty_object() {
    use std::sync::{Arc, Mutex};

    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&seen);
    let module =
      Module::<()>::new("demo", "0.1.0", "A demo module").init(move |config| {
        captured.lock().expect("test lock").push(config.clone());
      });
    let value = Value::Object(Map::from_iter([(
      "suffix".to_string(),
      Value::RawString("!".to_string()),
    )]));

    module.initialize(Some(&value));
    module.initialize(None);

    let seen = seen.lock().expect("test lock");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], value);
    assert!(matches!(&seen[1], Value::Object(map) if map.is_empty()));
  }
}
