//! Bounded command slots shared between a protocol and external tasks.
//!
//! A command slot ring is a fixed-capacity, multi-producer, single-consumer
//! queue. The storage is allocated once when [`slots`] is called, so sending a
//! command never allocates and never depends on an async runtime.

use std::{
  cell::UnsafeCell,
  fmt,
  mem::MaybeUninit,
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  task::{Context, Poll, Waker},
};

/// The default capacity used by a connection's command slots.
///
/// # Examples
///
/// ```rust
/// use protocol::command;
///
/// assert_eq!(command::DEFAULT_CAPACITY, 64);
/// ```
pub const DEFAULT_CAPACITY: usize = 64;

struct Slot<C> {
  sequence: AtomicUsize,
  value: UnsafeCell<MaybeUninit<C>>,
}

// SAFETY: access to `value` is synchronized by the slot `sequence` word; a
// slot is written by one producer and read by the single consumer only after
// the release/acquire handshake on `sequence`.
unsafe impl<C: Send> Send for Slot<C> {}
unsafe impl<C: Send> Sync for Slot<C> {}

struct Shared<C> {
  slots: Box<[Slot<C>]>,
  mask: usize,
  head: AtomicUsize,
  tail: AtomicUsize,
  senders: AtomicUsize,
  receiver_closed: AtomicBool,
  consumer_waiting: AtomicBool,
  consumer_waker: Mutex<Option<Waker>>,
  producer_waiting: AtomicBool,
  producer_wakers: Mutex<Vec<Waker>>,
}

impl<C> Shared<C> {
  fn new(capacity: usize) -> Self {
    // A one-slot ring cannot distinguish a published slot from a consumed one
    // through its sequence number, so the minimum capacity is two.
    let capacity = capacity.max(2).next_power_of_two();
    let slots = (0..capacity)
      .map(|index| Slot {
        sequence: AtomicUsize::new(index),
        value: UnsafeCell::new(MaybeUninit::uninit()),
      })
      .collect::<Vec<_>>()
      .into_boxed_slice();

    Self {
      slots,
      mask: capacity - 1,
      head: AtomicUsize::new(0),
      tail: AtomicUsize::new(0),
      senders: AtomicUsize::new(1),
      receiver_closed: AtomicBool::new(false),
      consumer_waiting: AtomicBool::new(false),
      consumer_waker: Mutex::new(None),
      producer_waiting: AtomicBool::new(false),
      producer_wakers: Mutex::new(Vec::new()),
    }
  }

  fn try_enqueue(&self, value: C) -> Result<(), C> {
    if self.receiver_closed.load(Ordering::Acquire) {
      return Err(value);
    }

    let mut pos = self.tail.load(Ordering::Relaxed);
    loop {
      let slot = &self.slots[pos & self.mask];
      let seq = slot.sequence.load(Ordering::Acquire);
      let diff = seq as isize - pos as isize;

      if diff == 0 {
        if self
          .tail
          .compare_exchange_weak(
            pos,
            pos + 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
          )
          .is_ok()
        {
          // SAFETY: this producer reserved this slot by advancing `tail`, so
          // no other producer can write it before the slot is released again.
          unsafe {
            slot.value.get().write(MaybeUninit::new(value));
          }
          slot.sequence.store(pos + 1, Ordering::Release);
          return Ok(());
        }

        pos = self.tail.load(Ordering::Relaxed);
      } else if diff < 0 {
        return Err(value);
      } else {
        pos = self.tail.load(Ordering::Relaxed);
      }
    }
  }

  fn try_dequeue(&self) -> Option<C> {
    let mut pos = self.head.load(Ordering::Relaxed);
    loop {
      let slot = &self.slots[pos & self.mask];
      let seq = slot.sequence.load(Ordering::Acquire);
      let diff = seq as isize - (pos + 1) as isize;

      if diff == 0 {
        self.head.store(pos + 1, Ordering::Relaxed);
        // SAFETY: the producer published this slot with a release store and
        // this is the only consumer, so reading and taking the value is safe.
        let value = unsafe { slot.value.get().read().assume_init() };
        slot.sequence.store(pos + self.mask + 1, Ordering::Release);
        return Some(value);
      } else if diff < 0 {
        return None;
      } else {
        pos = self.head.load(Ordering::Relaxed);
      }
    }
  }

