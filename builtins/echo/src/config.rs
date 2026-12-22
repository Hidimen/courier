use marquage::Parse;

/// Configuration of the echo builtin module.
#[derive(Default, Parse)]
pub struct Config {
  /// Suffix appended to every echo response.
  #[marquage(default)]
  pub suffix: String,
}
