use std::net::SocketAddr;

use depot::{DatagramProvider, Depot, provider::StreamProvider};
use extension::builtin::{Module, Registry};
use network::transport::{tcp::TcpTransport, udp::UdpTransport};
use protocol::{Payload, Protocol, datagram, stream};
use thiserror::Error;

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
  const INPUT_SIZE: usize = 16 * 1024;
  const OUTPUT_SIZE: usize = 16 * 1024;

  fn step(
    &mut self, ctx: &mut stream::Context<'_, Self::Command>,
    input: stream::Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      stream::Input::Opened => Ok(()),
      stream::Input::Closed(_) => {
        ctx.close(stream::close::CloseMode::Graceful);
        Ok(())
      },
      stream::Input::Data(bytes) => {
        let response = bytes.to_vec();

        if let Err(payload) = ctx.write_bytes_all(Payload::from(response)) {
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
  const INPUT_SIZE: usize = 64 * 1024;
  const OUTPUT_SIZE: usize = 64 * 1024;

  fn step(
    &mut self, ctx: &mut datagram::Context<'_, Self::Command>,
    input: datagram::Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      datagram::Input::Opened => Ok(()),
      datagram::Input::Closed(_) => Ok(()),
      datagram::Input::Message { peer, payload } => {
        let response = payload.to_vec();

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
#[derive(Clone)]
pub struct EchoProvider;

impl StreamProvider for EchoProvider {
  type Transport = TcpTransport;
  type Protocol = EchoStreamProtocol;

  fn protocol(&self) -> Self::Protocol {
    Self::Protocol { buf: Vec::new() }
  }
}

impl DatagramProvider for EchoProvider {
  type Transport = UdpTransport;
  type Protocol = EchoDatagramProtocol;

  fn protocol(&self) -> Self::Protocol {
    Self::Protocol { buf: Vec::new() }
  }
}

/// The TCP echo builtin module.
pub struct Echo;

/// Registers the echo builtin module.
pub fn builtin_module_entry(
  registry: &mut Registry<Depot>, _config: &mut depot::Config,
) {
  registry.register(
    Module::new(
      env!("CARGO_PKG_NAME"),
      env!("CARGO_PKG_VERSION"),
      env!("CARGO_PKG_DESCRIPTION"),
    )
    .stream_provider(depot::provider::stream(EchoProvider))
    .datagram_provider(depot::provider::datagram(EchoProvider)),
  );
}
