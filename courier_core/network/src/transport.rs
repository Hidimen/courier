pub mod tcp;
pub mod udp;

use std::{io::Result, net::SocketAddr};

use crate::stream::{ReadHalf, Stream, WriteHalf};

pub trait Transport: Send + Sync + Sized + 'static {
  const NAME: &'static str;

  fn bind(addr: SocketAddr) -> Result<Self>;

  #[cfg(not(windows))]
  fn bind_reuse(addr: SocketAddr) -> Result<Self>;

  fn set_ttl(&self, ttl: u32) -> Result<()>;

  fn ttl(&self) -> Result<u32>;

  fn local_addr(&self) -> Result<SocketAddr>;
}

pub trait StreamTransport: Transport {
  type ReadHalf: ReadHalf + 'static;
  type WriteHalf: WriteHalf + 'static;
  type Stream: Stream<ReadHalf = Self::ReadHalf, WriteHalf = Self::WriteHalf>
    + 'static;

  fn accept(&self) -> impl Future<Output = Result<Self::Stream>> + Send;

  /// Actively connects to `addr` and returns the resulting stream.
  fn connect(
    addr: SocketAddr,
  ) -> impl Future<Output = Result<Self::Stream>> + Send;
}

pub trait DatagramTransport: Transport {
  fn recv_from(
    &self, buf: &mut [u8],
  ) -> impl Future<Output = Result<(usize, SocketAddr)>> + Send;

  fn send_to(
    &self, buf: &[u8], addr: SocketAddr,
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Attempts to send one complete datagram without waiting for writability.
  ///
  /// # Returns
  ///
  /// The number of bytes accepted by the transport. A datagram is only sent
  /// when this equals `buf.len()`; a smaller value is a partial send.
  ///
  /// # Errors
  ///
  /// Returns [`ErrorKind::WouldBlock`](std::io::ErrorKind::WouldBlock) when
  /// the socket is not writable. The caller should wait with
  /// [`writable`](Self::writable) before retrying.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use network::transport::{DatagramTransport, Transport, udp::UdpTransport};
  ///
  /// # async fn demo() -> std::io::Result<()> {
  /// let socket =
  ///   UdpTransport::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9000);
  /// loop {
  ///   match socket.try_send_to(b"ping", peer) {
  ///     Ok(_) => break,
  ///     Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
  ///       socket.writable().await?;
  ///     },
  ///     Err(e) => return Err(e),
  ///   }
  /// }
  /// # Ok(())
  /// # }
  /// ```
  fn try_send_to(&self, buf: &[u8], addr: SocketAddr) -> Result<usize>;

  /// Waits until the transport reports that it is writable.
  ///
  /// Readiness is only a hint: the following [`try_send_to`](Self::try_send_to)
  /// may still return [`WouldBlock`](std::io::ErrorKind::WouldBlock), in which
  /// case the caller waits again.
  ///
  /// # Errors
  ///
  /// Returns an error when the transport can no longer report writability.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use network::transport::{DatagramTransport, Transport, udp::UdpTransport};
  ///
  /// # async fn demo() -> std::io::Result<()> {
  /// let socket =
  ///   UdpTransport::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9000);
  /// socket.writable().await?;
  /// socket.try_send_to(b"ping", peer)?;
  /// # Ok(())
  /// # }
  /// ```
  fn writable(&self) -> impl Future<Output = Result<()>> + Send;
}
