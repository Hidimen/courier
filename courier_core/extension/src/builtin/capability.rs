use std::{io, net::SocketAddr};

type Installer<R> =
  Box<dyn Fn(&mut R, SocketAddr) -> io::Result<()> + Send + Sync>;

/// A provider capability bound to the runtime `R`.
///
/// The runtime is a type parameter, so this crate never names a concrete
/// runtime (such as `depot::Depot`). The composition root instantiates `R`.
///
/// # Examples
///
/// ```rust
/// use std::io;
///
/// use extension::builtin::capability::Provider;
///
/// let provider = Provider::new(|_: &mut (), _| -> io::Result<()> { Ok(()) });
/// ```
pub struct Provider<R> {
  install: Installer<R>,
}

impl<R> Provider<R> {
  /// Creates a provider executed on `R` by `install`.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::io;
  ///
  /// use extension::builtin::capability::Provider;
  ///
  /// let provider = Provider::new(|_: &mut (), _| -> io::Result<()> { Ok(()) });
  /// ```
  pub fn new<F>(install: F) -> Self
  where
    F: Fn(&mut R, SocketAddr) -> io::Result<()> + Send + Sync + 'static,
  {
    Self { install: Box::new(install) }
  }

  /// Installs this provider on `runtime` at `addr`.
  ///
  /// # Errors
  ///
  /// Returns any error reported by the provider installer.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::io;
  ///
  /// use extension::builtin::capability::Provider;
  ///
  /// let provider = Provider::new(|_: &mut (), _| -> io::Result<()> { Ok(()) });
  /// let addr = "127.0.0.1:4030".parse().expect("valid address");
  /// provider.install(&mut (), addr).expect("installed");
  /// ```
  pub fn install(&self, runtime: &mut R, addr: SocketAddr) -> io::Result<()> {
    (self.install)(runtime, addr)
  }
}
