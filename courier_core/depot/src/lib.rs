//! Server instance.
//!
//! [`Depot`] means a server instance, which combines a custom transport, a custom protocol
//! and an event bus.
//!
//! # Structure
//! ```text
//! transport   protocol   event
//!     \          \         /
//!      \          \       /
//!       \          \     /
//!        \          \   /
//! ---------------------------------------
//! |                                     |
//! |              Depot                  |
//! |                                     |
//! ---------------------------------------
//!              /          \
//!             /            \
//!            /              \
//!           /                \
//!       run_stream          run_datagram
//! ```
//!
//! The instance supports termination signals from the keyboard or OS, which means graceful shutdown is supported.
//! When launching a depot instance, a provider is a necessary part, for it defines
//! the transport (stream or datagram) and the protocol (core parts don't provide).
//! Besides that, [`config`] should always exist.
//!
//! # Build
//! Depot is created via [`Depot::new`]. [`StreamProvider`] and [`DatagramProvider`] should
//! always be implemented by builtin modules.
//!
//! # Running
//! When a new connection comes, depot will accept it, getting raw frame data.
//! Then depot starts an async task, where frame data is decoded into specific
//! data structure defined by protocol provider and passed to the protocol as
//! input. Finally, data is encoded into frame, sent to peer.
//!
//! # Shutdown
//! When a termination signal is received, depot accepts no new data. Connections with no request
//! in flight are closed at once, while the in-flight ones are given `server.shutdown_timeout`
//! (10 seconds by default) to write their response; tasks that are still running when that grace
//! period elapses are aborted. Signals received while the shutdown is in progress are ignored, so
//! the grace period is what bounds it — no signal can turn a graceful shutdown into an abrupt one.
//! Once every connection task has finished, the host flushes the event bus and the logger before
//! the process exits.

mod build_info;
pub mod config;
pub mod depot;
pub(crate) mod driver;
pub(crate) mod metrics_service;
pub mod provider;
mod signal;
#[doc(hidden)]
pub mod timer;

pub use build_info::BuildInfo;
pub use config::Config;
pub use depot::Depot;
pub use provider::{DatagramProvider, StreamProvider};
pub use signal::wait_for_termination;
