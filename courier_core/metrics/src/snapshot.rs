use std::time::{Duration, SystemTime};

use sysinfo::{Pid, System};

/// Disk I/O counters of the current process.
///
/// The `total_*` values accumulate since the process started, while the
/// remaining values cover the last refresh only.
///
/// # Examples
///
/// ```
/// use metrics::DiskUsage;
///
/// let usage = DiskUsage {
///   total_written_bytes: 1024,
///   written_bytes: 512,
///   total_read_bytes: 2048,
///   read_bytes: 256,
/// };
///
/// assert_eq!(usage.total_read_bytes, 2048);
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiskUsage {
  /// Total number of bytes written since the process started.
  pub total_written_bytes: u64,
  /// Number of bytes written since the last refresh.
  pub written_bytes: u64,
  /// Total number of bytes read since the process started.
  pub total_read_bytes: u64,
  /// Number of bytes read since the last refresh.
  pub read_bytes: u64,
}

impl From<sysinfo::DiskUsage> for DiskUsage {
  fn from(value: sysinfo::DiskUsage) -> Self {
    Self {
      total_read_bytes: value.total_read_bytes,
      total_written_bytes: value.total_written_bytes,
      written_bytes: value.written_bytes,
      read_bytes: value.read_bytes,
    }
  }
}

/// System-wide memory, swap and CPU values.
///
/// # Examples
///
/// ```
/// use metrics::SystemMetrics;
/// use sysinfo::System;
///
/// let mut system = System::new().expect("system information");
/// system.refresh_memory();
///
/// let metrics = SystemMetrics::new(&system);
/// assert_eq!(metrics.total_memory, system.total_memory());
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemMetrics {
  /// Total amount of physical memory, in bytes.
  pub total_memory: u64,
  /// Amount of used physical memory, in bytes.
  pub used_memory: u64,
  /// Amount of free physical memory, in bytes.
  pub free_memory: u64,
  /// Total amount of swap memory, in bytes.
  pub total_swap: u64,
  /// Amount of used swap memory, in bytes.
  pub used_swap: u64,
  /// Amount of free swap memory, in bytes.
  pub free_swap: u64,
  /// Global CPU usage, in percent.
  pub cpu_usage: f32,
}

impl SystemMetrics {
  /// Copies the values currently held by `system`.
  ///
  /// The caller owns the refresh policy: this function only reads the values
  /// that `system` already contains.
  ///
  /// # Examples
  ///
  /// ```
  /// use metrics::SystemMetrics;
  /// use sysinfo::System;
  ///
  /// let mut system = System::new().expect("system information");
  /// system.refresh_memory();
  ///
  /// let metrics = SystemMetrics::new(&system);
  /// assert_eq!(metrics.total_memory, system.total_memory());
  /// ```
  pub fn new(system: &System) -> Self {
    Self {
      total_memory: system.total_memory(),
      used_memory: system.used_memory(),
      free_memory: system.free_memory(),
      total_swap: system.total_swap(),
      used_swap: system.used_swap(),
      free_swap: system.free_swap(),
      cpu_usage: system.global_cpu_usage(),
    }
  }
}

/// Values describing the current process.
///
/// The process is identified by the OS id of the running program, so a
/// `ProcessMetrics` always describes the process that created the monitor.
///
/// # Examples
///
/// ```
/// use metrics::ProcessMetrics;
/// use sysinfo::System;
///
/// let system = System::new().expect("system information");
/// let metrics = ProcessMetrics::new(&system);
///
/// // The process exists, but its counters are zero until they are refreshed.
/// assert_eq!(metrics.memory_used, 0);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProcessMetrics {
  /// CPU usage of the process, in percent.
  pub cpu_usage: f32,
  /// Resident memory used by the process, in bytes.
  pub memory_used: u64,
  /// Time the process has been running, in seconds.
  pub running_time: u64,
  /// Disk I/O performed by the process.
  pub disk: DiskUsage,
}

impl ProcessMetrics {
  /// Copies the values currently held by `system` for the current process.
  ///
  /// Returns an all-zero value when `system` has no information about the
  /// current process, which happens when it has never been refreshed.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use metrics::ProcessMetrics;
  /// use sysinfo::System;
  ///
  /// let mut system = System::new().expect("system information");
  /// system.refresh_all();
  ///
  /// let metrics = ProcessMetrics::new(&system);
  /// assert!(metrics.memory_used > 0);
  /// ```
  pub fn new(system: &System) -> Self {
    let Some(process) = system.process(Pid::from_u32(std::process::id()))
    else {
      return Self::default();
    };

    Self {
      cpu_usage: process.cpu_usage(),
      memory_used: process.memory(),
      running_time: process.run_time(),
      disk: process.disk_usage().into(),
    }
  }
}

/// One immutable point-in-time sample of every monitored value.
///
/// A snapshot is shared between consumers through an [`Arc`], so reading one
/// never copies the underlying values.
///
/// [`Arc`]: std::sync::Arc
///
/// # Examples
///
/// ```
/// use metrics::{ProcessMetrics, Snapshot, SystemMetrics};
/// use std::time::Duration;
///
/// let snapshot = Snapshot::new(
///   Duration::from_secs(1),
///   SystemMetrics { total_memory: 1024, ..SystemMetrics::default() },
///   ProcessMetrics::default(),
/// );
///
/// assert_eq!(snapshot.interval, Duration::from_secs(1));
/// assert_eq!(snapshot.system.total_memory, 1024);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
  /// Wall-clock time at which the sampler read the values.
  pub sampled_at: SystemTime,
  /// Interval the sample covers.
  ///
  /// CPU usage is computed over the time since the previous refresh, so this
  /// value is what makes the percentage comparable between snapshots.
  pub interval: Duration,
  /// System-wide values.
  pub system: SystemMetrics,
  /// Values of the current process.
  pub process: ProcessMetrics,
}

impl Default for Snapshot {
  fn default() -> Self {
    Self {
      sampled_at: SystemTime::now(),
      interval: Duration::from_millis(0),
      system: SystemMetrics::default(),
      process: ProcessMetrics::default(),
    }
  }
}

impl Snapshot {
  /// Creates a snapshot from values that were already collected.
  ///
  /// `sampled_at` is set to the current wall clock; `interval` is the period
  /// the sample covers.
  ///
  /// # Examples
  ///
  /// ```
  /// use metrics::{ProcessMetrics, Snapshot, SystemMetrics};
  /// use std::time::Duration;
  ///
  /// let snapshot = Snapshot::new(
  ///   Duration::from_millis(200),
  ///   SystemMetrics::default(),
  ///   ProcessMetrics::default(),
  /// );
  ///
  /// assert_eq!(snapshot.interval, Duration::from_millis(200));
  /// assert_eq!(snapshot.system.used_memory, 0);
  /// ```
  pub fn new(
    interval: Duration, system: SystemMetrics, process: ProcessMetrics,
  ) -> Self {
    Self { sampled_at: SystemTime::now(), interval, system, process }
  }
}
