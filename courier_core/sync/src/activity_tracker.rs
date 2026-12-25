use std::{
  future::Future,
  pin::Pin,
  sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
  },
  task::{Context, Poll},
};

use crate::waiter::Waiter;

/// Tracks the number of active operations and lets callers wait for zero.
///
/// # Examples
///
/// ```
/// use sync::activity_tracker::ActivityTracker;
///
/// let tracker = ActivityTracker::new();
/// tracker.acquire();
/// assert_eq!(tracker.count(), 1);
/// tracker.release();
/// assert!(tracker.is_zero());
/// ```
pub struct ActivityTracker {
  active: AtomicUsize,
  waiters: Mutex<Vec<Arc<Waiter>>>,
}

impl ActivityTracker {
  /// Creates a tracker with no active operations.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::activity_tracker::ActivityTracker;
  ///
  /// let tracker = ActivityTracker::new();
  /// assert!(tracker.is_zero());
  /// ```
  pub fn new() -> Self {
    Self { active: AtomicUsize::new(0), waiters: Mutex::new(Vec::new()) }
  }

  /// Records one active operation.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::activity_tracker::ActivityTracker;
  ///
  /// let tracker = ActivityTracker::new();
  /// tracker.acquire();
  /// assert_eq!(tracker.count(), 1);
  /// ```
  pub fn acquire(&self) {
    self.active.fetch_add(1, Ordering::Relaxed);
  }

  /// Records that one active operation has finished.
  ///
  /// When the count reaches zero, every waiter is woken.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::activity_tracker::ActivityTracker;
  ///
  /// let tracker = ActivityTracker::new();
  /// tracker.acquire();
  /// tracker.release();
  /// assert!(tracker.is_zero());
  /// ```
  pub fn release(&self) {
    if self.active.fetch_sub(1, Ordering::AcqRel) == 1 {
      let waiters = {
        let mut state = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *state)
      };

      for waiter in waiters {
        waiter.wake();
      }
    }
  }

  /// Returns the number of active operations.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::activity_tracker::ActivityTracker;
  ///
  /// let tracker = ActivityTracker::new();
  /// assert_eq!(tracker.count(), 0);
  /// ```
  pub fn count(&self) -> usize {
    self.active.load(Ordering::Acquire)
  }

  /// Returns whether there are no active operations.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::activity_tracker::ActivityTracker;
  ///
  /// let tracker = ActivityTracker::new();
  /// assert!(tracker.is_zero());
  /// ```
  pub fn is_zero(&self) -> bool {
    self.count() == 0
  }

  /// Waits for the count to become zero.
  ///
  /// If the count is already zero, the returned future resolves immediately.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::activity_tracker::ActivityTracker;
  ///
  /// # async fn demo() {
  /// let tracker = ActivityTracker::new();
  /// tracker.wait().await;
  /// # }
  /// ```
  pub fn wait(&self) -> WaitForZero<'_> {
    WaitForZero { tracker: self, waiter: None, registered: false }
  }
}

impl Default for ActivityTracker {
  fn default() -> Self {
    Self::new()
  }
}

/// A future that resolves when an [`ActivityTracker`] reaches zero.
///
/// The future is created by [`ActivityTracker::wait`].
///
/// # Examples
///
/// ```
/// use sync::activity_tracker::ActivityTracker;
///
/// # async fn demo() {
/// let tracker = ActivityTracker::new();
/// let wait = tracker.wait();
/// wait.await;
/// # }
/// ```
#[must_use = "futures do nothing unless awaited"]
pub struct WaitForZero<'a> {
  tracker: &'a ActivityTracker,
  waiter: Option<Arc<Waiter>>,
  registered: bool,
}

impl Future for WaitForZero<'_> {
  type Output = ();

  fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
    let this = self.get_mut();

    if this.tracker.is_zero() {
      return Poll::Ready(());
    }

    let waiter = this.waiter.get_or_insert_with(Waiter::new).clone();
    waiter.set_waker(cx.waker());

    if !this.registered {
      let mut state =
        this.tracker.waiters.lock().unwrap_or_else(|e| e.into_inner());

      if this.tracker.is_zero() {
        return Poll::Ready(());
      }

      state.push(waiter);
      this.registered = true;
    }

    if this.tracker.is_zero() {
      return Poll::Ready(());
    }

    Poll::Pending
  }
}

impl Drop for WaitForZero<'_> {
  fn drop(&mut self) {
    if !self.registered {
      return;
    }

    if let Some(waiter) = &self.waiter {
      let mut state =
        self.tracker.waiters.lock().unwrap_or_else(|e| e.into_inner());
      state.retain(|item| !Arc::ptr_eq(item, waiter));
    }
  }
}

#[cfg(test)]
mod tests {
  use std::{
    future::Future,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
  };

  use tokio::time::timeout;

  use super::*;

  struct ThreadWaker(thread::Thread);

  impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
      self.0.unpark();
    }
  }

  fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut context = Context::from_waker(&waker);

    loop {
      match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => return value,
        Poll::Pending => thread::park(),
      }
    }
  }

  #[test]
  fn wait_returns_immediately_without_a_runtime() {
    let tracker = ActivityTracker::new();

    block_on(tracker.wait());
  }

  #[test]
  fn wait_after_release_returns_without_a_runtime() {
    let tracker = ActivityTracker::new();
    tracker.acquire();
    tracker.release();

    block_on(tracker.wait());
  }

  #[tokio::test]
  async fn release_to_zero_wakes_every_waiter() {
    let tracker = Arc::new(ActivityTracker::new());
    tracker.acquire();
    tracker.acquire();
    let mut waiters = Vec::new();

    for _ in 0..3 {
      let tracker = tracker.clone();
      waiters.push(tokio::spawn(async move { tracker.wait().await }));
    }

    tokio::time::sleep(Duration::from_millis(10)).await;
    tracker.release();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(waiters.iter().all(|waiter| !waiter.is_finished()));

    tracker.release();

    for waiter in waiters {
      timeout(Duration::from_secs(1), waiter)
        .await
        .expect("waiter should be woken")
        .expect("waiter task should not panic");
    }
  }

  #[tokio::test]
  async fn dropping_waiter_removes_registration() {
    let tracker = ActivityTracker::new();
    tracker.acquire();
    {
      let wait = tracker.wait();
      tokio::pin!(wait);
      let waker = Waker::noop();
      let mut context = Context::from_waker(waker);
      assert!(wait.as_mut().poll(&mut context).is_pending());
    }

    let state = tracker.waiters.lock().unwrap_or_else(|e| e.into_inner());
    assert!(state.is_empty());
  }

  #[test]
  fn futures_are_send() {
    fn assert_send<T: Send>() {}

    assert_send::<crate::CancellationToken>();
    assert_send::<crate::WaitForCancellation<'static>>();
    assert_send::<WaitForZero<'static>>();
  }
}
