use std::io;

use abi::Status;
use thiserror::Error;

/// Reports why a plugin library could not be loaded.
#[derive(Debug, Error)]
pub enum LoadError {
  #[error("unable to open the plugin library: {0}")]
  Library(#[from] libloading::Error),
  #[error("plugin does not export `courier_plugin_entry`")]
  NoEntry,
  #[error("plugin returned an invalid vtable")]
  InvalidVtable,
  #[error(
    "plugin ABI mismatch: host expects {expected}, plugin reports {found}"
  )]
  VersionMismatch { expected: u32, found: u32 },
  #[error(
    "plugin was built from a different declaration: host expects signature \
     {expected:#018x}, plugin reports {found:#018x}"
  )]
  SignatureMismatch { expected: u64, found: u64 },
  #[error("configuration for plugin `{name}` must be an object")]
  InvalidConfiguration { name: String },
  #[error("plugin failed to create an instance")]
  CreateFailed,
  #[error("plugin hook failed: {0}")]
  HookFailed(Status),
}

/// Reports why a plugin directory could not be scanned.
#[derive(Debug, Error)]
pub enum ManagerError {
  #[error("failed to load plugin module: {0}")]
  FailToLoad(
    #[from]
    #[source]
    LoadError,
  ),
  #[error("path is not a directory")]
  NotDirectory,
  #[error("io error: {0}")]
  Io(
    #[from]
    #[source]
    io::Error,
  ),
}
