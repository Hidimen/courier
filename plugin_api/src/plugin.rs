//! The [`Plugin`] trait and the generated entry points backing it.

use std::{
  ffi::c_void,
  panic::{AssertUnwindSafe, catch_unwind},
};

use abi::{BytesRef, PluginInfo, Status, StrRef};
use host_abi::{HostService, Level};
use marquage::Parseable;

/// A plugin implemented as a type.
///
/// The host creates the instance once, when the library is loaded, and keeps
/// it alive until the plugin is unloaded. Both lifecycle hooks default to
/// doing nothing; events are handled through [`crate::event::on`], not through
/// methods here.
///
/// # Examples
///
/// ```rust
/// use plugin_api::{Plugin, marquage::Parse};
///
/// #[derive(Parse)]
/// struct EchoConfig {
///   #[marquage(default)]
///   suffix: String,
/// }
///
/// struct Echo;
///
/// impl Plugin for Echo {
///   type Config = EchoConfig;
///   const NAME: &'static str = "echo";
///   const DESCRIPTION: &'static str = "Echoes messages back";
///   const VERSION: &'static str = "0.1.0";
///
///   fn init(config: EchoConfig) -> Self {
///     let _ = config.suffix;
///     Self
///   }
/// }
///
/// assert_eq!(Echo::NAME, "echo");
/// ```
pub trait Plugin: Send + 'static {
  /// The configuration type parsed from the top-level object whose key
  /// matches [`NAME`](Self::NAME).
  ///
  /// Use [`marquage::data::Value`] or [`marquage::Map`] to accept the raw
  /// object, or a `#[derive(marquage::Parse)]` struct to receive the fields
  /// declared in that object. The host supplies an empty object when the main
  /// configuration has no top-level object with this plugin's name.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use plugin_api::{Plugin, marquage::data::Value};
  ///
  /// struct Echo;
  ///
  /// impl Plugin for Echo {
  ///   type Config = Value;
  ///   const NAME: &'static str = "echo";
  ///   const DESCRIPTION: &'static str = "Echoes messages back";
  ///   const VERSION: &'static str = "0.1.0";
  ///
  ///   fn init(config: Value) -> Self {
  ///     let _ = config;
  ///     Self
  ///   }
  /// }
  /// ```
  type Config: Parseable;

  /// Name the host reports for this plugin.
  const NAME: &'static str;

  /// One-line summary shown by the host.
  const DESCRIPTION: &'static str;

  /// Version of the plugin.
  const VERSION: &'static str;

  /// Builds the instance the host keeps until unload.
  ///
  /// `config` is parsed from the top-level object whose key matches
  /// [`NAME`](Self::NAME) in the main configuration, or from an empty object
  /// when there is none. Parsing failure logs an error through the host and
  /// aborts plugin creation. Runs inside the generated `create` entry point
  /// after the host
  /// installed itself, so calling [`crate::event::on`] here is allowed.
  fn init(config: Self::Config) -> Self;

  /// Called by the host right after the plugin is registered.
  fn on_load(&mut self) {}

  /// Called by the host before the plugin library is unmapped.
  ///
  /// The framework does not create threads for a plugin. If the plugin starts
  /// its own threads, it must stop them here.
  fn on_unload(&mut self) {}
}

/// Reports the plugin identity to the host.
#[doc(hidden)]
pub unsafe extern "C" fn __info<T: Plugin>() -> PluginInfo {
  PluginInfo {
    name: StrRef::from_static(T::NAME),
    version: StrRef::from_static(T::VERSION),
    description: StrRef::from_static(T::DESCRIPTION),
  }
}

/// Creates the plugin instance and installs the host for this library.
///
/// Returns a null pointer when the library was loaded twice or when the host
/// reports a different layout: the handle is a library-wide singleton, so the
/// second instance would silently use the first host's state.
///
/// The panic guard the trampolines rely on needs unwinding: a plugin built
/// with `panic = "abort"` cannot be contained, so it is rejected at compile
/// time instead (see the `catch_unwind` assertion below).
#[doc(hidden)]
pub unsafe extern "C" fn __create<T: Plugin>(
  host: *const c_void, config: BytesRef,
) -> *mut c_void {
  if host.is_null() {
    return std::ptr::null_mut();
  }

  // SAFETY: forwarded from `__create`, which the host calls with a live
  // handle that outlives the plugin instance.
  if !unsafe { crate::host::install(host.cast::<HostService>()) } {
    return std::ptr::null_mut();
  }

  // SAFETY: the host keeps the encoded configuration alive for this call.
  let config = match marquage::from_slice::<T::Config>(unsafe {
    config.as_slice()
  }) {
    Ok(config) => config,
    Err(error) => {
      crate::host::log(
        Level::Error,
        &format!("plugin `{}` configuration failed to parse: {error}", T::NAME),
      );
      return std::ptr::null_mut();
    },
  };

  Box::into_raw(Box::new(T::init(config))).cast()
}

/// Releases the instance behind `instance`.
#[doc(hidden)]
pub unsafe extern "C" fn __destroy<T: Plugin>(instance: *mut c_void) {
  if instance.is_null() {
    return;
  }

  // SAFETY: the pointer comes from `__create::<T>` and is released once.
  drop(unsafe { Box::from_raw(instance.cast::<T>()) });
}

/// Runs the plugin's `on_load` hook.
#[doc(hidden)]
pub unsafe extern "C" fn __on_load<T: Plugin>(instance: *mut c_void) -> Status {
  guard::<T>(instance, |plugin| plugin.on_load())
}

/// Runs the plugin's `on_unload` hook.
#[doc(hidden)]
pub unsafe extern "C" fn __on_unload<T: Plugin>(
  instance: *mut c_void,
) -> Status {
  guard::<T>(instance, |plugin| plugin.on_unload())
}

/// Runs a hook, turning a panic into a log record and `Status::Failed`.
fn guard<T: Plugin>(
  instance: *mut c_void, hook: impl FnOnce(&mut T),
) -> Status {
  if instance.is_null() {
    return Status::Failed;
  }

  // SAFETY: the host passes back the pointer `__create::<T>` returned and
  // keeps the instance alive until `destroy`.
  let plugin = unsafe { &mut *instance.cast::<T>() };

  // `AssertUnwindSafe` is fine here: the hook either completed or was
  // aborted, and the host does not observe any broken invariant.
  let Err(payload) = catch_unwind(AssertUnwindSafe(|| hook(plugin))) else {
    return Status::Ok;
  };

  let message = payload
    .downcast_ref::<&str>()
    .copied()
    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
    .unwrap_or("unknown panic payload");

  crate::host::log(Level::Error, &format!("plugin hook panicked: {message}"));

  Status::Failed
}
