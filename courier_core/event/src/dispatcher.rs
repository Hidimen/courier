use std::{
  any::{Any, TypeId},
  future::{Future, poll_fn},
  panic::{AssertUnwindSafe, catch_unwind},
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, AtomicUsize, Ordering},
  },
  task::Poll,
};

use dashmap::DashMap;
use logger::error;
use tokio::{
  select,
  sync::mpsc::{Sender, error::TrySendError},
  task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::{
  Event,
  error::{EmitError, ListenerError},
  listener::{
    AsyncListener, AsyncListenerWrapper, Listener, ListenerId, ListenerWrapper,
  },
};

static DISPATCHER: OnceLock<Arc<Dispatcher>> = OnceLock::new();

pub struct Dispatcher {
  /// The send half of the event channel. It is taken by
  /// [`shutdown`](Self::shutdown), which closes the channel and lets the
  /// event loop drain the remaining events before exiting.
  sender: Mutex<Option<Sender<Box<dyn Event>>>>,
  listeners: Arc<DashMap<TypeId, Vec<Arc<ListenerWrapper>>>>,
  async_listeners: Arc<DashMap<TypeId, Vec<Arc<AsyncListenerWrapper>>>>,
  cancellation_token: CancellationToken,
  /// Handle of the event loop task, joined by
  /// [`shutdown`](Self::shutdown).
  handle: Mutex<Option<JoinHandle<()>>>,
  next_id: AtomicUsize,
  /// Number of events the dispatcher had to drop.
  dropped: AtomicU64,
}

impl Default for Dispatcher {
  fn default() -> Self {
    Self::new(1024)
  }
}

impl Dispatcher {
  pub fn new(capacity: usize) -> Self {
    let listeners =
      Arc::new(DashMap::<TypeId, Vec<Arc<ListenerWrapper>>>::new());
    let listeners_cloned = listeners.clone();
    let async_listeners =
      Arc::new(DashMap::<TypeId, Vec<Arc<AsyncListenerWrapper>>>::new());
    let async_listeners_cloned = async_listeners.clone();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(capacity);
    let cancellation_token = CancellationToken::new();
    let cancellation_token_cloned = cancellation_token.clone();

    let handle = tokio::spawn(async move {
      let listeners = listeners_cloned;
      let async_listeners = async_listeners_cloned;

      loop {
        let res: Option<Box<dyn Event>> = select! {
          message = receiver.recv() => message,
          _ = cancellation_token_cloned.cancelled() => break
        };

        let Some(msg) = res else {
          break;
        };

        deliver(&listeners, &async_listeners, msg.as_ref()).await;
      }
    });

    Self {
      sender: Mutex::new(Some(sender)),
      listeners,
      async_listeners,
      cancellation_token,
      handle: Mutex::new(Some(handle)),
      next_id: AtomicUsize::new(0),
      dropped: AtomicU64::new(0),
    }
  }

  pub fn install(self) -> Arc<Self> {
    let this = Arc::new(self);

    if DISPATCHER.set(this.clone()).is_err() {
      panic!("Dispatcher is installed twice");
    }

    this
  }

  pub fn get_instance() -> Arc<Self> {
    if let Some(this) = DISPATCHER.get() {
      this.clone()
    } else {
      panic!("Dispatcher is not installed yet");
    }
  }

  pub fn try_get_instance() -> Option<Arc<Self>> {
    DISPATCHER.get().cloned()
  }

  #[must_use = "ListenerId should be used because cancellation needs it"]
  pub fn on<E: Event, F>(&self, listener: F) -> ListenerId
  where
    F: Fn(&E) + Send + Sync + 'static,
  {
    let listener_id = self.next_listener_id::<E>();
    let wrapper = Arc::new(ListenerWrapper::new(
      move |event: &E| {
        listener(event);
        Ok(())
      },
      listener_id,
    ));

    self.listeners.entry(TypeId::of::<E>()).or_default().push(wrapper);

    listener_id
  }

  #[must_use = "ListenerId should be used because cancellation needs it"]
  pub fn register<E: Event, L: Listener<E>>(&self, listener: L) -> ListenerId {
    let listener_id = self.next_listener_id::<E>();
    let wrapper = Arc::new(ListenerWrapper::new(listener, listener_id));

    self.listeners.entry(TypeId::of::<E>()).or_default().push(wrapper);

    listener_id
  }

  #[must_use = "ListenerId should be used because cancellation needs it"]
  pub fn register_async<E: Event, L: AsyncListener<E>>(
    &self, listener: L,
  ) -> ListenerId {
    let listener_id = self.next_listener_id::<E>();
    let wrapper = Arc::new(AsyncListenerWrapper::new(listener, listener_id));

    self.async_listeners.entry(TypeId::of::<E>()).or_default().push(wrapper);

    listener_id
  }

  /// Removes the listener identified by `id`.
  ///
  /// The listener may have been registered as a synchronous or an
  /// asynchronous one; both tables are searched, and only the listener that
  /// carries `id` is removed. Unknown ids are ignored.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::any::Any;
  ///
  /// use event::{Dispatcher, Event};
  ///
  /// struct Ping;
  ///
  /// impl Event for Ping {
  ///   fn as_any(&self) -> &dyn Any {
  ///     self
  ///   }
  ///
  ///   fn name(&self) -> &'static str {
  ///     "test:ping"
  ///   }
  /// }
  ///
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() {
  /// let dispatcher = Dispatcher::new(8);
  /// let id = dispatcher.on::<Ping, _>(|_: &Ping| {});
  ///
  /// dispatcher.unregister(id);
  /// # }
  /// ```
  pub fn unregister(&self, id: ListenerId) {
    if let Some(mut list) = self.listeners.get_mut(&id.type_id) {
      list.retain(|item| item.id != id);
    }

    if let Some(mut list) = self.async_listeners.get_mut(&id.type_id) {
      list.retain(|item| item.id != id);
    }
  }

  /// Hands `event` to the event loop.
  ///
  /// # Errors
  ///
  /// Returns [`EmitError::Full`] when the queue is full and
  /// [`EmitError::Closed`] when the dispatcher has already stopped. The
  /// event is dropped in both cases and counted by
  /// [`dropped`](Self::dropped).
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use std::any::Any;
  ///
  /// use event::{Dispatcher, Event};
  ///
  /// struct Ping;
  ///
  /// impl Event for Ping {
  ///   fn as_any(&self) -> &dyn Any {
  ///     self
  ///   }
  ///
  ///   fn name(&self) -> &'static str {
  ///     "test:ping"
  ///   }
  /// }
  ///
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() {
  /// let dispatcher = Dispatcher::new(8);
  ///
  /// assert!(dispatcher.emit(Ping).is_ok());
  /// # }
  /// ```
  pub fn emit<E: Event>(&self, event: E) -> Result<(), EmitError> {
    let Ok(sender) = self.sender.lock() else {
      self.dropped.fetch_add(1, Ordering::Relaxed);

      return Err(EmitError::Closed);
    };

    let Some(sender) = sender.as_ref() else {
      self.dropped.fetch_add(1, Ordering::Relaxed);

      return Err(EmitError::Closed);
    };

    match sender.try_send(Box::new(event)) {
      Ok(()) => Ok(()),
      Err(failure) => {
        self.dropped.fetch_add(1, Ordering::Relaxed);

        Err(match failure {
          TrySendError::Full(_) => EmitError::Full,
          TrySendError::Closed(_) => EmitError::Closed,
        })
      },
    }
  }

  /// Returns how many events the dispatcher has dropped so far.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() {
  /// let dispatcher = event::Dispatcher::new(8);
  ///
  /// assert_eq!(dispatcher.dropped(), 0);
  /// # }
  /// ```
  pub fn dropped(&self) -> u64 {
    self.dropped.load(Ordering::Relaxed)
  }

  /// Stops the event loop.
  ///
  /// Events that are still queued are delivered to their listeners
  /// before the background task exits, and this only returns once that
  /// task has finished, so nothing is lost while shutting down. Events
  /// emitted afterwards are silently dropped.
  ///
  /// **Note**: do not call this from inside a listener — it waits for
  /// the very task that runs the listeners.
  pub async fn shutdown(&self) {
    // Dropping the sender closes the channel: the loop delivers the
    // events that are still queued and then exits on its own.
    if let Ok(mut sender) = self.sender.lock() {
      sender.take();
    }

    let handle = self.handle.lock().ok().and_then(|mut handle| handle.take());

    if let Some(handle) = handle {
      let _ = handle.await;
    }
  }

  fn next_listener_id<E: Event>(&self) -> ListenerId {
    ListenerId {
      type_id: TypeId::of::<E>(),
      id: self.next_id.fetch_add(1, Ordering::Release),
    }
  }
}

impl Drop for Dispatcher {
  fn drop(&mut self) {
    self.cancellation_token.cancel();
  }
}

/// Delivers `event` to every listener registered for its type.
async fn deliver(
  listeners: &DashMap<TypeId, Vec<Arc<ListenerWrapper>>>,
  async_listeners: &DashMap<TypeId, Vec<Arc<AsyncListenerWrapper>>>,
  event: &(dyn Event + 'static),
) {
  let type_id = Event::type_id(event);
  let name = event.name();

  // The snapshots are taken before any listener runs: the shard guard must
  // not be held across user code, which may register, unregister or emit
  // again, and would otherwise deadlock on the same shard.
  let sync_list: Vec<Arc<ListenerWrapper>> = listeners
    .get(&type_id)
    .map(|list| list.iter().cloned().collect())
    .unwrap_or_default();

  for item in sync_list {
    let id = item.id;

    // A panicking listener must not take the loop down with it: that would
    // silently stop every future delivery.
    match catch_unwind(AssertUnwindSafe(|| item.execute(event))) {
      Ok(Ok(())) => {},
      Ok(Err(failure)) => report_failure(name, id, &failure),
      Err(payload) => report_panic(name, id, payload.as_ref()),
    }
  }

  let async_list: Vec<Arc<AsyncListenerWrapper>> = async_listeners
    .get(&type_id)
    .map(|list| list.iter().cloned().collect())
    .unwrap_or_default();

  for item in async_list {
    let id = item.id;

    if let Some(Err(failure)) = guarded(item.execute(event), name, id).await {
      report_failure(name, id, &failure);
    }
  }
}

/// Reports a listener that returned an error.
fn report_failure(event: &str, id: ListenerId, failure: &ListenerError) {
  error!(
    namespace = "event",
    "Listener {} on `{}` failed: {}", id.id, event, failure
  );
}

/// Reports a listener that panicked.
fn report_panic(event: &str, id: ListenerId, payload: &(dyn Any + Send)) {
  let message = payload
    .downcast_ref::<&str>()
    .copied()
    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
    .unwrap_or("unknown panic payload");

  error!(
    namespace = "event",
    "Listener {} on `{}` panicked: {}", id.id, event, message
  );
}

/// Awaits `future`, turning a panic raised while polling it into `None`.
///
/// The future is dropped right after a caught panic instead of being polled
/// again: its state is unspecified at that point, which is exactly what the
/// surrounding [`catch_unwind`] requires to stay sound.
async fn guarded<F: Future>(
  future: F, event: &str, id: ListenerId,
) -> Option<F::Output> {
  let mut future = Box::pin(future);

  let outcome = poll_fn(|context| {
    match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context))) {
      Ok(Poll::Pending) => Poll::Pending,
      Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
      Err(payload) => Poll::Ready(Err(payload)),
    }
  })
  .await;

  match outcome {
    Ok(value) => Some(value),
    Err(payload) => {
      report_panic(event, id, payload.as_ref());

      None
    },
  }
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use tokio::{sync::mpsc, time::timeout};

  use super::*;

  struct Ping;

  impl Event for Ping {
    fn as_any(&self) -> &dyn Any {
      self
    }

    fn name(&self) -> &'static str {
      "test:ping"
    }
  }

  async fn next<T>(receiver: &mut mpsc::UnboundedReceiver<T>) -> T {
    timeout(Duration::from_secs(1), receiver.recv())
      .await
      .expect("the dispatcher did not deliver the event")
      .expect("the dispatcher closed the channel")
  }

  #[tokio::test]
  async fn unregister_keeps_the_other_listeners() {
    let dispatcher = Dispatcher::new(8);
    let (sender, mut receiver) = mpsc::unbounded_channel();

    let first = dispatcher.on::<Ping, _>({
      let sender = sender.clone();

      move |_| {
        let _ = sender.send("first");
      }
    });
    let second = dispatcher.on::<Ping, _>({
      let sender = sender.clone();

      move |_| {
        let _ = sender.send("second");
      }
    });

    dispatcher.unregister(first);
    dispatcher.emit(Ping).unwrap();

    assert_eq!(next(&mut receiver).await, "second");
    assert!(receiver.try_recv().is_err());

    dispatcher.unregister(second);
  }

  #[tokio::test]
  async fn unregister_removes_async_listeners() {
    let dispatcher = Dispatcher::new(8);
    let (sender, mut receiver) = mpsc::unbounded_channel();

    let id = dispatcher.register_async::<Ping, _>({
      let sender = sender.clone();

      move |_: &Ping| {
        let sender = sender.clone();

        async move {
          let _ = sender.send("async");

          Ok::<(), ListenerError>(())
        }
      }
    });

    dispatcher.emit(Ping).unwrap();
    assert_eq!(next(&mut receiver).await, "async");

    dispatcher.unregister(id);
    dispatcher.emit(Ping).unwrap();

    assert!(timeout(Duration::from_millis(50), receiver.recv()).await.is_err());
  }

  #[tokio::test]
  async fn a_panicking_listener_does_not_stop_the_loop() {
    let dispatcher = Dispatcher::new(8);
    let (sender, mut receiver) = mpsc::unbounded_channel();

    let _ = dispatcher.on::<Ping, _>(|_| panic!("boom"));
    let _ = dispatcher.on::<Ping, _>(move |_| {
      let _ = sender.send("alive");
    });

    dispatcher.emit(Ping).unwrap();
    assert_eq!(next(&mut receiver).await, "alive");

    dispatcher.emit(Ping).unwrap();
    assert_eq!(next(&mut receiver).await, "alive");
  }

  #[tokio::test]
  async fn a_listener_may_register_another_listener() {
    let dispatcher = Arc::new(Dispatcher::new(8));
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let (registered, mut registered_receiver) = mpsc::unbounded_channel();

    let nested = dispatcher.clone();

    let _ = dispatcher.on::<Ping, _>(move |_| {
      let sender = sender.clone();
      let nested = nested.clone();

      let _ = nested.on::<Ping, _>(move |_| {
        let _ = sender.send("nested");
      });
      let _ = registered.send(());
    });

    dispatcher.emit(Ping).unwrap();

    timeout(Duration::from_secs(1), registered_receiver.recv())
      .await
      .expect("the listener deadlocked while registering")
      .expect("the listener stopped");

    dispatcher.emit(Ping).unwrap();
    assert_eq!(next(&mut receiver).await, "nested");
  }

  #[tokio::test]
  async fn emit_reports_a_full_queue() {
    let dispatcher = Dispatcher::new(1);

    assert_eq!(dispatcher.emit(Ping), Ok(()));
    assert_eq!(dispatcher.emit(Ping), Err(EmitError::Full));
    assert_eq!(dispatcher.dropped(), 1);
  }

  #[tokio::test]
  async fn emit_reports_a_stopped_dispatcher() {
    let dispatcher = Dispatcher::new(4);

    dispatcher.shutdown().await;

    assert_eq!(dispatcher.emit(Ping), Err(EmitError::Closed));
    assert_eq!(dispatcher.dropped(), 1);
  }
}
