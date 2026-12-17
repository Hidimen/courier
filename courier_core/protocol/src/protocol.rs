pub trait Protocol: Send + Sized + 'static {
  type Command: Send + 'static;
  type Error: std::error::Error + Send + Sync + 'static;
  const NAME: &'static str;
}
