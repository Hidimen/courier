use std::ffi::c_void;

/// A plugin implemented as a type.
///
/// The host creates the plugin once, when its library is loaded, and keeps the
/// instance alive until the plugin is unloaded. Because the lifecycle hooks
/// take `&mut self`, the host builds the instance through [`init`](Plugin::init)
/// before running them.
///
/// Both hooks default to doing nothing.
///
/// # Examples
///
/// ```rust
/// use plugin_api::Plugin;
///
/// struct Echo;
///
/// impl Plugin for Echo {
///   const NAME: &'static str = "echo";
///   const DESCRIPTION: &'static str = "Echoes messages back";
///   const VERSION: &'static str = "0.1.0";
///
///   fn init() -> Self {
///     Self
///   }
/// }
///
/// assert_eq!(Echo::NAME, "echo");
/// ```
pub trait Plugin {
  /// Name the host reports for this plugin.
  const NAME: &'static str;

  /// One-line summary shown by the host.
  const DESCRIPTION: &'static str;

  /// Version of the plugin.
  const VERSION: &'static str;

  /// Builds the plugin instance the host keeps until unload.
  ///
  /// Runs inside the C-ABI entry point, so a panic aborts the process.
  fn init() -> Self;

  /// Called by the host right after the plugin is registered.
  fn on_load(&mut self) {}

  /// Called by the host before the plugin library is unmapped.
  ///
  /// The plugin must stop every thread it started here: the library is
  /// unmapped once the hook returns.
  fn on_unload(&mut self) {}
}

/// The plugin instance handed to the host at load time.
///
/// It carries the metadata, owns the plugin value and exposes the lifecycle
/// hooks through C-ABI trampolines, so the host never sees the concrete type.
/// The host owns the leaked instance and releases it through [`destroy`](Self::destroy)
/// once the plugin is unloaded.
///
/// # Examples
///
/// ```rust
/// use plugin_api::{Plugin, PluginInner};
///
/// struct Demo;
///
/// impl Plugin for Demo {
///   const NAME: &'static str = "demo";
///   const DESCRIPTION: &'static str = "A demo plugin";
///   const VERSION: &'static str = "0.1.0";
///
///   fn init() -> Self {
///     Self
///   }
/// }
///
/// let inner = PluginInner::from_plugin::<Demo>();
/// assert_eq!(inner.name(), "demo");
/// assert_eq!(inner.version(), "0.1.0");
/// assert_eq!(inner.description(), "A demo plugin");
/// ```
pub struct PluginInner {
  name: &'static str,
  version: &'static str,
  description: &'static str,
  /// The plugin value, type-erased so the host never has to name it.
  state: *mut c_void,
  load: unsafe fn(*mut c_void),
  unload: unsafe fn(*mut c_void),
  release: unsafe fn(*mut c_void),
}

impl PluginInner {
  /// Builds the inner instance of `T` through [`Plugin::init`].
  pub fn from_plugin<T: Plugin>() -> Self {
    Self::from_instance(T::init())
  }

  /// Returns the plugin name.
  pub const fn name(&self) -> &'static str {
    self.name
  }

  /// Returns the plugin version.
  pub const fn version(&self) -> &'static str {
    self.version
  }

  /// Returns the plugin description.
  pub const fn description(&self) -> &'static str {
    self.description
  }

  /// Runs the plugin's `on_load` hook.
  pub(crate) fn run_on_load(&mut self) {
    // SAFETY: `load` was picked by `from_instance` for the value in `state`.
    unsafe { (self.load)(self.state) };
  }

  /// Runs the plugin's `on_unload` hook.
  pub(crate) fn run_on_unload(&mut self) {
    // SAFETY: `unload` was picked by `from_instance` for the value in `state`.
    unsafe { (self.unload)(self.state) };
  }

  /// Releases an instance leaked for the host.
  ///
  /// # Safety
  ///
  /// `this` must be a live pointer created by [`__to_vtable`](crate::__to_vtable),
  /// and must not be used or destroyed again afterwards.
  pub(crate) unsafe fn destroy(this: *mut Self) {
    if this.is_null() {
      return;
    }

    // SAFETY: the caller guarantees the pointer comes from `Box::leak` and is
    // not released yet; dropping runs `release` on the plugin value.
    unsafe { drop(Box::from_raw(this)) };
  }

  fn from_instance<T: Plugin>(plugin: T) -> Self {
    Self {
      name: T::NAME,
      version: T::VERSION,
      description: T::DESCRIPTION,
      state: Box::into_raw(Box::new(plugin)).cast(),
      load: load::<T>,
      unload: unload::<T>,
      release: release::<T>,
    }
  }
}

impl Drop for PluginInner {
  fn drop(&mut self) {
    // SAFETY: `release` matches the value stored in `state` and runs once, when
    // the instance is destroyed.
    unsafe { (self.release)(self.state) };
  }
}

unsafe fn load<T: Plugin>(state: *mut c_void) {
  // SAFETY: `state` was created by `from_instance::<T>` for this hook.
  unsafe { (*state.cast::<T>()).on_load() };
}

unsafe fn unload<T: Plugin>(state: *mut c_void) {
  // SAFETY: `state` was created by `from_instance::<T>` for this hook.
  unsafe { (*state.cast::<T>()).on_unload() };
}

unsafe fn release<T: Plugin>(state: *mut c_void) {
  if state.is_null() {
    return;
  }

  // SAFETY: `state` was created by `from_instance::<T>` and is released here
  // exactly once.
  unsafe { drop(Box::from_raw(state.cast::<T>())) };
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::{AtomicBool, Ordering};

  use super::*;

  static LOADED: AtomicBool = AtomicBool::new(false);

  struct Demo;

  impl Plugin for Demo {
    const NAME: &'static str = "demo";
    const DESCRIPTION: &'static str = "A demo plugin";
    const VERSION: &'static str = "0.1.0";

    fn init() -> Self {
      Self
    }

    fn on_load(&mut self) {
      LOADED.store(true, Ordering::SeqCst);
    }
  }

  #[test]
  fn converts_a_plugin_type() {
    let mut inner = PluginInner::from_plugin::<Demo>();

    assert_eq!(inner.name(), "demo");
    assert_eq!(inner.version(), "0.1.0");
    assert_eq!(inner.description(), "A demo plugin");

    inner.run_on_load();
    assert!(LOADED.load(Ordering::SeqCst));
  }
}
