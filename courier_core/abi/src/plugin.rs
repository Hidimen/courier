//! The static description a plugin exports.

use std::ffi::c_void;

use crate::{
  abi::Status, bytes::BytesRef, event::PluginEvents, string::StrRef,
};

/// An opaque plugin instance created by the host.
///
/// The host never dereferences it: it only hands it back to the callbacks,
/// which know what it refers to. The plugin releases it through `destroy`.
pub type PluginInstance = *mut c_void;

/// Identity a plugin reports to the host.
///
/// Every string is borrowed from the plugin's static data and stays valid for
/// as long as the library is loaded; the host copies what it keeps.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginInfo {
  pub name: StrRef,
  pub version: StrRef,
  pub description: StrRef,
}

impl PluginInfo {
  /// An identity with no strings.
  ///
  /// The host uses it as the fallback when a plugin's `info` callback panics;
  /// the empty name is then rejected by the loader.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::PluginInfo;
  ///
  /// let empty = PluginInfo::empty();
  ///
  /// // SAFETY: the views point at static, empty literals.
  /// assert!(unsafe { empty.name.as_str() }.is_empty());
  /// ```
  pub const fn empty() -> Self {
    Self {
      name: StrRef::from_static(""),
      version: StrRef::from_static(""),
      description: StrRef::from_static(""),
    }
  }
}

/// Lifecycle callbacks a plugin may implement.
///
/// A missing callback is `None`; the host never calls a null pointer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginHooks {
  pub load: Option<unsafe extern "C" fn(instance: PluginInstance) -> Status>,
  pub unload: Option<unsafe extern "C" fn(instance: PluginInstance) -> Status>,
}

/// Everything the host needs to run a plugin.
///
/// The value is static data owned by the plugin library: the host copies the
/// fields it needs and never frees it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginVTable {
  /// The framework version the plugin was built with.
  pub abi_version: u32,
  /// The hash of the [`Plugin`](crate::plugin) declaration the plugin was
  /// built from.
  ///
  /// [`PluginVTable`] is the one hand-written ABI structure, so its layout is
  /// described here instead of being generated. The hash covers the fields
  /// below and the event slots; see
  /// [`signature_hash`](crate::signature_hash).
  pub signature: u64,
  pub info: Option<unsafe extern "C" fn() -> PluginInfo>,
  /// Creates the plugin instance with the encoded configuration object
  /// matching the plugin's name.
  pub create: Option<
    unsafe extern "C" fn(
      host: *const c_void,
      config: BytesRef,
    ) -> PluginInstance,
  >,
  pub destroy: Option<unsafe extern "C" fn(instance: PluginInstance)>,
  pub hooks: PluginHooks,
  pub events: PluginEvents,
}

impl PluginVTable {
  /// Checks whether a reported version and signature match this host.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use abi::{ABI_VERSION, PluginVTable, plugin_signature};
  ///
  /// assert!(PluginVTable::matches(ABI_VERSION, plugin_signature()));
  /// assert!(!PluginVTable::matches(ABI_VERSION, 0));
  /// assert!(!PluginVTable::matches(0, plugin_signature()));
  /// ```
  pub const fn matches(abi_version: u32, signature: u64) -> bool {
    abi_version == crate::ABI_VERSION && signature == plugin_signature()
  }
}

// The layout the plugin and the host agree on. The offsets are checked
// because `PluginVTable` is hand-written rather than generated.
const _: () = {
  assert!(core::mem::offset_of!(PluginVTable, abi_version) == 0);
  assert!(core::mem::offset_of!(PluginVTable, signature) == 8);
};

/// Signature of the symbol every plugin exports.
pub type PluginEntry = unsafe extern "C" fn() -> *const PluginVTable;

/// The signature of the [`PluginVTable`] layout.
///
/// Both sides of the boundary compute it from this crate, so a host and a
/// plugin built with different layouts report different values.
///
/// # Examples
///
/// ```rust
/// use abi::plugin_signature;
///
/// assert_ne!(plugin_signature(), 0);
/// ```
pub const fn plugin_signature() -> u64 {
  crate::signature_hash(&[
    "PluginVTable",
    "abi_version: u32",
    "signature: u64",
    "info: fn() -> PluginInfo",
    "create: fn(*const c_void, BytesRef) -> PluginInstance",
    "destroy: fn(PluginInstance)",
    "hooks: PluginHooks",
    "events: PluginEvents",
  ])
}
