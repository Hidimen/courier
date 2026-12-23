pub mod config;
pub mod error;
mod proto;
pub mod request;
pub mod response;

pub use proto::HttpProtocol;

// ======================= Register ======================= //
use depot::{Depot, StreamProvider, provider::stream};
use extension::builtin::{Module, Registry};
use network::transport::tcp::TcpTransport;

/// Provides the HTTP stream protocol over TCP.
pub struct HttpProvider;

impl StreamProvider for HttpProvider {
  type Protocol = HttpProtocol;
  type Transport = TcpTransport;

  fn protocol() -> Self::Protocol {
    HttpProtocol::new()
  }
}

/// The HTTP builtin module.
pub struct Http;

/// Registers the HTTP builtin module.
pub fn builtin_module_entry(
  registry: &mut Registry<Depot>, _config: config::Config,
) {
  registry.register(
    Module::new(
      env!("CARGO_PKG_NAME"),
      env!("CARGO_PKG_VERSION"),
      env!("CARGO_PKG_DESCRIPTION"),
    )
    .stream_provider(stream::<HttpProvider>()),
  );
}
