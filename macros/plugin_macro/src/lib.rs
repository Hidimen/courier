//! Procedural macros for `plugin_api`.
//!
//! The `plugin` attribute keeps the C ABI out of the author's code: it expands
//! an `impl Plugin for T` block into the block itself plus the single entry
//! point and static vtable the host resolves.

use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemImpl, parse_macro_input};

/// Exports the entry point and the vtable for an `impl Plugin for T` block.
///
/// ```ignore
/// use plugin_api::{Plugin, event, info};
///
/// struct Echo;
///
/// #[plugin_api::plugin]
/// impl Plugin for Echo {
///   type Config = plugin_api::marquage::data::Value;
///   const NAME: &'static str = "echo";
///   const DESCRIPTION: &'static str = "Echoes every message back";
///   const VERSION: &'static str = "0.1.0";
///
///   fn init(config: plugin_api::marquage::data::Value) -> Self {
///     let _ = config;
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

    #[doc(hidden)]
    static __COURIER_PLUGIN_VTABLE: ::plugin_api::__private::PluginVTable =
      ::plugin_api::__private::PluginVTable {
        abi_version: ::plugin_api::__private::ABI_VERSION,
        signature: ::plugin_api::__private::plugin_signature(),
        info: ::core::option::Option::Some(
          ::plugin_api::__private::__info::<#self_ty>,
        ),
        create: ::core::option::Option::Some(
          ::plugin_api::__private::__create::<#self_ty>,
        ),
        destroy: ::core::option::Option::Some(
          ::plugin_api::__private::__destroy::<#self_ty>,
        ),
        hooks: ::plugin_api::__private::PluginHooks {
          load: ::core::option::Option::Some(
            ::plugin_api::__private::__on_load::<#self_ty>,
          ),
          unload: ::core::option::Option::Some(
            ::plugin_api::__private::__on_unload::<#self_ty>,
          ),
        },
        events: ::plugin_api::__private::__events(),
      };

    /// The entry point handing the plugin vtable to the host.
    #[unsafe(no_mangle)]
    pub extern "C" fn courier_plugin_entry()
      -> *const ::plugin_api::__private::PluginVTable {
      &__COURIER_PLUGIN_VTABLE
    }
  }
  .into()
}
