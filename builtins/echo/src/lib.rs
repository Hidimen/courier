use std::{
  net::SocketAddr,
  sync::{Mutex, OnceLock},
};

use depot::{DatagramProvider, Depot, provider::StreamProvider};
use extension::builtin::{Module, Registry};
use network::transport::{tcp::TcpTransport, udp::UdpTransport};
use protocol::{Payload, Protocol, datagram, stream};
use thiserror::Error;

/// Suffix appended to every echo response.
fn suffix() -> &'static Mutex<String> {
  static SUFFIX: OnceLock<Mutex<String>> = OnceLock::new();

  SUFFIX.get_or_init(|| Mutex::new(String::new()))
}

fn append_suffix(response: &mut Vec<u8>) {
  if let Ok(suffix) = suffix().lock() {
    response.extend_from_slice(suffix.as_bytes());
  }
}

fn initialize(config: &marquage::data::Value) {
  let configured = config
    .as_object_ref()
    .and_then(|object| object.get("suffix"))
    .and_then(|value| value.as_string_ref())
    .cloned()
    .unwrap_or_default();

  if let Ok(mut suffix) = suffix().lock() {
    *suffix = configured;
  }
}

/// Error type for the echo protocol.
#[derive(Error, Debug)]
pub enum EchoError {
  /// An I/O error from the underlying stream.
  #[error("IO Error")]
  IOError(#[from] std::io::Error),
}

/// The echo protocol in `stream` mode.
#[derive(Clone)]
pub struct EchoStreamProtocol {
  buf: Vec<Payload>,
}

impl Protocol for EchoStreamProtocol {
  type Error = EchoError;
  type Command = ();

  const NAME: &'static str = "courier:echo";
}

impl stream::StreamProtocol for EchoStreamProtocol {
  fn step(
    &mut self, ctx: &mut stream::Context<'_>,
    input: stream::Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      stream::Input::Opened => Ok(()),
      stream::Input::Closed(_) => Ok(()),
      stream::Input::Data(bytes) => {
        let mut response = bytes.to_vec();
        append_suffix(&mut response);

        if let Err(payload) = ctx.write_bytes(Payload::from(response)) {
          self.buf.push(payload);
        }

        Ok(())
      },
      stream::Input::Command(_) => Ok(()),
      stream::Input::Timer(_) => Ok(()),
    }
  }
}

/// The echo protocol in `datagram` mode.
#[derive(Clone)]
pub struct EchoDatagramProtocol {
  buf: Vec<(SocketAddr, Payload)>,
}

impl Protocol for EchoDatagramProtocol {
  type Error = EchoError;
  type Command = ();

  const NAME: &'static str = "courier:echo_datagram";
}

impl datagram::DatagramProtocol for EchoDatagramProtocol {
  fn step(
    &mut self, ctx: &mut datagram::Context<'_>,
    input: datagram::Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      datagram::Input::Opened => Ok(()),
      datagram::Input::Closed(_) => Ok(()),
      datagram::Input::Message { peer, payload } => {
        let mut response = payload.to_vec();
        append_suffix(&mut response);

        if let Err(payload) = ctx.write_bytes(peer, Payload::from(response)) {
          self.buf.push(payload);
        }

        Ok(())
      },
      datagram::Input::Command(_) => Ok(()),
      datagram::Input::Timer(_) => Ok(()),
    }
  }
}

/// The echo stream provider.
///
/// The transport is created by the framework from the configured listen
/// address; this type only declares the transport its protocol runs over.
pub struct EchoProvider;

impl StreamProvider for EchoProvider {
  type Transport = TcpTransport;
  type Protocol = EchoStreamProtocol;

  fn protocol() -> Self::Protocol {
    Self::Protocol { buf: Vec::new() }
  }
}

impl DatagramProvider for EchoProvider {
  type Transport = UdpTransport;
  type Protocol = EchoDatagramProtocol;

  fn protocol() -> Self::Protocol {
    Self::Protocol { buf: Vec::new() }
  }
}

/// The TCP echo builtin module.
pub struct Echo;

/// The host-facing implementation of the `courier:echo` interface.
struct EchoService;

impl echo_abi::Echo for EchoService {
  fn echo(&self, message: &str) -> String {
    let mut response = message.to_owned();

    if let Ok(suffix) = suffix().lock() {
      response.push_str(&suffix);
    }

    response
  }

  fn append(&self, extra: &str) {
    if let Ok(mut suffix) = suffix().lock() {
      suffix.push_str(extra);
    }
  }
}

/// Registers the interfaces this builtin exposes to plugins.
pub fn register_services(services: &extension::ServiceRegistry) {
  match services
    .register(Box::new(echo_abi::EchoRegistration::new(EchoService)))
  {
    Ok(()) => {},
    Err(failure) => {
      logger::error!(
        namespace = "plugin",
        "Unable to register the echo interface: {}", failure
      );
    },
  }
}

pub fn builtin_module_entry(registry: &mut Registry<Depot>) {
  registry.register(
    Module::new(
      env!("CARGO_PKG_NAME"),
      env!("CARGO_PKG_VERSION"),
      env!("CARGO_PKG_DESCRIPTION"),
    )
    .init(initialize)
    .service(register_services)
    .stream_provider(depot::provider::stream::<EchoProvider>())
    .datagram_provider(depot::provider::datagram::<EchoProvider>()),
  );
}
