use std::fmt::Display;

use marquage::{
  Generate, Map, Parse, Parseable, data::Value, error::CastError,
};

/// Top-level configuration for a server instance.
///
/// Every top-level entry whose key does not match a known server setting is
/// retained as an extension configuration object. Each builtin or plugin
/// receives the object whose key matches its own name when it is initialized.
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
/// assert!(config.extension("echo").is_some());
/// ```
#[derive(Debug, Generate)]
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
  /// Configuration objects supplied to extensions, keyed by extension name.
  #[marquage(skip)]
  pub extensions: Map,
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
      extensions: Map::new(),
    }
  }
}

impl Config {
  /// Returns the configuration object registered for `name`, if any.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use depot::Config;
  ///
  /// let source = "echo = {\n  suffix = \"!\";\n}";
  /// let config: Config =
  ///   marquage::from_str(source).expect("valid configuration");
  ///
  /// assert!(config.extension("echo").is_some());
  /// assert!(config.extension("missing").is_none());
  /// ```
  pub fn extension(&self, name: &str) -> Option<&Value> {
    self.extensions.get(name)
  }
}

impl Parseable for Config {
  fn parse(value: Value) -> Result<Self, CastError> {
    let Value::Object(map) = value else {
      return Err(CastError::IncompatibleType);
    };
    let mut config = Self::default();
    let mut extensions = Map::new();

    for (key, value) in map {
      match key.as_str() {
        "provider" => {
          config.provider = <Option<String> as Parseable>::parse(value)?;
        },
        "listen" => {
          let value = if value.is_void() { value } else { value.into_array() };
          config.listen = <Vec<String> as Parseable>::parse(value)?;
        },
        "kind" => {
          config.kind = <RunningKind as Parseable>::parse(value)?;
        },
        "root" => {
          config.root = <String as Parseable>::parse(value)?;
        },
        "shutdown_timeout" => {
          config.shutdown_timeout = <usize as Parseable>::parse(value)?;
        },
        "logger" => {
          config.logger = <logger::Config as Parseable>::parse(value)?;
        },
        "event" => {
          config.event = <event::Config as Parseable>::parse(value)?;
        },
        "metrics" => {
          config.metrics = <metrics::Config as Parseable>::parse(value)?;
        },
        _ => {
          extensions.insert(key, value);
        },
      }
    }

    config.extensions = extensions;
    Ok(config)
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
  use super::*;

  #[test]
  fn unknown_top_level_objects_become_extensions() {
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
    let echo = config
      .extension("echo")
      .and_then(Value::as_object_ref)
      .expect("the echo object is retained");
    assert_eq!(echo.get("suffix"), Some(&Value::QuotedString("!".to_string())));
    assert!(config.extension("listen").is_none());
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
    assert!(config.extensions.is_empty());
  }

  #[test]
  fn non_object_configuration_is_rejected() {
    assert!(matches!(
      Config::parse(Value::Boolean(true)),
      Err(CastError::IncompatibleType)
    ));
  }
}
