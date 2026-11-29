use std::ffi::c_char;

pub type Log = extern "C" fn(level: u32, msg: *const c_char);
