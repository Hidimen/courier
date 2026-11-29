//! Logging macros.
//!
//! Every logging macro forwards to [`log`](crate::log), which is a no-op until
//! the host has been installed, so a plugin may log at any time.

#[macro_export]
#[doc(hidden)]
macro_rules! __log {
  ($level:expr; $msg:literal) => {
    $crate::log($level, $msg)
  };

  ($level:expr; $($fmt:tt)+) => {
    $crate::log($level, &::std::format!($($fmt)+))
  };
}

/// Logs a message at [`Level::Trace`](crate::Level::Trace).
///
/// # Examples
///
/// ```rust
/// plugin_api::trace!("entering the poll loop");
/// plugin_api::trace!("value = {}", 42);
/// ```
#[macro_export]
macro_rules! trace {
  ($($arg:tt)*) => {
    $crate::__log!($crate::Level::Trace; $($arg)*)
  };
}

/// Logs a message at [`Level::Debug`](crate::Level::Debug).
///
/// # Examples
///
/// ```rust
/// plugin_api::debug!("state = {}", "ready");
/// ```
#[macro_export]
macro_rules! debug {
  ($($arg:tt)*) => {
    $crate::__log!($crate::Level::Debug; $($arg)*)
  };
}

/// Logs a message at [`Level::Info`](crate::Level::Info).
///
/// # Examples
///
/// ```rust
/// plugin_api::info!("plugin loaded");
/// plugin_api::info!("handled {} messages", 3);
/// ```
#[macro_export]
macro_rules! info {
  ($($arg:tt)*) => {
    $crate::__log!($crate::Level::Info; $($arg)*)
  };
}

/// Logs a message at [`Level::Warn`](crate::Level::Warn).
///
/// # Examples
///
/// ```rust
/// plugin_api::warn!("retry {attempt}/{max}", attempt = 1, max = 3);
/// ```
#[macro_export]
macro_rules! warn {
  ($($arg:tt)*) => {
    $crate::__log!($crate::Level::Warn; $($arg)*)
  };
}

/// Logs a message at [`Level::Error`](crate::Level::Error).
///
/// # Examples
///
/// ```rust
/// plugin_api::error!("unable to decode the frame");
/// ```
#[macro_export]
macro_rules! error {
  ($($arg:tt)*) => {
    $crate::__log!($crate::Level::Error; $($arg)*)
  };
}

/// Logs a message at [`Level::Fatal`](crate::Level::Fatal).
///
/// # Examples
///
/// ```rust
/// plugin_api::fatal!("cannot continue: {}", "out of memory");
/// ```
#[macro_export]
macro_rules! fatal {
  ($($arg:tt)*) => {
    $crate::__log!($crate::Level::Fatal; $($arg)*)
  };
}
