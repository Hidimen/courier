use std::task::Waker;

use crate::{
  Pace, Protocol,
  stream::{Context, Input},
};

pub trait StreamProtocol: Protocol {
  /// Maximum number of bytes the stream driver reads in one read call.
  ///
  /// The driver keeps its per-connection read buffer at exactly this size and
  /// never grows it, so each [`Input::Data`] carries at most `INPUT_SIZE`
  /// bytes. Must be greater than zero.
  ///
  /// [`Input::Data`]: crate::stream::Input::Data
  const INPUT_SIZE: usize = 16 * 1024;

  /// Maximum number of bytes the protocol may write in one step.
  ///
  /// The stream driver builds the per-connection [`Output`] with this budget.
  /// A protocol that has more to send should keep the remainder and produce it
  /// from [`Self::poll`] on the next opportunity.
  ///
  /// [`Output`]: crate::stream::output::Output
  const OUTPUT_SIZE: usize = 64 * 1024;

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
  /// case the driver stops driving the connection.
  fn poll(
    &mut self, ctx: &mut Context<'_, Self::Command>, waker: &Waker,
  ) -> Result<Pace, Self::Error> {
    let _ = (ctx, waker);
    Ok(Pace::Idle)
  }
}
