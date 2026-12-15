use std::{fs::read_dir, mem::take, path::PathBuf, sync::Arc};

use logger::{error, info};
use marquage::Map;

use crate::{
  plugin::{
    error::ManagerError, loader::load_plugin_module, module::Module,
    router::EventRouter,
  },
  service::ServiceRegistry,
};

/// Loads and unloads the plugin modules of one instance.
pub struct PluginManager {
  target_dir: PathBuf,
  modules: Vec<Module>,
  router: Arc<EventRouter>,
  services: Arc<ServiceRegistry>,
  extensions: Map,
  installed: bool,
}

impl PluginManager {
  /// Creates a manager that scans `target_dir` for plugin libraries.
  pub fn new(target_dir: PathBuf) -> Self {
    Self {
      target_dir,
      modules: Vec::new(),
      router: Arc::new(EventRouter::new()),
      services: Arc::new(ServiceRegistry::new()),
      extensions: Map::new(),
      installed: false,
    }
  }

  /// Sets the configuration objects keyed by extension name.
  ///
  /// Each plugin receives the object whose key matches its reported name when
  /// it is created.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use extension::plugin::PluginManager;
  /// use marquage::Map;
  ///
  /// let manager =
  ///   PluginManager::new("plugins".into()).with_extensions(Map::new());
  /// # let _ = manager;
  /// ```
  pub fn with_extensions(mut self, extensions: Map) -> Self {
    self.extensions = extensions;
    self
  }

  /// Returns the registry shared with every loaded plugin.
  pub fn services(&self) -> Arc<ServiceRegistry> {
    Arc::clone(&self.services)
  }

  /// Loads every plugin library in the target directory.
  ///
  /// A library that fails to load is logged and skipped; the remaining ones
  /// still load. The event router is hooked into the bus on the first call.
  pub fn load_all(&mut self) -> Result<(), ManagerError> {
    if !self.installed {
      self.router.install();
      self.installed = true;
    }

    if !self.target_dir.exists() {
      return Ok(());
    }

    if !self.target_dir.is_dir() {
      return Err(ManagerError::NotDirectory);
    }

    let read_dir = read_dir(&self.target_dir)?;

    for item in read_dir {
      let item = item?;
      let path = item.path();

      if !path.is_file() {
        continue;
      }

      if path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case(dylib_extension()))
        .unwrap_or(false)
      {
        match load_plugin_module(
          &path,
          &self.router,
          &self.services,
          &self.extensions,
        ) {
          Ok(module) => {
            if self.modules.iter().any(|loaded| loaded.name == module.name) {
              error!(
                namespace = "plugin",
                "Skipped plugin `{}` from {}: a module with that name is \
                 already loaded",
                module.name,
                path.display()
              );

              continue;
            }

            info!(
              namespace = "plugin",
              "Loaded plugin {}, version {}", &module.name, &module.version
            );
            self.modules.push(module)
          },
          Err(failure) => {
            error!(
              namespace = "plugin",
              "Unable to load plugin({}): {}",
              path.display(),
              failure
            );
          },
        }
      }
    }

    Ok(())
  }

  /// Unloads the plugin named `name`, if it is loaded.
  ///
  /// A failing unload hook is logged; the instance is released either way.
  pub fn unload(&mut self, name: &str) {
    self.modules.retain_mut(|module| {
      if module.name != name {
        return true;
      }

      if let Err(status) = module.shutdown() {
        error!(
          namespace = "plugin",
          "Plugin `{}` failed to unload: {status}", module.name
        );
      }

      false
    });
  }

  /// Unloads every plugin module and takes the router off the event bus.
  pub fn unload_all(&mut self) {
    for module in take(&mut self.modules) {
      info!(
        namespace = "plugin",
        "Unloaded plugin {}, version {}", module.name, module.version
      );
    }

    self.router.uninstall();
    self.installed = false;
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
