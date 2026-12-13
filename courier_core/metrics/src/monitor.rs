use std::{
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  thread::{self, JoinHandle, park, park_timeout},
  time::Duration,
};

use arc_swap::ArcSwap;
use sysinfo::MINIMUM_CPU_UPDATE_INTERVAL;
use tokio::sync::watch;

use crate::{Config, Sampler, Snapshot, error::BuildError};

/// A background sampler keeping the latest [`Snapshot`] available.
///
/// The monitor owns one thread named `courier:metrics`. While it is not
/// paused, the thread samples on every [`interval`](Monitor::interval) and
/// publishes the result to [`latest`](Monitor::latest) and to every receiver
/// handed out by [`watch`](Monitor::watch).
///
/// # Examples
///
/// ```no_run
/// use metrics::Monitor;
/// use std::time::Duration;
///
/// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
///
/// assert_eq!(monitor.interval(), Duration::from_secs(1));
/// ```
pub struct Monitor {
  handle: Mutex<Option<JoinHandle<()>>>,
  snapshot: Arc<ArcSwap<Snapshot>>,
  is_paused: Arc<AtomicBool>,
  is_stopped: Arc<AtomicBool>,
  sender: watch::Sender<Option<Arc<Snapshot>>>,
  interval: Duration,
}

impl Monitor {
  /// Creates a monitor and starts its sampling thread.
  ///
  /// `interval` is raised to [`sysinfo::MINIMUM_CPU_UPDATE_INTERVAL`] when it
  /// is smaller, because a CPU percentage needs two refreshes at least that
  /// far apart to be meaningful.
  ///
  /// # Errors
  ///
  /// Returns [`BuildError`] when the OS information cannot be initialized or
  /// when the sampling thread cannot be started.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_millis(500)).expect("monitor");
  /// drop(monitor);
  /// ```
  pub fn new(interval: Duration) -> Result<Self, BuildError> {
    let interval = interval.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    let mut sampler = Sampler::new()?;
    let snapshot = Arc::new(ArcSwap::from_pointee(Snapshot::default()));
    let (sender, _) = watch::channel(None);
    let is_paused = Arc::new(AtomicBool::new(false));
    let is_stopped = Arc::new(AtomicBool::new(false));

    let thread_snapshot = snapshot.clone();
    let thread_sender = sender.clone();
    let thread_paused = is_paused.clone();
    let thread_stopped = is_stopped.clone();

    let handle = thread::Builder::new().name("courier:metrics".into()).spawn(
      move || {
        loop {
          if thread_stopped.load(Ordering::Acquire) {
            break;
          }

          if thread_paused.load(Ordering::Acquire) {
            park();
            continue;
          }

          let sample = Arc::new(sampler.sample(interval));

          thread_snapshot.store(sample.clone());
          thread_sender.send_replace(Some(sample));
          park_timeout(interval);
        }
      },
    )?;

    Ok(Self {
      handle: Mutex::new(Some(handle)),
      snapshot,
      is_paused,
      is_stopped,
      sender,
      interval,
    })
  }

  /// Creates a monitor from `config`.
  ///
  /// Returns `None` when the configuration disables the monitor.
  ///
  /// # Errors
  ///
  /// The inner [`Result`] is a [`BuildError`] when the monitor is enabled but
  /// cannot be started.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::{Config, Monitor};
  ///
  /// let monitor = Monitor::from_config(&Config::default())
  ///   .expect("enabled")
  ///   .expect("monitor");
  /// drop(monitor);
  ///
  /// let disabled = Config { enabled: false, ..Config::default() };
  /// assert!(Monitor::from_config(&disabled).is_none());
  /// ```
  pub fn from_config(config: &Config) -> Option<Result<Self, BuildError>> {
    if !config.enabled {
      return None;
    }

    Some(Self::new(
      Duration::from_millis(config.interval).max(MINIMUM_CPU_UPDATE_INTERVAL),
    ))
  }

