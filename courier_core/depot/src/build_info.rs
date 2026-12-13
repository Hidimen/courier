/// Build information of the running server instance.
///
/// It names the transport and the protocol the instance was configured with;
/// both start as `"<Unknown>"` until a provider is installed.
///
/// # Examples
///
/// ```
/// use depot::BuildInfo;
///
/// let info = BuildInfo { transport: "tcp", protocol: "http" };
/// assert_eq!(info.transport, "tcp");
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BuildInfo {
  /// Name of the transport the instance was built with.
  pub transport: &'static str,
  /// Name of the protocol the instance was built with.
  pub protocol: &'static str,
}
