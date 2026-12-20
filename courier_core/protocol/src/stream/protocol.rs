use std::task::{Poll, Waker};

use crate::{
  Protocol,
  stream::{Context, Input},
};

pub trait StreamProtocol: Protocol {
  /// Size of the per-connection input buffer in bytes.
  ///
  /// The stream driver uses this as the initial read buffer capacity and as
  /// the amount reserved whenever the buffer runs low. Must be greater than
  /// zero.
  const INPUT_SIZE: usize = 16 * 1024;

  /// Maximum number of bytes the protocol may write in one step.
  ///
  /// The stream driver builds the per-connection [`Output`] with this budget.
  /// A protocol that has more to send should keep the remainder and produce it
  /// from [`Self::poll`] on the next opportunity.
  ///
  /// [`Output`]: crate::stream::Output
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
