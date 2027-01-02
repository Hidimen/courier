/// Represents the scheduling intent of a protocol after a poll call.
///
/// Unlike [`std::task::Poll`], this type describes when the driver should call
/// `poll` again rather than the completion of a single future. In particular,
/// [`Idle`](Self::Idle) is a quiescent state, not the termination of the
/// protocol: the driver resumes polling once new input arrives.
///
/// # Examples
///
/// ```rust
/// use protocol::Pace;
///
/// fn schedule(has_ready_output: bool, waiting_tasks: usize) -> Pace {
///   if has_ready_output {
///     Pace::Continue
///   } else if waiting_tasks > 0 {
///     Pace::Waiting
///   } else {
///     Pace::Idle
///   }
/// }
///
/// assert_eq!(schedule(true, 0), Pace::Continue);
/// assert_eq!(schedule(false, 2), Pace::Waiting);
/// assert_eq!(schedule(false, 0), Pace::Idle);
/// ```
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
  /// Has no internal work until a new input event arrives.
  Idle,
  /// Has outstanding work suspended until a wakeup source fires.
  ///
  /// The protocol is responsible for arranging a wakeup through the poll
  /// waker, an armed timer, or a command sent back to the driver. Any output or
  /// effects produced during the current poll are still applied by the driver
  /// before it sleeps.
  Waiting,
  /// Has immediate work remaining and should be polled again soon.
  ///
  /// The driver applies produced output and effects and yields to the runtime
  /// before the next poll, so protocols do not need to call
  /// `waker.wake_by_ref()` merely to request another poll turn.
  Continue,
}