  fn wake_consumer(&self) {
    if self.consumer_waiting.swap(false, Ordering::AcqRel)
      && let Ok(mut waker) = self.consumer_waker.lock()
      && let Some(waker) = waker.take()
    {
      waker.wake();
    }
  }

  fn wake_producers(&self) {
    if self.producer_waiting.swap(false, Ordering::AcqRel) {
      let wakers = self
        .producer_wakers
        .lock()
        .map(|mut wakers| std::mem::take(&mut *wakers))
        .unwrap_or_default();
      for waker in wakers {
        waker.wake();
      }
    }
  }

  fn register_consumer_waker(&self, waker: &Waker) {
    if let Ok(mut stored) = self.consumer_waker.lock() {
      match stored.as_ref() {
        Some(existing) if existing.will_wake(waker) => {},
        _ => *stored = Some(waker.clone()),
      }
    }
    self.consumer_waiting.store(true, Ordering::Release);
  }

  fn register_producer_waker(&self, waker: &Waker) {
    if let Ok(mut stored) = self.producer_wakers.lock()
      && !stored.iter().any(|existing| existing.will_wake(waker))
    {
      stored.push(waker.clone());
    }
    // Publish the waiting flag after the waker is visible, so a consumer that
    // observes the flag always finds the waker in the list.
    self.producer_waiting.store(true, Ordering::Release);
  }
}

impl<C> Drop for Shared<C> {
  fn drop(&mut self) {
    while let Some(value) = self.try_dequeue() {
      drop(value);
    }
  }
}

/// A cloneable handle used to push commands into a protocol loop.
///
/// A sender is cheap to clone and may be held by protocol code, asynchronous
/// side-effect tasks or external callers.
///
/// # Examples
///
/// ```rust
/// use protocol::command;
///
/// let (sender, _receiver) = command::slots::<u32>(4);
/// assert!(sender.try_send(1).is_ok());
/// ```
pub struct CommandSender<C> {
  shared: Arc<Shared<C>>,
}

impl<C> Clone for CommandSender<C> {
  fn clone(&self) -> Self {
    self.shared.senders.fetch_add(1, Ordering::Relaxed);
    Self { shared: Arc::clone(&self.shared) }
  }
}

impl<C> Drop for CommandSender<C> {
  fn drop(&mut self) {
    if self.shared.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
      self.shared.wake_consumer();
    }
  }
}

impl<C> CommandSender<C> {
  /// Attempts to push `command` without waiting.
  ///
  /// # Errors
  ///
  /// Returns the command back when the slots are full or the receiver has been
  /// dropped.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command;
  ///
  /// let (sender, _receiver) = command::slots::<u32>(2);
  /// assert!(sender.try_send(1).is_ok());
  /// assert!(sender.try_send(2).is_ok());
  /// assert_eq!(sender.try_send(3), Err(3));
  /// ```
  pub fn try_send(&self, command: C) -> Result<(), C> {
    self.shared.try_enqueue(command)?;
    self.shared.wake_consumer();
    Ok(())
  }

  /// Pushes `command`, waiting while the slots are full.
  ///
  /// # Errors
  ///
  /// Returns [`SendError`] wrapping the command when the receiver has been
  /// dropped.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command;
  ///
  /// async fn example() {
  ///   let (sender, _receiver) = command::slots::<u32>(4);
  ///   sender.send(1).await.unwrap();
  /// }
  /// ```
  pub async fn send(&self, command: C) -> Result<(), SendError<C>> {
    let mut command = Some(command);
    std::future::poll_fn(|cx| {
      let value = command.take().expect("command is present until completion");

      match self.shared.try_enqueue(value) {
        Ok(()) => {
          self.shared.wake_consumer();
          Poll::Ready(Ok(()))
        },
        Err(value) => {
          if self.shared.receiver_closed.load(Ordering::Acquire) {
            return Poll::Ready(Err(SendError(value)));
          }

          self.shared.register_producer_waker(cx.waker());

          // Retry after registration so a concurrent dequeue cannot be
          // missed between observing a full queue and registering the waker.
          match self.shared.try_enqueue(value) {
            Ok(()) => {
              self.shared.wake_consumer();
              Poll::Ready(Ok(()))
            },
            Err(value) => {
              if self.shared.receiver_closed.load(Ordering::Acquire) {
                return Poll::Ready(Err(SendError(value)));
              }
              command = Some(value);
              Poll::Pending
            },
          }
        },
      }
    })
    .await
  }

