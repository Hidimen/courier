//! An asynchronous filesystem API whose signatures contain no runtime types.
//!
//! The operations in this crate mirror the commonly used functions of
//! [`std::fs`], but are `async` and must be awaited inside an async runtime.
//! The runtime that executes the underlying blocking filesystem calls is
//! chosen at compile time through Cargo features, and exactly one backend
//! feature must be enabled.
//!
//! # Features
//!
//! - `tokio` (enabled by default): executes operations on the current Tokio
//!   runtime's blocking thread pool.
//! - `smol`: reserved for a future smol backend.
//!
//! # Examples
//!
//! ```no_run
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> std::io::Result<()> {
//! fs::write("hello.txt", b"hello").await?;
//! let contents = fs::read_to_string("hello.txt").await?;
//! assert_eq!(contents, "hello");
//! # Ok(())
//! # }
//! ```
//!
//! **Note**: The operations delegate to the blocking thread pool of the
//! selected runtime. Dropping a returned future does not cancel an operation
//! that has already been submitted to the pool.

#[cfg(all(feature = "tokio", feature = "smol"))]
compile_error!("enable exactly one fs backend runtime");

mod backend;

#[cfg(feature = "tokio")]
pub use backend::tokio::*;
