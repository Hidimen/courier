use std::ffi::c_char;

pub type Log = unsafe extern "C" fn(level: u32, msg: *const c_char);