  /// Returns the number of command slots.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command;
  ///
  /// let (sender, _receiver) = command::slots::<u32>(3);
  /// assert_eq!(sender.capacity(), 4);
  /// ```
  pub fn capacity(&self) -> usize {
    self.shared.slots.len()
  }
}

/// The receiving end of a command slot ring.
///
/// The receiver is owned by the driver loop and is polled with
/// [`poll_recv`](Self::poll_recv) or awaited with [`recv`](Self::recv).
///
/// # Examples
///
/// ```rust
/// use protocol::command;
///
/// let (sender, mut receiver) = command::slots::<u32>(2);
/// sender.try_send(7).unwrap();
///
/// let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
/// assert!(matches!(receiver.poll_recv(&mut cx), std::task::Poll::Ready(Some(7))));
/// ```
pub struct CommandReceiver<C> {
  shared: Arc<Shared<C>>,
}

impl<C> Drop for CommandReceiver<C> {
  fn drop(&mut self) {
    self.shared.receiver_closed.store(true, Ordering::Release);
    self.shared.wake_producers();
    while let Some(value) = self.shared.try_dequeue() {
      drop(value);
    }
  }
}

impl<C> CommandReceiver<C> {
  /// Polls for the next command.
  ///
  /// # Returns
  ///
  /// `Poll::Ready(Some(command))` when a command is available,
  /// `Poll::Ready(None)` when every sender has been dropped, and
  /// `Poll::Pending` otherwise after registering the current waker.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command;
  ///
  /// let (sender, mut receiver) = command::slots::<u32>(2);
  /// sender.try_send(1).unwrap();
  ///
  /// let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
  /// assert!(matches!(receiver.poll_recv(&mut cx), std::task::Poll::Ready(Some(1))));
  /// ```
  pub fn poll_recv(&self, cx: &mut Context<'_>) -> Poll<Option<C>> {
    if let Some(command) = self.shared.try_dequeue() {
      self.shared.wake_producers();
      return Poll::Ready(Some(command));
    }

    if self.shared.senders.load(Ordering::Acquire) == 0 {
      return Poll::Ready(None);
    }

    self.shared.register_consumer_waker(cx.waker());

    if let Some(command) = self.shared.try_dequeue() {
      self.shared.wake_producers();
      return Poll::Ready(Some(command));
    }

    if self.shared.senders.load(Ordering::Acquire) == 0 {
      return Poll::Ready(None);
    }

    Poll::Pending
  }

  /// Receives the next command, or `None` once every sender has been dropped.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command;
  ///
  /// async fn example() {
  ///   let (sender, mut receiver) = command::slots::<u32>(2);
  ///   sender.try_send(1).unwrap();
  ///   assert_eq!(receiver.recv().await, Some(1));
  /// }
  /// ```
  pub async fn recv(&self) -> Option<C> {
    std::future::poll_fn(|cx| self.poll_recv(cx)).await
  }

  fn sender(&self) -> CommandSender<C> {
    self.shared.senders.fetch_add(1, Ordering::Relaxed);
    CommandSender { shared: Arc::clone(&self.shared) }
  }
}

/// A lazily initialized command slot ring shared by a driver and its protocol.
///
/// The ring is not allocated until the first call to [`sender`](Self::sender),
/// so a connection or socket that never uses commands pays no command storage
/// cost. Once initialized, the same receiver is reused for the lifetime of the
/// driver.
///
/// # Examples
///
/// ```rust
/// use protocol::command::CommandCell;
///
/// let cell = CommandCell::<u32>::new();
/// assert!(!cell.is_initialized());
///
/// let sender = cell.sender();
/// assert!(cell.is_initialized());
/// sender.try_send(1).unwrap();
/// ```
pub struct CommandCell<C> {
  capacity: usize,
  receiver: OnceLock<CommandReceiver<C>>,
}

impl<C> Default for CommandCell<C> {
  fn default() -> Self {
    Self::new()
  }
}

impl<C> CommandCell<C> {
  /// Creates a cell whose ring uses [`DEFAULT_CAPACITY`] slots when initialized.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::new();
  /// assert_eq!(cell.sender().capacity(), 64);
  /// ```
  pub fn new() -> Self {
    Self::with_capacity(DEFAULT_CAPACITY)
  }

