use std::{
  sync::{Arc, Mutex},
  task::Waker,
};

/// A single waker slot shared between a future and the primitive it waits on.
pub(crate) struct Waiter {
  waker: Mutex<Option<Waker>>,
}

impl Waiter {
  pub(crate) fn new() -> Arc<Self> {
    Arc::new(Self { waker: Mutex::new(None) })
  }

  pub(crate) fn set_waker(&self, waker: &Waker) {
    let mut slot = self.waker.lock().unwrap_or_else(|e| e.into_inner());

    if !slot.as_ref().is_some_and(|stored| stored.will_wake(waker)) {
      *slot = Some(waker.clone());
    }
  }

  pub(crate) fn wake(&self) {
    let waker = {
      let mut slot = self.waker.lock().unwrap_or_else(|e| e.into_inner());
      slot.take()
    };

    if let Some(waker) = waker {
      waker.wake();
    }
  }
}
