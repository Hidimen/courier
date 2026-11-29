use std::{fs::read_dir, mem::take, path::PathBuf};

use logger::error;

use crate::plugin::{Module, error::ManagerError, load_plugin_module};

#[derive(Default)]
pub struct PluginManager {
  target_dir: PathBuf,
  modules: Vec<Module>,
}

impl PluginManager {
  pub fn new(target_dir: PathBuf) -> Self {
    Self { target_dir, modules: Vec::new() }
  }

  pub fn load_all(&mut self) -> Result<(), ManagerError> {
    if !self.target_dir.exists() {
      return Ok(());
    }

    if !self.target_dir.is_dir() {
      return Err(ManagerError::NotDirectory);
    }

    let read_dir = read_dir(&self.target_dir)?;
    for item in read_dir.into_iter() {
      let item = item?;
      let path = item.path();

      if !path.is_file() {
        continue;
      }

      if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case(dylib_extension()))
        .unwrap_or(false)
      {
        match load_plugin_module(&path) {
          Ok(module) => self.modules.push(module),
          Err(e) => {
            error!(
              namespace = "plugin",
              "Unable to load plugin({}): {}",
              path.display(),
              e
            );
            continue;
          },
        }
      }
    }

    Ok(())
  }

  /// Unload all registered plugin modules.
  ///
  /// # Safety
  /// To ensure that no dangling pointers used or stored after uninstallation.
  /// If they exist, UB is unavoidable.
  pub unsafe fn unload_all(&mut self) {
    take(&mut self.modules);
  }
}

fn dylib_extension() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "dll"
  }
  #[cfg(target_os = "macos")]
  {
    "dylib"
  }
  #[cfg(target_os = "linux")]
  {
    "so"
  }
  #[cfg(not(any(
    target_os = "windows",
    target_os = "macos",
    target_os = "linux"
  )))]
  {
    "so"
  }
}
