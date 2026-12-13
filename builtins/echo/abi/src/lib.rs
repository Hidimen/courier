//! The Echo builtin interface.

use abi::abi_expose;

/// Echoes text back to the caller.
#[abi_expose(id = "courier.echo")]
pub trait Echo {
  /// Returns `message` with the currently configured suffix appended.
  fn echo(&self, message: &str) -> String;

  /// Appends `suffix` to every subsequent echo response.
  ///
  /// This changes responses produced after the call; bytes already written to
  /// a socket cannot be rewritten.
  fn append(&self, suffix: &str);
}
