use std::{collections::VecDeque, mem::take, net::SocketAddr};

use crate::Payload;

/// A buffer that collects the datagrams a protocol wants to send.
///
/// # Examples
///
/// ```rust
/// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
///
/// use protocol::{Payload, datagram::Output};
///
/// let mut output = Output::new(1024);
/// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
/// output.write_bytes(peer, Payload::from_static(b"hello")).unwrap();
/// let (parts, len) = output.take_bytes();
/// assert_eq!(len, 5);
/// assert_eq!(parts.len(), 1);
/// ```
pub struct Output {
  parts: Vec<(SocketAddr, Payload)>,
  budget: usize,
  remaining: usize,
}

impl Output {
  /// Creates an empty output with the given byte budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::datagram::Output;
  ///
  /// let output = Output::new(1024);
  /// assert_eq!(output.remaining(), 1024);
  /// ```
  pub fn new(budget: usize) -> Self {
    Self { parts: Vec::new(), budget, remaining: budget }
  }

  /// Returns the number of bytes still available in the current step.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use protocol::{Payload, datagram::Output};
  ///
  /// let mut output = Output::new(8);
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
  /// output.write_bytes(peer, Payload::from_static(b"hello")).unwrap();
  /// assert_eq!(output.remaining(), 3);
  /// ```
  pub fn remaining(&self) -> usize {
    self.remaining
  }

  /// Write bytes into `buffer`.
  ///
  /// # Returns
  /// `Ok(())` means all data is written.
  /// `Err((SocketAddr, Payload))` means data is refused due to `len` is
  /// greater than `budget`.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use protocol::{Payload, datagram::Output};
  ///
  /// let mut output = Output::new(1024);
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
  /// assert!(output.write_bytes(peer, Payload::from_static(b"hello")).is_ok());
  /// ```
  pub fn write_bytes(
    &mut self, peer: SocketAddr, bytes: Payload,
  ) -> Result<(), (SocketAddr, Payload)> {
    if bytes.len() > self.remaining {
      Err((peer, bytes))
    } else {
      let len = bytes.len();
      if !bytes.is_empty() {
        self.parts.push((peer, bytes));
      }
      self.remaining -= len;
      Ok(())
    }
  }

  /// Takes every buffered datagram together with the total byte length.
  ///
  /// The budget is restored, so the next step starts with a full budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use protocol::{Payload, datagram::Output};
  ///
  /// let mut output = Output::new(1024);
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
  /// assert!(output.write_bytes(peer, Payload::from_static(b"hello")).is_ok());
  ///
  /// let (parts, len) = output.take_bytes();
  /// assert_eq!(len, 5);
  /// assert_eq!(parts.len(), 1);
  /// ```
  pub fn take_bytes(&mut self) -> (Vec<(SocketAddr, Payload)>, usize) {
    let len = self.budget - self.remaining;
    self.remaining = self.budget;
    (take(&mut self.parts), len)
  }

  /// Moves every buffered datagram into `dst` and returns the total byte
  /// length.
  ///
  /// Unlike [`take_bytes`](Self::take_bytes), the internal payload vector is
  /// drained in place so its capacity is kept for the next step. Passing a
  /// [`VecDeque`] lets the driver pop sent or failed datagrams from the front
  /// without shifting the remaining queue.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use std::collections::VecDeque;
  ///
  /// use protocol::{Payload, datagram::Output};
  ///
  /// let mut output = Output::new(1024);
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
  /// output.write_bytes(peer, Payload::from_static(b"hello")).unwrap();
  ///
  /// let mut dst = VecDeque::new();
  /// let len = output.take_bytes_into(&mut dst);
  /// assert_eq!(len, 5);
  /// assert_eq!(dst.len(), 1);
  /// ```
  pub fn take_bytes_into(
    &mut self, dst: &mut VecDeque<(SocketAddr, Payload)>,
  ) -> usize {
    let len = self.budget - self.remaining;
    self.remaining = self.budget;
    dst.extend(self.parts.drain(..));
    len
  }
}