  /// Returns the sampling interval of this monitor.
  ///
  /// This is the interval that was requested, raised to the platform
  /// minimum when it was too small.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(2)).expect("monitor");
  /// assert_eq!(monitor.interval(), Duration::from_secs(2));
  /// ```
  pub fn interval(&self) -> Duration {
    self.interval
  }

  /// Returns the most recent sample.
  ///
  /// Before the first sample is taken, the returned snapshot is the all-zero
  /// [`Snapshot::default`].
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
  /// let snapshot = monitor.latest();
  ///
  /// println!("cpu: {}%", snapshot.system.cpu_usage);
  /// ```
  pub fn latest(&self) -> Arc<Snapshot> {
    self.snapshot.load_full()
  }

  /// Subscribes to new samples.
  ///
  /// The receiver starts empty; every sample taken after it was created is
  /// sent as `Some`. A receiver that is slower than the monitor is collapsed
  /// onto the newest sample instead of accumulating a backlog.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
  /// let receiver = monitor.watch();
  ///
  /// drop(receiver);
  /// ```
  pub fn watch(&self) -> watch::Receiver<Option<Arc<Snapshot>>> {
    self.sender.subscribe()
  }

  /// Pauses sampling.
  ///
  /// The sampling thread parks until [`resume`](Monitor::resume) is called,
  /// so no sample is taken while the monitor is paused.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
  /// monitor.pause();
  ///
  /// assert!(monitor.is_paused());
  /// ```
  pub fn pause(&self) {
    self.is_paused.store(true, Ordering::Release);
    self.wake();
  }

  /// Resumes a paused monitor.
  ///
  /// The sampling thread takes a sample immediately and then keeps the
  /// configured interval.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
  /// monitor.pause();
  /// monitor.resume();
  ///
  /// assert!(!monitor.is_paused());
  /// ```
  pub fn resume(&self) {
    self.is_paused.store(false, Ordering::Release);
    self.wake();
  }

  /// Returns whether sampling is currently paused.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
  /// assert!(!monitor.is_paused());
  /// ```
  pub fn is_paused(&self) -> bool {
    self.is_paused.load(Ordering::Acquire)
  }

  /// Stops the sampling thread and waits until it has exited.
  ///
  /// Calling this function more than once is a no-op.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Monitor;
  /// use std::time::Duration;
  ///
  /// let monitor = Monitor::new(Duration::from_secs(1)).expect("monitor");
  /// monitor.shutdown();
  /// ```
  pub fn shutdown(&self) {
    if self.is_stopped.swap(true, Ordering::AcqRel) {
      return;
    }

    self.wake();

    let handle = match self.handle.lock() {
      Ok(mut handle) => handle.take(),
      Err(poisoned) => poisoned.into_inner().take(),
    };

    if let Some(handle) = handle {
      let _ = handle.join();
    }
  }

  /// Wakes the sampling thread out of its current park.
  fn wake(&self) {
    let handle = match self.handle.lock() {
      Ok(handle) => handle,
      Err(poisoned) => poisoned.into_inner(),
    };

    if let Some(handle) = handle.as_ref() {
      handle.thread().unpark();
    }
  }
}

impl Drop for Monitor {
  fn drop(&mut self) {
    self.shutdown();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_interval_is_clamped_to_the_platform_minimum() {
    let monitor = Monitor::new(Duration::from_millis(1)).expect("monitor");

    assert_eq!(monitor.interval(), sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
  }

  #[test]
  fn pause_and_resume_flip_the_paused_flag() {
    let monitor = Monitor::new(Duration::from_millis(200)).expect("monitor");

    monitor.pause();
    assert!(monitor.is_paused());

    monitor.resume();
    assert!(!monitor.is_paused());
  }

  #[test]
  fn shutdown_can_be_called_more_than_once() {
    let monitor = Monitor::new(Duration::from_millis(200)).expect("monitor");

    monitor.shutdown();
    monitor.shutdown();
  }
}
