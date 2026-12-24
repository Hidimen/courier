use std::{future::Future, net::SocketAddr, time::Instant};

use crate::{
  CommandCell, CommandSender, Payload, Spawner, TimerId,
  datagram::{Output, close::CloseMode},
  effect::Effects,
};

pub struct Context<'a, C> {
  now: Instant,
  peer: SocketAddr,
  out: &'a mut Output,
  effects: &'a mut Effects<CloseMode>,
  commands: &'a CommandCell<C>,
  spawner: &'a dyn Spawner,
}

impl<'a, C> Context<'a, C> {
  pub fn new(
    now: Instant, peer: SocketAddr, out: &'a mut Output,
    effects: &'a mut Effects<CloseMode>, commands: &'a CommandCell<C>,
    spawner: &'a dyn Spawner,
  ) -> Self {
    Self { now, peer, out, effects, commands, spawner }
  }

  pub fn now(&self) -> Instant {
    self.now
  }

  pub fn peer(&self) -> SocketAddr {
    self.peer
  }

  /// Returns a cloneable sender for pushing commands into this socket.
  pub fn command_sender(&self) -> CommandSender<C> {
    self.commands.sender()
  }

  /// Spawns a detached task on behalf of the protocol.
  pub fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
    self.spawner.spawn(Box::pin(future));
  }

  /// Spawns a task whose output is delivered back as a command.
  pub fn spawn_command(&self, future: impl Future<Output = C> + Send + 'static)
  where
    C: Send + 'static,
  {
    let sender = self.command_sender();
    self.spawner.spawn(Box::pin(async move {
      let command = future.await;
      let _ = sender.send(command).await;
    }));
  }

  /// Returns the number of bytes still available in the current output budget.
  pub fn remaining_output(&self) -> usize {
    self.out.remaining()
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
  /// use std::{
  ///   net::{IpAddr, Ipv4Addr, SocketAddr},
  ///   time::Instant,
  /// };
  ///
  /// use protocol::{
  ///   NoopSpawner, Payload, command,
  ///   datagram::{Context, Output},
  ///   effect::Effects,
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
  ///   &NoopSpawner,
  /// );
  /// context.write_bytes("1.1.1.1:8080".parse::<SocketAddr>().unwrap(), Payload::from_static(b"hello")).unwrap();
  /// ```
  pub fn write_bytes(
    &mut self, peer: SocketAddr, payload: Payload,
  ) -> Result<(), (SocketAddr, Payload)> {
    self.out.write_bytes(peer, payload)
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
