//! Procedural macros for `plugin_api`.
//!
//! The `plugin` attribute keeps the C ABI out of the author's code: it expands
//! an `impl Plugin for T` block into the block itself plus the entry point and
//! lifecycle thunks the host resolves.

use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemImpl, parse_macro_input};

/// Exports the host entry point for an `impl Plugin for T` block.
///
/// The generated `__courier_plugin_main` symbol installs the host, makes the
/// host call [`T`'s](plugin_api::Plugin) lifecycle hooks through C-ABI thunks
/// and returns the plugin vtable. Each thunk runs the safe Rust hook inside
/// [`__guard`](plugin_api::__guard), so a panic never unwinds into the host.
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
///   fn on_load() {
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

    extern "C" fn __courier_on_load() {
      ::plugin_api::__guard(|| <#self_ty as ::plugin_api::Plugin>::on_load());
    }

    extern "C" fn __courier_on_unload() {
      ::plugin_api::__guard(|| <#self_ty as ::plugin_api::Plugin>::on_unload());
    }

    /// The entry point the host resolves after loading the plugin library.
    #[unsafe(no_mangle)]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn __courier_plugin_main(
      host: *const ::plugin_api::HostVTable,
    ) -> ::plugin_api::PluginVTable {
      if !host.is_null() {
        // SAFETY: the host owns the vtable for the whole process lifetime and
        // only lends the pointer to the plugin, which copies what it needs.
        let _ = ::plugin_api::init(unsafe { &*host });
      }

      ::plugin_api::__to_vtable(
        &::plugin_api::PluginInner::from_plugin::<#self_ty>(),
        __courier_on_load,
        __courier_on_unload,
      )
    }
  }
  .into()
}
