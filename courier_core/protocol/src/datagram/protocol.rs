use std::task::{Poll, Waker};

use crate::{
  Protocol,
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
