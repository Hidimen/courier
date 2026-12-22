use std::fmt::Display;

use marquage::{Generate, Map, Parse, Parseable};

/// Top-level configuration for a server instance.
///
/// Unknown top-level fields, such as a builtin's `echo = { ... }` block, are
/// kept at the root of the configuration object so builtins and plugins can
/// parse their own object from it.
///
/// # Examples
///
/// ```rust
/// use depot::Config;
///
/// let source = r#"
/// provider = echo;
/// echo = {
///   suffix = "!";
/// }
/// "#;
/// let config: Config =
///   marquage::from_str(source).expect("valid configuration");
///
/// assert_eq!(config.provider.as_deref(), Some("echo"));
/// ```
#[derive(Debug, Generate, Parse)]
pub struct Config {
  /// Name of the provider which provides boot arguments.
  #[marquage(default)]
  pub provider: Option<String>,
  /// Network addresses server listens on.
  #[marquage(default_with = default_listen)]
  pub listen: Vec<String>,
  #[marquage(default)]
  pub kind: RunningKind,
  /// Refers to working directory of programme.
  #[marquage(default = "./")]
  pub root: String,
  /// Maximal processing milliseconds for shutdown.
  #[marquage(default = 10000)]
  pub shutdown_timeout: usize,
  /// Logger settings.
  #[marquage(default)]
  pub logger: logger::Config,
  /// Event settings.
  #[marquage(default)]
  pub event: event::Config,
  /// Metrics settings.
  #[marquage(default)]
  pub metrics: metrics::Config,
  /// Unknown top-level fields retained for builtins and plugins.
  #[doc(hidden)]
  #[marquage(rest)]
  pub extra: Map,
}

#[derive(Debug, Parse, Generate, Default)]
#[marquage(rename_all = "lowercase")]
pub enum RunningKind {
  #[default]
  Stream,
  Datagram,
}

impl Default for Config {
  fn default() -> Self {
    Self {
      provider: None,
      listen: default_listen(),
      kind: RunningKind::Stream,
      root: "./".to_string(),
      shutdown_timeout: 10000,
      logger: logger::Config::default(),
      event: Default::default(),
      metrics: metrics::Config::default(),
      extra: Map::new(),
    }
  }
}

impl Config {
  /// Extracts a typed builtin configuration from the root configuration.
  ///
  /// Looks up the top-level object named `name` and parses it as `T`.
  /// Returns `T::default()` when the object is missing or cannot be parsed.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use depot::Config;
  /// use marquage::Parse;
  ///
  /// #[derive(Default, Parse)]
  /// struct EchoConfig {
  ///   #[marquage(default)]
  ///   suffix: String,
  /// }
  ///
  /// let source = r#"
  /// echo = {
  ///   suffix = "!";
  /// }
  /// "#;
  /// let config: Config =
  ///   marquage::from_str(source).expect("valid configuration");
  /// let echo: EchoConfig = config.builtin("echo");
  ///
  /// assert_eq!(echo.suffix, "!");
  /// ```
  pub fn builtin<T: Parseable + Default>(&self, name: &str) -> T {
    self
      .extra
      .get(name)
      .cloned()
      .and_then(|value| T::parse(value).ok())
      .unwrap_or_default()
  }
}

fn default_listen() -> Vec<String> {
  vec!["0.0.0.0:4030".into()]
}

impl Display for RunningKind {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Datagram => write!(f, "datagram"),
      Self::Stream => write!(f, "stream"),
    }
  }
}

#[cfg(test)]
mod tests {
  use marquage::{Generable, data::Value, error::CastError};

  use super::*;

  #[test]
  fn unknown_top_level_objects_are_kept_at_the_root() {
    let source = r#"
provider = echo;
listen = "127.0.0.1:4030";
root = "/tmp/courier";
echo = {
  suffix = "!";
}
"#;
    let config: Config = marquage::from_str(source).expect("valid config");

    assert_eq!(config.provider.as_deref(), Some("echo"));
    assert_eq!(config.listen, ["127.0.0.1:4030"]);
    assert_eq!(config.root, "/tmp/courier");

    let generated = config.generate_ref();
    let object = generated.as_object_ref().expect("configuration object");
    let echo = object
      .get("echo")
      .and_then(Value::as_object_ref)
      .expect("the echo object is kept at the root");
    assert_eq!(echo.get("suffix"), Some(&Value::QuotedString("!".to_string())));
  }

  #[test]
  fn builtin_config_is_parsed_from_its_root_object() {
    use marquage::Parse;

    #[derive(Default, Parse)]
    struct EchoConfig {
      #[marquage(default)]
      suffix: String,
    }

    let config: Config = marquage::from_str("echo = {\n  suffix = \"!\";\n}")
      .expect("valid config");
    let echo: EchoConfig = config.builtin("echo");

    assert_eq!(echo.suffix, "!");
  }

  #[test]
  fn missing_settings_keep_their_defaults() {
    let config: Config =
      marquage::from_str("").expect("the default configuration parses");

    assert_eq!(config.provider, None);
    assert_eq!(config.listen, default_listen());
    assert!(matches!(config.kind, RunningKind::Stream));
    assert_eq!(config.root, "./");
    assert_eq!(config.shutdown_timeout, 10000);
    assert!(config.extra.is_empty());
  }

  #[test]
  fn non_object_configuration_is_rejected() {
    assert!(matches!(
      Config::parse(Value::Boolean(true)),
      Err(CastError::IncompatibleType)
    ));
  }
}
