#![allow(clippy::missing_safety_doc)]

mod abi;
pub mod bytes;
pub mod event;
mod interface;
pub mod plugin;
mod primitives;
pub mod string;
pub mod value;

pub use abi::{ABI_VERSION, ENTRY_SYMBOL, Status, signature_hash};
/// Generates the VTable, client and registration for an interface trait.
///
/// The `id` argument is mandatory and must be unique in the process:
///
/// ```compile_fail
/// use abi::abi_expose;
///
/// #[abi_expose]
/// pub trait MissingId {}
/// ```
///
/// ```rust
/// use abi::abi_expose;
///
/// #[abi_expose(id = "doc.example")]
/// pub trait Example {
///   fn ping(&self, value: u32) -> u32;
/// }
/// ```
pub use abi_macro::abi_expose;
pub use bytes::*;
pub use event::*;
pub use interface::*;
pub use plugin::*;
pub use primitives::*;
pub use string::*;
pub use value::*;
