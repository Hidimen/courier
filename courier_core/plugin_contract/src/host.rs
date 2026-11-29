use crate::logging::Log;

#[repr(C)]
pub struct HostVTable {
  pub log: Log,
}
