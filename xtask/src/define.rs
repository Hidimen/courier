use serde::Deserialize;

/// A builtin module crate manifest (`builtins/<name>/Cargo.toml`).
#[derive(Deserialize)]
pub struct ModuleManifest {
  pub package: ModulePackage,
}

#[derive(Deserialize)]
pub struct ModulePackage {
  /// Crate name of the module, e.g. `echo`.
  pub name: String,
}
