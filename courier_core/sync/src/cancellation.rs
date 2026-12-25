use std::{
  fmt,
  future::Future,
  pin::Pin,
  sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
  },
  task::{Context, Poll},
};

use crate::waiter::Waiter;

/// A token that can be cancelled to signal every waiter.
///
/// Cloning the token shares the same cancellation state. Calling
/// [`cancel`](Self::cancel) wakes every future returned by
/// [`cancelled`](Self::cancelled), and cancelling a parent token also cancels
/// every token created from it with [`child_token`](Self::child_token).
///
/// **Note**: dropping a token does not cancel it.
///
/// # Examples
///
/// ```
/// use sync::CancellationToken;
///
/// let token = CancellationToken::new();
/// token.cancel();
/// assert!(token.is_cancelled());
/// ```
#[derive(Clone)]
pub struct CancellationToken {
  inner: Arc<Node>,
}

struct Node {
  cancelled: AtomicBool,
  state: Mutex<State>,
}

struct State {
  waiters: Vec<Arc<Waiter>>,
  children: Vec<Weak<Node>>,
}

impl Node {
  fn new() -> Arc<Self> {
    Arc::new(Self {
      cancelled: AtomicBool::new(false),
      state: Mutex::new(State { waiters: Vec::new(), children: Vec::new() }),
    })
  }
}

impl CancellationToken {
  /// Creates a new token that has not been cancelled.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::CancellationToken;
  ///
  /// let token = CancellationToken::new();
  /// assert!(!token.is_cancelled());
  /// ```
  pub fn new() -> Self {
    Self { inner: Node::new() }
  }

  /// Creates a child token that is cancelled when this token is cancelled.
  ///
  /// Cancelling the child does not affect this token or its other children.
  /// If this token is already cancelled, the returned child is cancelled
  /// immediately.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::CancellationToken;
  ///
  /// let parent = CancellationToken::new();
  /// let child = parent.child_token();
  /// parent.cancel();
  /// assert!(child.is_cancelled());
  /// ```
  pub fn child_token(&self) -> Self {
    let child = Node::new();
    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());

    if self.inner.cancelled.load(Ordering::Acquire) {
      drop(state);
      let token = Self { inner: child };
      token.cancel();
      return token;
    }

    state.children.retain(|child| child.strong_count() > 0);
    state.children.push(Arc::downgrade(&child));

    Self { inner: child }
  }

  /// Cancels this token and every child token derived from it.
  ///
  /// Calling this method more than once has no additional effect. All
  /// waiting futures are woken, including futures that start waiting later.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::CancellationToken;
  ///
  /// let token = CancellationToken::new();
  /// token.cancel();
  /// token.cancel();
  /// assert!(token.is_cancelled());
  /// ```
  pub fn cancel(&self) {
    let mut stack = vec![self.inner.clone()];

    while let Some(node) = stack.pop() {
      if node.cancelled.swap(true, Ordering::AcqRel) {
        continue;
      }

      let (waiters, children) = {
        let mut state = node.state.lock().unwrap_or_else(|e| e.into_inner());
        (
          std::mem::take(&mut state.waiters),
          std::mem::take(&mut state.children),
        )
      };

      for waiter in waiters {
        waiter.wake();
      }

      for child in children {
        if let Some(child) = child.upgrade() {
          stack.push(child);
        }
      }
    }
  }

  /// Returns whether this token has been cancelled.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::CancellationToken;
  ///
  /// let token = CancellationToken::new();
  /// assert!(!token.is_cancelled());
  /// token.cancel();
  /// assert!(token.is_cancelled());
  /// ```
  pub fn is_cancelled(&self) -> bool {
    self.inner.cancelled.load(Ordering::Acquire)
  }

  /// Waits until this token is cancelled.
  ///
  /// If the token is already cancelled, the returned future resolves
  /// immediately.
  ///
  /// # Examples
  ///
  /// ```
  /// use sync::CancellationToken;
  ///
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() {
  /// let token = CancellationToken::new();
  /// let cloned = token.clone();
  ///
  /// token.cancel();
  /// cloned.cancelled().await;
  /// # }
  /// ```
  pub fn cancelled(&self) -> WaitForCancellation<'_> {
    WaitForCancellation { token: self, waiter: None, registered: false }
  }
}

impl Default for CancellationToken {
  fn default() -> Self {
    Self::new()
  }
}

impl fmt::Debug for CancellationToken {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CancellationToken")
      .field("cancelled", &self.is_cancelled())
      .finish()
  }
}

