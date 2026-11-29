use libloading::Library;

/// A plugin module loaded from a shared library.
///
/// The module owns the library handle, so every symbol and callback taken from
/// the plugin stays valid for as long as the module lives. Dropping the module
/// runs the plugin's `on_unload` hook while the library is still mapped, then
/// unmaps it.
pub struct Module {
  pub name: String,
  pub description: String,
  pub version: String,
  on_unload: extern "C" fn(),
  _library: Library,
}

impl Module {
  pub(crate) fn new(
    name: String, description: String, version: String,
    on_unload: extern "C" fn(), library: Library,
  ) -> Self {
    Self { name, description, version, on_unload, _library: library }
  }
}

impl Drop for Module {
  fn drop(&mut self) {
    (self.on_unload)();
  }
}
