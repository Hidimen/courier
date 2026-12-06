//! Events addressed by a topic instead of a Rust type.

use std::any::Any;

use crate::Event;

/// Encoding of the bytes carried by a [`Dynamic`] event.
///
/// The discriminants are the values the plugin contract uses on the wire, so
/// a format crosses the boundary as `format as u32` and means the same thing
/// on both sides.
///
/// # Examples
///
/// ```rust
/// use event::PayloadFormat;
///
/// assert_eq!(PayloadFormat::Json as u32, 2);
/// assert_eq!(PayloadFormat::default(), PayloadFormat::Raw);
/// ```
#[repr(u32)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PayloadFormat {
  /// Opaque bytes the receiver interprets on its own.
  #[default]
  Raw = 0,
  /// UTF-8 text.
  Text = 1,
  /// A UTF-8 JSON document.
  Json = 2,
}

/// An event identified by a topic instead of a Rust type.
///
/// [`Event`] dispatches on [`TypeId`](std::any::TypeId), which only works
/// between crates that share the concrete type. A `Dynamic` event carries its
/// topic as data, so a consumer compiled separately — a plugin, another
/// language, a script host — can subscribe to it without naming the
/// producer's types.
///
/// [`Event::name`] reports the fixed identity `courier:dynamic`; the topic is
/// [`topic`](Self::topic), not the event identity.
///
/// # Topics
///
/// The topic is part of the contract between producer and consumer:
///
/// - `courier:*` is reserved for the framework.
/// - `plugin:<plugin>:*` is the recommended shape for plugin-defined events.
///
/// # Examples
///
/// ```rust
/// use event::{Dynamic, PayloadFormat};
///
/// let event = Dynamic::new("courier:server_start", "{\"time\":7}")
///   .with_format(PayloadFormat::Json);
///
/// assert_eq!(event.topic(), "courier:server_start");
/// assert_eq!(event.format(), PayloadFormat::Json);
/// assert_eq!(event.text(), Some("{\"time\":7}"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dynamic {
  topic: String,
  source: Option<String>,
  format: PayloadFormat,
  payload: Vec<u8>,
}

impl Dynamic {
  /// Creates an event whose topic is `topic` and whose bytes are `payload`.
  ///
  /// The format defaults to [`PayloadFormat::Raw`]; use
  /// [`with_format`](Self::with_format) to declare a textual one.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::Dynamic;
  ///
  /// let event = Dynamic::new("plugin:demo:ready", "ok");
  ///
  /// assert_eq!(event.topic(), "plugin:demo:ready");
  /// assert_eq!(event.payload(), b"ok");
  /// ```
  pub fn new(topic: impl Into<String>, payload: impl Into<Vec<u8>>) -> Self {
    Self {
      topic: topic.into(),
      source: None,
      format: PayloadFormat::Raw,
      payload: payload.into(),
    }
  }

  /// Sets who produced the event.
  ///
  /// Framework events leave this empty; the plugin boundary stamps the
  /// plugin's name, so a consumer can tell two producers of one topic apart.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::Dynamic;
  ///
  /// let event = Dynamic::new("plugin:demo:ready", "ok").with_source("demo");
  ///
  /// assert_eq!(event.source(), Some("demo"));
  /// ```
  pub fn with_source(mut self, source: impl Into<String>) -> Self {
    self.source = Some(source.into());

    self
  }

  /// Declares how [`payload`](Self::payload) is encoded.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::{Dynamic, PayloadFormat};
  ///
  /// let event = Dynamic::new("courier:server_start", "{}")
  ///   .with_format(PayloadFormat::Json);
  ///
  /// assert_eq!(event.format(), PayloadFormat::Json);
  /// ```
  pub fn with_format(mut self, format: PayloadFormat) -> Self {
    self.format = format;

    self
  }

  /// Returns the topic the event is published under.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::Dynamic;
  ///
  /// let event = Dynamic::new("courier:server_stop", "");
  ///
  /// assert_eq!(event.topic(), "courier:server_stop");
  /// ```
  pub fn topic(&self) -> &str {
    &self.topic
  }

  /// Returns who produced the event, when the producer declared it.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::Dynamic;
  ///
  /// assert_eq!(Dynamic::new("plugin:demo:ready", "").source(), None);
  /// ```
  pub fn source(&self) -> Option<&str> {
    self.source.as_deref()
  }

  /// Returns the encoding of the payload.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::{Dynamic, PayloadFormat};
  ///
  /// let event = Dynamic::new("plugin:demo:ready", "");
  ///
  /// assert_eq!(event.format(), PayloadFormat::Raw);
  /// ```
  pub fn format(&self) -> PayloadFormat {
    self.format
  }

  /// Returns the payload bytes.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::Dynamic;
  ///
  /// assert_eq!(Dynamic::new("plugin:demo:ready", "ok").payload(), b"ok");
  /// ```
  pub fn payload(&self) -> &[u8] {
    &self.payload
  }

  /// Borrows the payload as text, when it is valid UTF-8.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::Dynamic;
  ///
  /// let text = Dynamic::new("plugin:demo:ready", "ok");
  /// let binary = Dynamic::new("plugin:demo:blob", vec![0xff, 0xfe]);
  ///
  /// assert_eq!(text.text(), Some("ok"));
  /// assert_eq!(binary.text(), None);
  /// ```
  pub fn text(&self) -> Option<&str> {
    std::str::from_utf8(&self.payload).ok()
  }
}

impl Event for Dynamic {
  fn as_any(&self) -> &dyn Any {
    self
  }

  /// Always `courier:dynamic`: the topic is data, not the event identity.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use event::{Dynamic, Event};
  ///
  /// let event = Dynamic::new("courier:server_start", "");
  ///
  /// assert_eq!(event.name(), "courier:dynamic");
  /// ```
  fn name(&self) -> &'static str {
    "courier:dynamic"
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn carries_the_topic_and_the_payload() {
    let event = Dynamic::new("plugin:demo:ready", "ok")
      .with_source("demo")
      .with_format(PayloadFormat::Text);

    assert_eq!(event.topic(), "plugin:demo:ready");
    assert_eq!(event.source(), Some("demo"));
    assert_eq!(event.format(), PayloadFormat::Text);
    assert_eq!(event.payload(), b"ok");
    assert_eq!(event.text(), Some("ok"));
  }

  #[test]
  fn binary_payloads_have_no_text_view() {
    let event = Dynamic::new("plugin:demo:blob", vec![0xff, 0xfe]);

    assert_eq!(event.payload(), &[0xff, 0xfe]);
    assert_eq!(event.text(), None);
  }

  #[test]
  fn the_identity_is_not_the_topic() {
    let event = Dynamic::new("courier:server_start", "");

    assert_eq!(Event::name(&event), "courier:dynamic");
    assert_ne!(event.topic(), Event::name(&event));
  }
}
