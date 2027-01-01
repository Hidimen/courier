pub mod config;
pub mod consts;
pub mod error;
mod file;
mod mime;
mod proto;
pub mod request;
pub mod response;
pub mod uri;
mod work_dir;

pub use proto::{HttpCommand, HttpProtocol};
pub use response::Response;

// ======================= Register ======================= //
use std::sync::Arc;

use depot::{Depot, StreamProvider};
use extension::builtin::{Module, Registry};
use network::transport::tcp::TcpTransport;

/// Provides the HTTP stream protocol over TCP.
#[derive(Clone)]
pub struct HttpProvider {
  config: Arc<config::Config>,
}

impl HttpProvider {
  /// Creates an HTTP provider using `config`.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use courier_http_builtin::{HttpProvider, config::Config};
  ///
  /// let provider = HttpProvider::new(Config::default());
  /// # let _ = provider;
  /// ```
  pub fn new(config: config::Config) -> Self {
    Self { config: Arc::new(config) }
  }
}

impl StreamProvider for HttpProvider {
  type Protocol = HttpProtocol;
  type Transport = TcpTransport;

  fn protocol(&self) -> Self::Protocol {
    HttpProtocol::with_shared_config(Arc::clone(&self.config))
  }
}

/// The HTTP builtin module.
pub struct Http;

/// The name under which the HTTP builtin is registered.
const MODULE_NAME: &str = "http";

/// Registers the HTTP builtin module.
///
/// The module reads its own configuration from the root configuration using
/// the name it is registered under.
///
/// # Examples
///
/// ```no_run
/// use depot::Depot;
/// use extension::builtin::Registry;
///
/// let mut registry = Registry::<Depot>::new();
/// let mut config = depot::Config::default();
/// courier_http_builtin::builtin_module_entry(&mut registry, &mut config);
/// ```
pub fn builtin_module_entry(
  registry: &mut Registry<Depot>, config: &mut depot::Config,
) {
  let config: config::Config = config.builtin(MODULE_NAME);
  registry.register(
    Module::new(
      MODULE_NAME,
      env!("CARGO_PKG_VERSION"),
      env!("CARGO_PKG_DESCRIPTION"),
    )
    .stream_provider(depot::provider::stream(HttpProvider::new(config))),
  );
}
