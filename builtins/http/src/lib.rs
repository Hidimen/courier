pub mod config;
pub mod error;
pub mod file;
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
  /// use http::{HttpProvider, config::Config};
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

/// Registers the HTTP builtin module.
///
/// # Examples
///
/// ```no_run
/// use depot::Depot;
/// use extension::builtin::Registry;
///
/// let mut registry = Registry::<Depot>::new();
/// let config = http::config::Config::default();
/// http::builtin_module_entry(&mut registry, config);
/// ```
pub fn builtin_module_entry(
  registry: &mut Registry<Depot>, config: config::Config,
) {
  registry.register(
    Module::new(
      env!("CARGO_PKG_NAME"),
      env!("CARGO_PKG_VERSION"),
      env!("CARGO_PKG_DESCRIPTION"),
    )
    .stream_provider(depot::provider::stream(HttpProvider::new(config))),
  );
}
