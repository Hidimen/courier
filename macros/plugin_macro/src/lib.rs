//! Procedural macros for `plugin_api`.
//!
//! The `plugin` attribute keeps the C ABI out of the author's code: it expands
//! an `impl Plugin for T` block into the block itself plus the entry points and
//! version symbol the host resolves.

use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemImpl, parse_macro_input};

/// Exports the host entry points for an `impl Plugin for T` block.
///
/// ```ignore
/// use plugin_api::{Plugin, info};
///
/// struct Echo;
///
/// #[plugin_api::plugin]
/// impl Plugin for Echo {
///   const NAME: &'static str = "echo";
///   const DESCRIPTION: &'static str = "Echoes every message back";
///   const VERSION: &'static str = "0.1.0";
///
///   fn init() -> Self {
///     Self
///   }
///
///   fn on_load(&mut self) {
///     info!("echo plugin loaded");
///   }
/// }
/// ```
#[proc_macro_attribute]
pub fn plugin(_attribute: TokenStream, item: TokenStream) -> TokenStream {
  let implementation = parse_macro_input!(item as ItemImpl);

  if !implementation.generics.params.is_empty() {
    return syn::Error::new_spanned(
      &implementation.generics,
      "plugin implementations cannot be generic",
    )
    .to_compile_error()
    .into();
  }

  let self_ty = &implementation.self_ty;

  quote! {
    #implementation

    /// The entry point handing the plugin instance and its metadata to the
    /// host.
    #[unsafe(no_mangle)]
    #[allow(clippy::missing_safety_doc)]
    pub extern "C" fn __courier_plugin_main() -> ::plugin_api::PluginVTable {
      ::plugin_api::__to_vtable(
        ::plugin_api::PluginInner::from_plugin::<#self_ty>(),
      )
    }

    /// Reports the contract version this plugin was compiled against.
    #[unsafe(no_mangle)]
    pub extern "C" fn __courier_api_version() -> u32 {
      ::plugin_api::API_VERSION
    }

    /// The entry point installing the host services.
    #[unsafe(no_mangle)]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn __courier_plugin_init(
      host: *const ::plugin_api::HostVTable,
    ) {
      if !host.is_null() {
        // SAFETY: the host owns the vtable for as long as this plugin stays
        // loaded and only lends the pointer to the plugin, which copies what
        // it needs.
        let _ = ::plugin_api::init(unsafe { &*host });
      }
    }
  }
  .into()
}
