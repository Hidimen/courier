use std::io;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum LoadError {
  #[error("Unable to load library and error is unknown: {0}")]
  UnknownError(#[from] libloading::Error),
  #[error("Plugin seems to have been damaged, for no entry function found")]
  NoEntry,
  #[error("Plugin seems to have been damaged, for no init function found")]
  NoInit,
  #[error("Plugin does not expose an API version")]
  NoVersion,
  #[error(
    "Plugin API version mismatch: host expects {expected}, plugin reports {found}"
  )]
  VersionMismatch { expected: u32, found: u32 },
  #[error("Plugin returned an invalid vtable")]
  InvalidVtable,
}

#[derive(Debug, Error)]
pub enum ManagerError {
  #[error("Failed to load plugin module: {0}")]
  FailToLoad(
    #[from]
    #[source]
    LoadError,
  ),
  #[error("Path is not a directory")]
  NotDirectory,
  #[error("IO error: {0}")]
  IO(
    #[from]
    #[source]
    io::Error,
  ),
}
