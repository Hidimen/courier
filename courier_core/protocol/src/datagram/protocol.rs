use std::task::Waker;

use crate::{
  Pace, Protocol,
  datagram::{Context, Input},
};

pub trait DatagramProtocol: Protocol {
  /// Size of the fixed per-socket receive buffer in bytes.
  ///
  /// The datagram driver never grows this buffer, so a single
  /// `Input::Message` carries at most `INPUT_SIZE` bytes. Must be greater than
  /// zero and at least the largest datagram the protocol expects to receive;
  /// larger datagrams are truncated.
  const INPUT_SIZE: usize = 1400;

  /// Maximum number of bytes the protocol may write in one step.
  ///
  /// The datagram driver builds the per-socket [`Output`] with this budget.
  ///
  /// [`Output`]: crate::datagram::Output
  const OUTPUT_SIZE: usize = 1400;

  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error>;

  /// Polls the protocol's own work and returns its scheduling intent.
  ///
  /// A protocol without its own event sources keeps the default, which
  /// returns [`Pace::Idle`].
  ///
  /// # Returns
  ///
  /// Returns [`Pace::Idle`] when polling should pause until new input
  /// arrives, [`Pace::Waiting`] when an external wakeup source is
  /// expected, or [`Pace::Continue`] when another poll should run soon.
  ///
  /// # Errors
  ///
  /// Returns `Self::Error` when an internal protocol operation fails, in which
  /// case the driver stops driving the socket.
  fn poll(
    &mut self, ctx: &mut Context<'_, Self::Command>, waker: &Waker,
  ) -> Result<Pace, Self::Error> {
    let _ = (ctx, waker);
    Ok(Pace::Idle)
  }
}
