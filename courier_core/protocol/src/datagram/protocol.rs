use std::task::{Poll, Waker};

use crate::{
  Protocol,
  datagram::{Context, Input},
};

pub trait DatagramProtocol: Protocol {
  /// Size of the per-socket input buffer in bytes.
  ///
  /// The datagram driver uses this as the receive buffer size. Must be at
  /// least the largest datagram the protocol expects to receive; larger
  /// datagrams are truncated.
  const INPUT_SIZE: usize;

  /// Maximum number of bytes the protocol may write in one step.
  ///
  /// The datagram driver builds the per-socket [`Output`] with this budget.
  ///
  /// [`Output`]: crate::datagram::Output
  const OUTPUT_SIZE: usize;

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