  /// Creates a cell whose ring uses `capacity` slots when initialized.
  ///
  /// The capacity follows the same rounding rules as [`slots`]: it is rounded
  /// up to the next power of two and is at least two.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::with_capacity(8);
  /// assert_eq!(cell.sender().capacity(), 8);
  /// ```
  pub fn with_capacity(capacity: usize) -> Self {
    Self { capacity, receiver: OnceLock::new() }
  }

  /// Returns whether the command slots have been allocated.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::new();
  /// assert!(!cell.is_initialized());
  /// let _ = cell.sender();
  /// assert!(cell.is_initialized());
  /// ```
  pub fn is_initialized(&self) -> bool {
    self.receiver.get().is_some()
  }

  /// Returns a sender, allocating the command slots on the first call.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::new();
  /// let sender = cell.sender();
  /// assert!(sender.try_send(1).is_ok());
  /// ```
  pub fn sender(&self) -> CommandSender<C> {
    self.receiver.get_or_init(|| slots(self.capacity).1).sender()
  }

  /// Returns whether at least one sender is currently alive.
  ///
  /// An uninitialized cell has no senders.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::new();
  /// assert!(!cell.has_senders());
  /// let sender = cell.sender();
  /// assert!(cell.has_senders());
  /// drop(sender);
  /// assert!(!cell.has_senders());
  /// ```
  pub fn has_senders(&self) -> bool {
    self.receiver.get().is_some_and(|receiver| {
      receiver.shared.senders.load(Ordering::Acquire) > 0
    })
  }

  /// Returns whether polling the receiver can make progress.
  ///
  /// This is true when a sender is alive or when queued commands still need
  /// to be drained, even if every sender has already been dropped.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::new();
  /// assert!(!cell.is_active());
  /// let sender = cell.sender();
  /// sender.try_send(1).unwrap();
  /// drop(sender);
  /// assert!(cell.is_active());
  /// ```
  pub fn is_active(&self) -> bool {
    self.receiver.get().is_some_and(|receiver| {
      let shared = &receiver.shared;
      shared.senders.load(Ordering::Acquire) > 0
        || shared.head.load(Ordering::Acquire)
          != shared.tail.load(Ordering::Acquire)
    })
  }

  /// Polls for the next command.
  ///
  /// An uninitialized cell returns `Poll::Pending` without registering a
  /// waker, because no sender can exist until [`sender`](Self::sender) is
  /// called.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command::CommandCell;
  ///
  /// let cell = CommandCell::<u32>::new();
  /// let sender = cell.sender();
  /// sender.try_send(1).unwrap();
  /// let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
  /// assert!(matches!(cell.poll_recv(&mut cx), std::task::Poll::Ready(Some(1))));
  /// ```
  pub fn poll_recv(&self, cx: &mut Context<'_>) -> Poll<Option<C>> {
    match self.receiver.get() {
      Some(receiver) => receiver.poll_recv(cx),
      None => Poll::Pending,
    }
  }
}

/// The error returned by [`CommandSender::send`] when the receiver is gone.
///
/// # Examples
///
/// ```rust
/// use protocol::command;
///
/// async fn example() {
///   let (sender, receiver) = command::slots::<u32>(2);
///   drop(receiver);
///   let error = sender.send(1).await.unwrap_err();
///   assert_eq!(error.into_inner(), 1);
/// }
/// ```
pub struct SendError<C>(C);

impl<C> SendError<C> {
  /// Consumes the error and returns the command that could not be sent.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::command;
  ///
  /// async fn example() {
  ///   let (sender, receiver) = command::slots::<u32>(2);
  ///   drop(receiver);
  ///   let error = sender.send(5).await.unwrap_err();
  ///   assert_eq!(error.into_inner(), 5);
  /// }
  /// ```
  pub fn into_inner(self) -> C {
    self.0
  }
}

impl<C: fmt::Debug> fmt::Debug for SendError<C> {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_tuple("SendError").field(&self.0).finish()
  }
}

impl<C> fmt::Display for SendError<C> {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("command receiver has been closed")
  }
}

impl<C: fmt::Debug> std::error::Error for SendError<C> {}

/// Creates a bounded command slot ring and returns its sender and receiver.
///
/// The capacity is rounded up to the next power of two and is at least two.
/// Every connection or datagram socket owns one ring, so external tasks and
/// protocol code can share a clone of the sender while the driver polls the
/// single receiver.
///
/// # Examples
///
/// ```rust
/// use protocol::command;
///
/// let (sender, receiver) = command::slots::<u32>(command::DEFAULT_CAPACITY);
/// assert_eq!(sender.capacity(), 64);
/// drop(receiver);
/// ```
pub fn slots<C>(capacity: usize) -> (CommandSender<C>, CommandReceiver<C>) {
  let shared = Arc::new(Shared::new(capacity));
  (CommandSender { shared: Arc::clone(&shared) }, CommandReceiver { shared })
}

