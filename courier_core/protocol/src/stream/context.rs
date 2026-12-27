use std::{future::Future, net::SocketAddr, time::Instant};

use crate::{
  CommandCell, CommandSender, Payload, TimerId,
  effect::Effects,
  stream::{FileSlice, close::CloseMode, output::*},
};

pub struct Context<'a, C> {
  now: Instant,
  peer: SocketAddr,
  out: &'a mut Output,
  effects: &'a mut Effects<CloseMode>,
  commands: &'a CommandCell<C>,
}

impl<'a, C> Context<'a, C> {
  pub fn new(
    now: Instant, peer: SocketAddr, out: &'a mut Output,
    effects: &'a mut Effects<CloseMode>, commands: &'a CommandCell<C>,
  ) -> Self {
    Self { now, peer, out, effects, commands }
  }

  pub fn now(&self) -> Instant {
    self.now
  }

  pub fn peer(&self) -> SocketAddr {
    self.peer
  }

  /// Returns a cloneable sender for pushing commands into this connection.
  pub fn command_sender(&self) -> CommandSender<C> {
    self.commands.sender()
  }

  /// Records a detached task for the driver to spawn.
  pub fn spawn(&mut self, future: impl Future<Output = ()> + Send + 'static) {
    self.effects.spawn(future);
  }

  /// Records a task whose output is delivered back as a command.
  pub fn spawn_command(
    &mut self, future: impl Future<Output = C> + Send + 'static,
  ) where
    C: Send + 'static,
  {
    let sender = self.command_sender();
    self.effects.spawn(async move {
      let command = future.await;
      let _ = sender.send(command).await;
    });
  }

  /// Returns the number of bytes still available in the current output budget.
  pub fn remaining_output(&self) -> usize {
    self.out.remaining()
  }

  /// Writes as many bytes as fit into the output buffer and returns the
  /// number written.
  ///
  /// The write stops at the remaining output budget, so the return value is
  /// smaller than `src.len()` when the budget runs out.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::{
  ///   net::{IpAddr, Ipv4Addr, SocketAddr},
  ///   time::Instant,
  /// };
  ///
  /// use protocol::{
  ///   command,
  ///   effect::Effects,
  ///   stream::{Context, output::Output},
  /// };
  ///
  /// let mut output = Output::new(1024);
  /// let mut effects = Effects::new();
  /// let commands = command::CommandCell::<()>::new();
  /// let mut context = Context::new(
  ///   Instant::now(),
  ///   SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
  ///   &mut output,
  ///   &mut effects,
  ///   &commands,
  /// );
  /// assert_eq!(context.write(b"hello"), 5);
  /// ```
  pub fn write(&mut self, src: &[u8]) -> usize {
    self.out.write(src)
  }

  /// Writes a whole byte slice into the output buffer atomically.
  ///
  /// The entire slice is accepted, or nothing is written when it does not fit
  /// in the remaining output budget.
  ///
  /// # Errors
  ///
  /// Returns [`OutputFull`] when `src.len()` is greater than the remaining
  /// budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::{
  ///   net::{IpAddr, Ipv4Addr, SocketAddr},
  ///   time::Instant,
  /// };
  ///
  /// use protocol::{
  ///   command,
  ///   effect::Effects,
  ///   stream::{Context, output::Output},
  /// };
  ///
  /// let mut output = Output::new(1024);
  /// let mut effects = Effects::new();
  /// let commands = command::CommandCell::<()>::new();
  /// let mut context = Context::new(
  ///   Instant::now(),
  ///   SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
  ///   &mut output,
  ///   &mut effects,
  ///   &commands,
  /// );
  /// context.write_all(b"hello").unwrap();
  /// ```
  pub fn write_all(&mut self, src: &[u8]) -> Result<(), OutputFull> {
    self.out.write_all(src)
  }

  /// Writes as many bytes from `bytes` as fit into the output buffer and
  /// returns the number written.
  ///
  /// The written prefix is split off from `bytes`, so the caller keeps the
  /// unwritten tail without copying it.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::{
  ///   net::{IpAddr, Ipv4Addr, SocketAddr},
  ///   time::Instant,
  /// };
  ///
  /// use protocol::{
  ///   Payload, command,
  ///   effect::Effects,
  ///   stream::{Context, output::Output},
  /// };
  ///
  /// let mut output = Output::new(1024);
  /// let mut effects = Effects::new();
  /// let commands = command::CommandCell::<()>::new();
  /// let mut context = Context::new(
  ///   Instant::now(),
  ///   SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
  ///   &mut output,
  ///   &mut effects,
  ///   &commands,
  /// );
  /// let mut bytes = Payload::from_static(b"hello");
  /// assert_eq!(context.write_bytes(&mut bytes), 5);
  /// ```
  pub fn write_bytes(&mut self, bytes: &mut Payload) -> usize {
    self.out.write_bytes(bytes)
  }

  /// Writes a whole [`Payload`] into the output buffer atomically.
  ///
  /// The payload is accepted in full, or it is returned unchanged when it does
  /// not fit in the remaining output budget.
  ///
  /// # Errors
  ///
  /// Returns the payload back when its length is greater than the remaining
  /// budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::{
  ///   net::{IpAddr, Ipv4Addr, SocketAddr},
  ///   time::Instant,
  /// };
  ///
  /// use protocol::{
  ///   Payload, command,
  ///   effect::Effects,
  ///   stream::{Context, output::Output},
  /// };
  ///
  /// let mut output = Output::new(1024);
  /// let mut effects = Effects::new();
  /// let commands = command::CommandCell::<()>::new();
  /// let mut context = Context::new(
  ///   Instant::now(),
  ///   SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
  ///   &mut output,
  ///   &mut effects,
  ///   &commands,
  /// );
  /// context.write_bytes_all(Payload::from_static(b"hello")).unwrap();
  /// ```
  pub fn write_bytes_all(&mut self, bytes: Payload) -> Result<(), Payload> {
    self.out.write_bytes_all(bytes)
  }

  /// Appends a file slice to the output queue without consuming the current
  /// output budget.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::{
  ///   fs::File,
  ///   net::{IpAddr, Ipv4Addr, SocketAddr},
  ///   sync::Arc,
  ///   time::Instant,
  /// };
  ///
  /// use protocol::{
  ///   command,
  ///   effect::Effects,
  ///   stream::{Context, FileSlice, output::Output},
  /// };
  ///
  /// let mut output = Output::new(1024);
  /// let mut effects = Effects::new();
  /// let commands = command::CommandCell::<()>::new();
  /// let mut context = Context::new(
  ///   Instant::now(),
  ///   SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
  ///   &mut output,
  ///   &mut effects,
  ///   &commands,
  /// );
  /// let file = Arc::new(File::open("/tmp/example").unwrap());
  /// context.write_file(FileSlice::new(file, 0, 10));
  /// ```
  pub fn write_file(&mut self, file: FileSlice) {
    self.out.write_file(file);
  }

  pub fn flush(&mut self) {
    self.effects.flush();
  }

  pub fn close(&mut self, mode: CloseMode) {
    self.effects.close(mode);
  }

  pub fn pause_read(&mut self) {
    self.effects.pause_read();
  }

  pub fn resume_read(&mut self) {
    self.effects.resume_read();
  }

  pub fn arm_timer(&mut self, id: TimerId, at: Instant) {
    self.effects.arm_timer(id, at);
  }

  pub fn cancel_timer(&mut self, id: TimerId) {
    self.effects.cancel_timer(id);
  }
}
