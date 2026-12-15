use std::sync::Arc;

use host_abi::{Metrics, MetricsSnapshot};
use metrics::Monitor;

pub(crate) struct MetricsService {
  monitor: Option<Arc<Monitor>>,
}

impl MetricsService {
  pub(crate) fn new(monitor: Option<Arc<Monitor>>) -> Self {
    Self { monitor }
  }
}

impl Metrics for MetricsService {
  fn snapshot(&self) -> Option<MetricsSnapshot> {
    let monitor = self.monitor.as_ref()?;

    Some(convert(&monitor.latest()))
  }
}

fn convert(snapshot: &metrics::Snapshot) -> MetricsSnapshot {
  let sampled_at_ms = snapshot
    .sampled_at
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |elapsed| elapsed.as_millis() as u64);

  MetricsSnapshot {
    sampled_at_ms,
    interval_ms: snapshot.interval.as_millis() as u64,
    total_memory: snapshot.system.total_memory,
    used_memory: snapshot.system.used_memory,
    free_memory: snapshot.system.free_memory,
    total_swap: snapshot.system.total_swap,
    used_swap: snapshot.system.used_swap,
    system_cpu_usage: snapshot.system.cpu_usage,
    process_cpu_usage: snapshot.process.cpu_usage,
    process_memory_used: snapshot.process.memory_used,
    process_running_time: snapshot.process.running_time,
    disk_total_written_bytes: snapshot.process.disk.total_written_bytes,
    disk_total_read_bytes: snapshot.process.disk.total_read_bytes,
    disk_written_bytes: snapshot.process.disk.written_bytes,
    disk_read_bytes: snapshot.process.disk.read_bytes,
  }
}