#[cfg(test)]
mod tests {
  use std::{
    sync::{
      Arc,
      atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
  };

  use super::*;

  struct CountingWaker(AtomicUsize);

  impl Wake for CountingWaker {
    fn wake(self: Arc<Self>) {
      self.0.fetch_add(1, Ordering::SeqCst);
    }
  }

  fn counting_waker() -> (Arc<CountingWaker>, Waker) {
    let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
    (counter.clone(), Waker::from(counter))
  }

  #[test]
  fn command_cell_allocates_lazily_and_keeps_working_after_sender_drop() {
    let cell = CommandCell::<u32>::new();
    let (_counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);

    assert!(!cell.is_initialized());
    assert!(!cell.has_senders());
    assert!(matches!(cell.poll_recv(&mut cx), Poll::Pending));

    let sender = cell.sender();
    assert!(cell.is_initialized());
    assert!(cell.has_senders());
    sender.try_send(1).unwrap();
    assert!(matches!(cell.poll_recv(&mut cx), Poll::Ready(Some(1))));

    drop(sender);
    assert!(!cell.has_senders());
    assert!(matches!(cell.poll_recv(&mut cx), Poll::Ready(None)));

    let sender = cell.sender();
    assert!(cell.has_senders());
    sender.try_send(2).unwrap();
    assert!(matches!(cell.poll_recv(&mut cx), Poll::Ready(Some(2))));
  }

  #[test]
  fn slots_preserve_fifo_order() {
    let (sender, receiver) = slots::<u32>(4);
    for value in 0..4 {
      assert!(sender.try_send(value).is_ok());
    }
    assert_eq!(sender.try_send(4), Err(4));

    let (_counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);
    for value in 0..4 {
      assert!(
        matches!(receiver.poll_recv(&mut cx), Poll::Ready(Some(v)) if v == value)
      );
    }
    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Pending));
  }

  #[test]
  fn dropping_every_sender_closes_the_receiver() {
    let (sender, receiver) = slots::<u32>(2);
    let clone = sender.clone();
    drop(sender);

    let (_counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);
    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Pending));

    drop(clone);
    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Ready(None)));
  }

  #[test]
  fn enqueue_wakes_a_waiting_consumer() {
    let (sender, receiver) = slots::<u32>(2);
    let (counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);

    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Pending));
    assert_eq!(counter.0.load(Ordering::SeqCst), 0);

    sender.try_send(1).unwrap();
    assert_eq!(counter.0.load(Ordering::SeqCst), 1);
    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Ready(Some(1))));
  }

  #[test]
  fn dequeue_wakes_a_waiting_producer() {
    let (sender, receiver) = slots::<u32>(2);
    sender.try_send(1).unwrap();
    sender.try_send(2).unwrap();

    let (counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);

    let mut future = Box::pin(sender.send(3));
    assert!(matches!(future.as_mut().poll(&mut cx), Poll::Pending));
    assert_eq!(counter.0.load(Ordering::SeqCst), 0);

    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Ready(Some(1))));
    assert_eq!(counter.0.load(Ordering::SeqCst), 1);

    assert!(matches!(future.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Ready(Some(2))));
    assert!(matches!(receiver.poll_recv(&mut cx), Poll::Ready(Some(3))));
  }

  #[test]
  fn dropping_the_receiver_drops_queued_commands_and_errors_senders() {
    #[derive(Debug)]
    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
      fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
      }
    }

    let dropped = Arc::new(AtomicUsize::new(0));
    let (sender, receiver) = slots::<DropCounter>(4);
    sender.try_send(DropCounter(dropped.clone())).unwrap();
    drop(receiver);

    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    let error =
      futures_lite_block_on(sender.send(DropCounter(dropped.clone())));
    let error = error.expect_err("the receiver is gone");
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    drop(error.into_inner());
    assert_eq!(dropped.load(Ordering::SeqCst), 2);
  }

  fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
    let (_counter, waker) = counting_waker();
    let mut future = Box::pin(future);
    let mut cx = Context::from_waker(&waker);
    loop {
      if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
        return output;
      }
    }
  }
}
