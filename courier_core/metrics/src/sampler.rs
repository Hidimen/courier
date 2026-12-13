use std::{process, time::Duration};

use sysinfo::{Pid, ProcessesToUpdate, System};

use crate::{BuildError, ProcessMetrics, Snapshot, SystemMetrics};

/// Samples system and process values from [`sysinfo::System`].
///
/// It refreshes memory, global CPU usage and the counters of the current
/// process on every sample. CPU usage is accurate only when two samples are
/// at least [`MINIMUM_CPU_UPDATE_INTERVAL`](sysinfo::MINIMUM_CPU_UPDATE_INTERVAL)
/// apart, which the monitor enforces on its interval.
///
/// # Examples
///
/// ```no_run
/// use metrics::Sampler;
///
/// let sampler = Sampler::new().expect("system information");
/// drop(sampler);
/// ```
pub struct Sampler {
  system: System,
  pid: Pid,
}

impl Sampler {
  /// Creates a sampler for the current process.
  ///
  /// # Errors
  ///
  /// Returns [`BuildError::System`] when the OS information cannot be
  /// initialized.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::Sampler;
  ///
  /// let sampler = Sampler::new().expect("system information");
  /// drop(sampler);
  /// ```
  pub fn new() -> Result<Self, BuildError> {
    Ok(Self { system: System::new()?, pid: Pid::from_u32(process::id()) })
  }
}

impl Sampler {
  pub(crate) fn sample(&mut self, interval: Duration) -> Snapshot {
    self.system.refresh_memory();
    self.system.refresh_cpu_usage();
    self.system.refresh_processes(ProcessesToUpdate::Some(&[self.pid]), true);

    Snapshot::new(
      interval,
      SystemMetrics::new(&self.system),
      ProcessMetrics::new(&self.system),
    )
  }
}