/// A future that resolves when its [`CancellationToken`] is cancelled.
///
/// The future is created by [`CancellationToken::cancelled`].
///
/// # Examples
///
/// ```
/// use sync::CancellationToken;
///
/// # async fn demo() {
/// let token = CancellationToken::new();
/// let wait = token.cancelled();
/// token.cancel();
/// wait.await;
/// # }
/// ```
#[must_use = "futures do nothing unless awaited"]
pub struct WaitForCancellation<'a> {
  token: &'a CancellationToken,
  waiter: Option<Arc<Waiter>>,
  registered: bool,
}

impl Future for WaitForCancellation<'_> {
  type Output = ();

  fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
    let this = self.get_mut();

    if this.token.is_cancelled() {
      return Poll::Ready(());
    }

    let waiter = this.waiter.get_or_insert_with(Waiter::new).clone();
    waiter.set_waker(cx.waker());

    if !this.registered {
      let mut state =
        this.token.inner.state.lock().unwrap_or_else(|e| e.into_inner());

      if this.token.is_cancelled() {
        return Poll::Ready(());
      }

      state.waiters.push(waiter);
      this.registered = true;
    }

    if this.token.is_cancelled() {
      return Poll::Ready(());
    }

    Poll::Pending
  }
}

impl Drop for WaitForCancellation<'_> {
  fn drop(&mut self) {
    if !self.registered {
      return;
    }

    if let Some(waiter) = &self.waiter {
      let mut state =
        self.token.inner.state.lock().unwrap_or_else(|e| e.into_inner());
      state.waiters.retain(|item| !Arc::ptr_eq(item, waiter));
    }
  }
}

#[cfg(test)]
mod tests {
  use std::{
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
  fn cancel_is_idempotent_and_clones_share_state() {
    let token = CancellationToken::new();
    let clone = token.clone();

    token.cancel();
    token.cancel();

    assert!(clone.is_cancelled());
    assert!(format!("{clone:?}").contains("cancelled: true"));
  }

  #[test]
  fn dropping_a_token_does_not_cancel_it() {
    let token = CancellationToken::new();
    let clone = token.clone();

    drop(token);

    assert!(!clone.is_cancelled());
  }

  #[test]
  fn cancelled_future_resolves_immediately_without_a_runtime() {
    let token = CancellationToken::new();
    token.cancel();

    block_on(token.cancelled());
  }

  #[test]
  fn child_of_cancelled_parent_is_cancelled_immediately() {
    let parent = CancellationToken::new();
    parent.cancel();

    let child = parent.child_token();

    assert!(child.is_cancelled());
  }

  #[test]
  fn cancelling_child_does_not_affect_parent_or_sibling() {
    let parent = CancellationToken::new();
    let first = parent.child_token();
    let second = parent.child_token();

    first.cancel();

    assert!(first.is_cancelled());
    assert!(!parent.is_cancelled());
    assert!(!second.is_cancelled());
  }

  #[tokio::test]
  async fn cancel_wakes_every_waiter() {
    let token = CancellationToken::new();
    let mut waiters = Vec::new();

    for _ in 0..3 {
      let token = token.clone();
      waiters.push(tokio::spawn(async move { token.cancelled().await }));
    }

    tokio::time::sleep(Duration::from_millis(10)).await;
    token.cancel();

    for waiter in waiters {
      timeout(Duration::from_secs(1), waiter)
        .await
        .expect("waiter should be woken")
        .expect("waiter task should not panic");
    }
  }

  #[tokio::test]
  async fn parent_cancel_propagates_to_descendants() {
    let parent = CancellationToken::new();
    let child = parent.child_token();
    let grandchild = child.child_token();
    let child_waiter = child.clone();
    let grandchild_waiter = grandchild.clone();

    let child_task =
      tokio::spawn(async move { child_waiter.cancelled().await });
    let grandchild_task =
      tokio::spawn(async move { grandchild_waiter.cancelled().await });

    tokio::time::sleep(Duration::from_millis(10)).await;
    parent.cancel();

    timeout(Duration::from_secs(1), child_task)
      .await
      .expect("child waiter should be woken")
      .expect("child task should not panic");
    timeout(Duration::from_secs(1), grandchild_task)
      .await
      .expect("grandchild waiter should be woken")
      .expect("grandchild task should not panic");
    assert!(child.is_cancelled());
    assert!(grandchild.is_cancelled());
  }

  #[tokio::test]
  async fn dropping_waiter_removes_registration() {
    let token = CancellationToken::new();
    {
      let wait = token.cancelled();
      tokio::pin!(wait);
      let waker = Waker::noop();
      let mut context = Context::from_waker(waker);
      assert!(wait.as_mut().poll(&mut context).is_pending());
    }

    let state = token.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    assert!(state.waiters.is_empty());
  }
}
