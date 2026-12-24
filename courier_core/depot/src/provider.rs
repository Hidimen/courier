//! Provider definitions and the capabilities bound to a
//! [`Depot`].
//!
//! A builtin module declares the transport and protocol it serves by
//! implementing [`StreamProvider`] or [`DatagramProvider`]. A provider value
//! carries any configuration needed to construct protocols; the capability
//! abstraction itself lives in `extension`, and this module is the bridge that
//! fixes its runtime type to [`Depot`].

use std::net::SocketAddr;

use extension::builtin::capability::*;
use network::transport::{DatagramTransport, StreamTransport};
use protocol::{Protocol, datagram::DatagramProtocol, stream::StreamProtocol};

use crate::Depot;

/// The transport and protocol a stream builtin module provides.
///
/// # Examples
///
/// ```rust
/// use depot::provider;
/// # use network::transport::tcp::TcpTransport;
/// # use protocol::{Protocol, stream::StreamProtocol};
/// # struct Demo;
/// # impl Protocol for Demo {
/// #   type Command = ();
/// #   type Error = std::io::Error;
/// #   const NAME: &'static str = "demo";
/// # }
/// # impl StreamProtocol for Demo {
/// #   const INPUT_SIZE: usize = 16 * 1024;
/// #   const OUTPUT_SIZE: usize = 16 * 1024;
/// #   fn step(
/// #     &mut self, _: &mut protocol::stream::Context<'_, ()>,
/// #     _: protocol::stream::Input<()>,
/// #   ) -> Result<(), Self::Error> { Ok(()) }
/// # }
/// struct DemoProvider;
/// impl depot::StreamProvider for DemoProvider {
///   type Transport = TcpTransport;
///   type Protocol = Demo;
///
///   fn protocol(&self) -> Self::Protocol {
///     Demo
///   }
/// }
/// ```
pub trait StreamProvider: Sized {
  /// The stream transport this provider requires, e.g. `TcpTransport`.
  type Transport: StreamTransport;

  /// The protocol, which must run over [`Self::Transport`].
  type Protocol: Protocol + StreamProtocol;

  /// Creates a protocol instance for one connection.
  fn protocol(&self) -> Self::Protocol;
}

/// The transport and protocol a datagram builtin module provides.
///
/// # Examples
///
/// ```rust
/// use depot::provider;
/// # use network::transport::udp::UdpTransport;
/// # use protocol::{Protocol, datagram::DatagramProtocol};
/// # struct Demo;
/// # impl Protocol for Demo {
/// #   type Command = ();
/// #   type Error = std::io::Error;
/// #   const NAME: &'static str = "demo";
/// # }
/// # impl DatagramProtocol for Demo {
/// #   const INPUT_SIZE: usize = 64 * 1024;
/// #   const OUTPUT_SIZE: usize = 64 * 1024;
/// #   fn step(
/// #     &mut self, _: &mut protocol::datagram::Context<'_, ()>,
/// #     _: protocol::datagram::Input<()>,
/// #   ) -> Result<(), Self::Error> { Ok(()) }
/// # }
/// struct DemoProvider;
/// impl depot::DatagramProvider for DemoProvider {
///   type Transport = UdpTransport;
///   type Protocol = Demo;
///
///   fn protocol(&self) -> Self::Protocol {
///     Demo
///   }
/// }
/// ```
pub trait DatagramProvider: Sized {
  /// The datagram transport this provider requires, e.g. `UdpTransport`.
  type Transport: DatagramTransport;

  /// The protocol, which must run over [`Self::Transport`].
  type Protocol: Protocol + DatagramProtocol;

  /// Creates the protocol instance served by this provider.
  fn protocol(&self) -> Self::Protocol;
}

/// Creates a stream provider capability served by [`Depot`].
///
/// # Examples
///
/// ```rust,no_run
/// use depot::provider;
/// # use network::transport::tcp::TcpTransport;
/// # use protocol::{Protocol, stream::StreamProtocol};
/// # struct Demo;
/// # impl Protocol for Demo {
/// #   type Command = ();
/// #   type Error = std::io::Error;
/// #   const NAME: &'static str = "demo";
/// # }
/// # impl StreamProtocol for Demo {
/// #   const INPUT_SIZE: usize = 16 * 1024;
/// #   const OUTPUT_SIZE: usize = 16 * 1024;
/// #   fn step(
/// #     &mut self, _: &mut protocol::stream::Context<'_, ()>,
/// #     _: protocol::stream::Input<()>,
/// #   ) -> Result<(), Self::Error> { Ok(()) }
/// # }
/// #[derive(Clone)]
/// # struct DemoProvider;
/// # impl depot::StreamProvider for DemoProvider {
/// #   type Transport = TcpTransport;
/// #   type Protocol = Demo;
/// #
/// #   fn protocol(&self) -> Self::Protocol {
/// #     Demo
/// #   }
/// # }
/// let capability = provider::stream(DemoProvider);
/// ```
pub fn stream<P>(provider: P) -> Provider<Depot>
where
  P: StreamProvider + Clone + Send + Sync + 'static,
{
  Provider::new(move |depot: &mut Depot, address: SocketAddr| {
    depot.run_stream(address, provider.clone())
  })
}

/// Creates a datagram provider capability served by [`Depot`].
///
/// # Examples
///
/// ```rust,no_run
/// use depot::provider;
/// # use network::transport::udp::UdpTransport;
/// # use protocol::{Protocol, datagram::{Context, DatagramProtocol, Input}};
/// # struct Demo;
/// # impl Protocol for Demo {
/// #   type Command = ();
/// #   type Error = std::io::Error;
/// #   const NAME: &'static str = "demo";
/// # }
/// # impl DatagramProtocol for Demo {
/// #   const INPUT_SIZE: usize = 64 * 1024;
/// #   const OUTPUT_SIZE: usize = 64 * 1024;
/// #   fn step(
/// #     &mut self, _: &mut Context<'_, ()>, _: Input<()>,
/// #   ) -> Result<(), Self::Error> { Ok(()) }
/// # }
/// #[derive(Clone)]
/// # struct DemoProvider;
/// # impl depot::DatagramProvider for DemoProvider {
/// #   type Transport = UdpTransport;
/// #   type Protocol = Demo;
/// #
/// #   fn protocol(&self) -> Self::Protocol {
/// #     Demo
/// #   }
/// # }
/// let capability = provider::datagram(DemoProvider);
/// ```
pub fn datagram<P>(provider: P) -> Provider<Depot>
where
  P: DatagramProvider + Clone + Send + Sync + 'static,
{
  Provider::new(move |depot: &mut Depot, address: SocketAddr| {
    depot.run_datagram(address, provider.clone())
  })
}
