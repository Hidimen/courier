//! Background sampling of system and process metrics.
//!
//! The crate is built around a [`Monitor`]: it owns one sampling thread, takes
//! a [`Snapshot`] every [`interval`](Monitor::interval) and publishes it as an
//! [`Arc`](std::sync::Arc), so any number of consumers read the same sample
//! without copying its contents.
//!
//! # Architecture
//!
//! ```text
//! Monitor ──spawns──> "courier:metrics" thread
//!                        │  every interval, or on demand
//!                        ▼
//!                  Sampler::sample() ──> Snapshot (immutable)
//!                        │
//!                        ▼
//!            watch::Sender<Option<Arc<Snapshot>>>
//!               │                        │
//!        latest() / watch()       sample_once()
//! ```
//!
//! # Sampling model
//!
//! The thread owns the [`Sampler`] and therefore the OS counters it reads.
//! Callers never trigger a refresh on their own: [`Monitor::latest`] only
//! clones an [`Arc`](std::sync::Arc), and [`Monitor::watch`] hands out a
//! [`watch`](tokio::sync::watch) receiver that always holds the newest sample.
//! A slow consumer is collapsed onto the latest value instead of accumulating
//! a backlog.
//!
//! # Quick start
//!
//! ```no_run
//! use metrics::Monitor;
//! use std::time::Duration;
//!
//! let monitor = Monitor::builder()
//!   .interval(Duration::from_secs(1))
//!   .build()
//!   .expect("monitor");
//!
//! let snapshot = monitor.latest();
//! println!("cpu: {}%", snapshot.system.cpu_usage);
//!
//! drop(monitor);
//! ```

mod config;
mod error;
mod monitor;
mod sampler;
mod snapshot;

pub use config::Config;
pub use error::BuildError;
pub use monitor::Monitor;
pub use sampler::Sampler;
pub use snapshot::{DiskUsage, ProcessMetrics, Snapshot, SystemMetrics};
