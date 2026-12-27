use std::task::{Poll, Waker};

use crate::{
  Protocol,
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

  /// Polls the protocol's own work.
  ///
  /// `Pending` means work is outstanding and `waker` has been registered;
  /// `Ready` means the protocol has nothing left to do until it receives new
  /// input. A protocol without its own event sources keeps the default.
  fn poll(
    &mut self, ctx: &mut Context<'_, Self::Command>, waker: &Waker,
  ) -> Poll<Result<(), Self::Error>> {
    let _ = (ctx, waker);
    Poll::Ready(Ok(()))
  }
}
