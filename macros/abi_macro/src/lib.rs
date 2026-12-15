//! Procedural macros for the `abi` crate.
//!
//! The [`abi_expose`] attribute turns a trait into an interface description
//! and generates the VTable, the client and the registration around it.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::{
  FnArg, GenericArgument, Ident, ItemTrait, LitStr, Pat, PathArguments,
  ReceiverKind, ReturnType, Safety, Token, TraitItem, TraitItemFn, Type,
  parse::{Parse, ParseStream},
  parse_macro_input,
};

struct Args {
  id: String,
}

impl Parse for Args {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let mut id = None;

    while !input.is_empty() {
      let name: Ident = input.parse()?;

      if name != "id" {
        return Err(syn::Error::new(name.span(), "expected `id = \"...\"`"));
      }

      input.parse::<Token![=]>()?;
      let value: LitStr = input.parse()?;

      if value.value().is_empty() {
        return Err(syn::Error::new(value.span(), "`id` must not be empty"));
      }

      if id.replace(value.value()).is_some() {
        return Err(syn::Error::new(name.span(), "duplicate `id`"));
      }

      if input.peek(Token![,]) {
        input.parse::<Token![,]>()?;
      }
    }

    let id = id.ok_or_else(|| {
      syn::Error::new(Span::call_site(), "missing required `id = \"...\"`")
    })?;

    Ok(Self { id })
  }
}

struct Param {
  ident: Ident,
  ty: Type,
  raw_ty: TokenStream2,
}

struct Method {
  ident: Ident,
  sig: syn::Signature,
  params: Vec<Param>,
  ret: ReturnKind,
}

#[allow(clippy::large_enum_variant)]
enum ReturnKind {
  Unit,
  Status,
  Value(Type),
  Result { ok: Type, err: Type, ok_is_unit: bool },
}

/// Generates the ABI glue for an interface trait.
///
/// The `id` argument is mandatory:
///
/// ```ignore
/// use abi::abi_expose;
///
/// #[abi_expose(id = "courier:logging")]
/// pub trait Logging {
///   fn log(&self, level: Level, msg: &str);
/// }
/// ```
#[proc_macro_attribute]
pub fn abi_expose(attribute: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attribute as Args);
  let item = parse_macro_input!(item as ItemTrait);

  match expand(&args, item) {
    Ok(tokens) => tokens.into(),
    Err(error) => error.to_compile_error().into(),
  }
}

fn expand(args: &Args, item: ItemTrait) -> syn::Result<TokenStream2> {
  validate_trait(&item)?;

  let methods = item
    .items
    .iter()
    .map(|trait_item| match trait_item {
      TraitItem::Fn(method) => parse_method(method),
      _ => Err(syn::Error::new_spanned(
        trait_item,
        "`#[abi_expose]` traits may only contain methods",
      )),
    })
    .collect::<syn::Result<Vec<_>>>()?;

  let trait_ident = &item.ident;
  let vis = &item.vis;
  let id_lit = LitStr::new(&args.id, Span::call_site());
  let id_ident = format_ident!("{}_ID", trait_ident.to_string().to_uppercase());
  let signature_ident =
    format_ident!("{}_SIGNATURE", trait_ident.to_string().to_uppercase());
  let vtable_ident = format_ident!("{}VTable", trait_ident);
  let client_ident = format_ident!("{}Client", trait_ident);
  let registration_ident = format_ident!("{}Registration", trait_ident);

  // The declaration fingerprint: every method contributes its name, its
  // parameter types and its return type, normalized to source text. Both the
  // provider and the consumer compute it from the same attribute input, so a
  // drift in either list changes the value.
  let signature_parts: Vec<LitStr> =
    std::iter::once(LitStr::new(&trait_ident.to_string(), Span::call_site()))
      .chain(methods.iter().map(|method| {
        LitStr::new(&method_signature_text(method), Span::call_site())
      }))
      .collect();

  let mut vtable_fields = Vec::new();
  let mut vtable_init = Vec::new();
  let mut trampolines = Vec::new();
  let mut client_methods = Vec::new();

  for method in &methods {
    let method_ident = &method.ident;
    let trampoline_ident = format_ident!("__{}_{}", trait_ident, method_ident);

    let raw_types: Vec<TokenStream2> =
      method.params.iter().map(|param| param.raw_ty.clone()).collect();
    let raw_decls: Vec<TokenStream2> = method
      .params
      .iter()
      .map(|param| {
        let ident = format_ident!("__raw_{}", param.ident);
        let ty = &param.raw_ty;
        quote!(#ident: #ty)
      })
      .collect();
    let raw_idents: Vec<Ident> = method
      .params
      .iter()
      .map(|param| format_ident!("__raw_{}", param.ident))
      .collect();
    let conversions: Vec<TokenStream2> = method
      .params
      .iter()
      .zip(&raw_idents)
      .map(|(param, raw)| {
        let ident = &param.ident;
        let ty = &param.ty;
        quote!(let #ident = unsafe { <#ty as ::abi::Abi>::from_raw(#raw) };)
      })
      .collect();
    let call_args: Vec<&Ident> =
      method.params.iter().map(|param| &param.ident).collect();
    let client_args: Vec<TokenStream2> = method
      .params
      .iter()
      .map(|param| {
        let ident = &param.ident;
        let ty = &param.ty;
        quote!(<#ty as ::abi::Abi>::into_raw(#ident))
      })
      .collect();

    let field_ty = vtable_field_type(&method.ret, &raw_types);
    vtable_fields.push(quote! {
      #vis #method_ident: #field_ty,
    });
    vtable_init.push(quote! {
      #method_ident: #trampoline_ident::<T>,
    });

    trampolines.push(trampoline(
      trait_ident,
      &trampoline_ident,
      method,
      &raw_decls,
      &conversions,
      &call_args,
    ));
    client_methods.push(client_method(method, &client_args));
  }

  Ok(quote! {
    #item

    #[doc = "The interface id generated by `#[abi_expose]`."]
    #vis const #id_ident: ::abi::InterfaceId =
      ::abi::InterfaceId::from_name(#id_lit);

    // The declaration fingerprint. Producers and consumers compute the same
    // value from the same trait, so a mismatch means the two sides were not
    // built from identical source.
    #[doc = "The declaration signature generated by `#[abi_expose]`."]
    #vis const #signature_ident: u64 =
      ::abi::signature_hash(&[#(#signature_parts),*]);

    #[doc = "The VTable generated by `#[abi_expose]`."]
    #[repr(C)]
    #vis struct #vtable_ident {
      #vis header: ::abi::InterfaceHeader,
      #vis dealloc: ::abi::Dealloc,
      #(#vtable_fields)*
    }

    // The resolver hands the client a `*const InterfaceHeader`, which the
    // client casts back to this VTable. That cast is only sound while the
    // header is the first field, so the layout is asserted here instead of
    // being trusted.
    const _: () = {
      assert!(
        ::core::mem::offset_of!(#vtable_ident, header) == 0,
        "the header must stay the first field of the VTable",
      );
      assert!(
        ::core::mem::offset_of!(#vtable_ident, dealloc)
          == ::core::mem::size_of::<::abi::InterfaceHeader>(),
        "the deallocator must follow the header, so the cast reaches it",
      );
    };

    impl #vtable_ident {
      /// Builds the VTable for a service type.
      #vis fn new<T>() -> Self
      where
        T: #trait_ident
          + ::core::marker::Send
          + ::core::marker::Sync
          + 'static,
      {
        Self {
          header: ::abi::InterfaceHeader {
            abi_version: ::abi::ABI_VERSION,
            id: #id_ident,
            signature: #signature_ident,
            name: ::abi::StrRef::from_static(stringify!(#trait_ident)),
          },
          dealloc: ::abi::dealloc_bytes,
          #(#vtable_init)*
        }
      }
    }

    #(#trampolines)*

    #[doc = "The registration generated by `#[abi_expose]`."]
    #vis struct #registration_ident<T>
    where
      T: #trait_ident
        + ::core::marker::Send
        + ::core::marker::Sync
        + 'static,
    {
      service: ::std::sync::Arc<T>,
      vtable: ::std::boxed::Box<#vtable_ident>,
    }

    impl<T> #registration_ident<T>
    where
      T: #trait_ident
        + ::core::marker::Send
        + ::core::marker::Sync
        + 'static,
    {
      /// Registers a service instance.
      #vis fn new(service: T) -> Self {
        Self {
          service: ::std::sync::Arc::new(service),
          vtable: ::std::boxed::Box::new(#vtable_ident::new::<T>()),
        }
      }

      /// Registers a shared service instance.
      #vis fn from_arc(service: ::std::sync::Arc<T>) -> Self {
        Self {
          service,
          vtable: ::std::boxed::Box::new(#vtable_ident::new::<T>()),
        }
      }
    }

    impl<T> ::abi::ServiceRegistration for #registration_ident<T>
    where
      T: #trait_ident
        + ::core::marker::Send
        + ::core::marker::Sync
        + 'static,
    {
      unsafe fn interface(&self) -> ::abi::InterfaceRef {
        // SAFETY: the registration owns the `Arc` and the boxed VTable, so
        // both pointers stay valid until this registration is dropped, and the
        // VTable was built by `new::<T>` for this service.
        unsafe {
          ::abi::InterfaceRef::from_raw(
            ::std::sync::Arc::as_ptr(&self.service).cast(),
            &self.vtable.header,
          )
        }
      }
    }

    #[doc = "The client generated by `#[abi_expose]`."]
    #vis struct #client_ident {
      this: *const ::core::ffi::c_void,
      vtable: *const #vtable_ident,
    }

    // SAFETY: the provider keeps the service and its VTable alive while the
    // client exists; the client only holds immutable pointers.
    unsafe impl ::core::marker::Send for #client_ident {}
    unsafe impl ::core::marker::Sync for #client_ident {}

    impl ::abi::InterfaceClient for #client_ident {
      const ID: ::abi::InterfaceId = #id_ident;
      const SIGNATURE: u64 = #signature_ident;

      unsafe fn from_raw(
        this: *const ::core::ffi::c_void,
        header: *const ::abi::InterfaceHeader,
      ) -> Self {
        Self { this, vtable: header.cast() }
      }
    }

    impl #trait_ident for #client_ident {
      #(#client_methods)*
    }
  })
}

fn validate_trait(item: &ItemTrait) -> syn::Result<()> {
  if item.unsafety.is_some() {
    return Err(syn::Error::new_spanned(
      item.unsafety,
      "`#[abi_expose]` traits cannot be unsafe",
    ));
  }

  if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
    return Err(syn::Error::new_spanned(
      &item.generics,
      "`#[abi_expose]` traits cannot be generic",
    ));
  }

  if !item.supertraits.is_empty() {
    return Err(syn::Error::new_spanned(
      &item.supertraits,
      "`#[abi_expose]` traits cannot have supertraits",
    ));
  }

  Ok(())
}

fn parse_method(method: &TraitItemFn) -> syn::Result<Method> {
  let sig = &method.sig;

  if !matches!(sig.safety, Safety::Default) {
    return Err(syn::Error::new_spanned(
      &sig.safety,
      "`#[abi_expose]` methods cannot be unsafe",
    ));
  }

  if sig.constness.is_some() {
    return Err(syn::Error::new_spanned(
      sig.constness,
      "`#[abi_expose]` methods cannot be const",
    ));
  }

  if sig.asyncness.is_some() {
    return Err(syn::Error::new_spanned(
      sig.asyncness,
      "`#[abi_expose]` methods cannot be async",
    ));
  }

  if sig.abi.is_some() {
    return Err(syn::Error::new_spanned(
      &sig.abi,
      "`#[abi_expose]` methods cannot declare an ABI",
    ));
  }

  if sig.variadic.is_some() {
    return Err(syn::Error::new_spanned(
      &sig.variadic,
      "`#[abi_expose]` methods cannot be variadic",
    ));
  }

  if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
    return Err(syn::Error::new_spanned(
      &sig.generics,
      "`#[abi_expose]` methods cannot be generic",
    ));
  }

  if method.modifiers.defaultness.is_some() || method.default.is_some() {
    return Err(syn::Error::new_spanned(
      method,
      "`#[abi_expose]` methods cannot have a default body",
    ));
  }

  let mut has_receiver = false;
  let mut params = Vec::new();

  for input in &sig.inputs {
    match input {
      FnArg::Receiver(receiver) => {
        if has_receiver {
          return Err(syn::Error::new_spanned(
            receiver,
            "`#[abi_expose]` methods take exactly one receiver",
          ));
        }

        has_receiver = true;

        match &receiver.kind {
          ReceiverKind::Reference(_, _, None) => {},
          _ => {
            return Err(syn::Error::new_spanned(
              receiver,
              "`#[abi_expose]` methods must take `&self`",
            ));
          },
        }
      },
      FnArg::Typed(pat_type) => {
        if !has_receiver {
          return Err(syn::Error::new_spanned(
            pat_type,
            "the receiver must come first",
          ));
        }

        let Pat::Ident(pat_ident) = &*pat_type.pat else {
          return Err(syn::Error::new_spanned(
            &pat_type.pat,
            "`#[abi_expose]` parameters must be named",
          ));
        };

        let ty = (*pat_type.ty).clone();
        validate_param_type(&ty)?;

        params.push(Param {
          ident: pat_ident.ident.clone(),
          raw_ty: raw_type(&ty),
          ty,
        });
      },
    }
  }

  if !has_receiver {
    return Err(syn::Error::new_spanned(
      sig,
      "`#[abi_expose]` methods must take `&self`",
    ));
  }

  Ok(Method {
    ident: sig.ident.clone(),
    sig: sig.clone(),
    ret: classify_return(&sig.output)?,
    params,
  })
}

fn validate_param_type(ty: &Type) -> syn::Result<()> {
  if is_owned_string_or_vec(ty) {
    return Err(syn::Error::new_spanned(
      ty,
      "owned `String` / `Vec` parameters are not supported; use `&str` or \
       `&[u8]`",
    ));
  }

  if matches!(ty, Type::Reference(reference) if reference.mutability.is_some())
  {
    return Err(syn::Error::new_spanned(
      ty,
      "`&mut` parameters are not supported",
    ));
  }

  if contains_reference(ty) && !is_str_ref(ty) && !is_bytes_ref(ty) {
    return Err(syn::Error::new_spanned(
      ty,
      "only `&str` and `&[u8]` are supported as borrowed parameters",
    ));
  }

  Ok(())
}

fn classify_return(output: &ReturnType) -> syn::Result<ReturnKind> {
  let ty = match output {
    ReturnType::Default => return Ok(ReturnKind::Unit),
    ReturnType::Type(_, ty) => &**ty,
  };

  if let Some((ok, err)) = result_types(ty)? {
    validate_return_type(&ok)?;
    validate_return_type(&err)?;

    return Ok(ReturnKind::Result { ok_is_unit: is_unit(&ok), ok, err });
  }

  if is_status(ty) {
    return Ok(ReturnKind::Status);
  }

  validate_return_type(ty)?;

  Ok(ReturnKind::Value(ty.clone()))
}

fn validate_return_type(ty: &Type) -> syn::Result<()> {
  if contains_reference(ty) {
    return Err(syn::Error::new_spanned(
      ty,
      "borrowed return types are not supported",
    ));
  }

  Ok(())
}

fn contains_reference(ty: &Type) -> bool {
  match ty {
    Type::Reference(_) => true,
    Type::Array(array) => contains_reference(&array.elem),
    Type::FnPtr(fn_ptr) => {
      fn_ptr.inputs.iter().any(|arg| contains_reference(&arg.ty))
        || match &fn_ptr.output {
          ReturnType::Default => false,
          ReturnType::Type(_, ty) => contains_reference(ty),
        }
    },
    Type::Group(group) => contains_reference(&group.elem),
    Type::Paren(paren) => contains_reference(&paren.elem),
    Type::Path(path) => {
      path.path.segments.iter().any(|segment| match &segment.arguments {
        PathArguments::AngleBracketed(args) => {
          args.args.iter().any(|arg| match arg {
            GenericArgument::Type(ty) => contains_reference(ty),
            _ => false,
          })
        },
        PathArguments::Parenthesized(args) => {
          args.inputs.iter().any(|arg| contains_reference(&arg.ty))
            || match &args.output {
              ReturnType::Default => false,
              ReturnType::Type(_, ty) => contains_reference(ty),
            }
        },
        PathArguments::None => false,
      })
    },
    Type::Ptr(ptr) => contains_reference(&ptr.elem),
    Type::Slice(slice) => contains_reference(&slice.elem),
    Type::Tuple(tuple) => tuple.elems.iter().any(contains_reference),
    _ => false,
  }
}

fn result_types(ty: &Type) -> syn::Result<Option<(Type, Type)>> {
  let Type::Path(path) = ty else {
    return Ok(None);
  };

  let Some(segment) = path.path.segments.last() else {
    return Ok(None);
  };

  if segment.ident != "Result" {
    return Ok(None);
  }

  let PathArguments::AngleBracketed(args) = &segment.arguments else {
    return Err(syn::Error::new_spanned(
      ty,
      "`Result` must carry two type arguments",
    ));
  };

  let types: Vec<&Type> = args
    .args
    .iter()
    .filter_map(|arg| match arg {
      GenericArgument::Type(ty) => Some(ty),
      _ => None,
    })
    .collect();

  if types.len() != 2 {
    return Err(syn::Error::new_spanned(
      ty,
      "`Result` must carry two type arguments",
    ));
  }

  Ok(Some((types[0].clone(), types[1].clone())))
}

fn is_status(ty: &Type) -> bool {
  match ty {
    Type::Path(path) => path.path.segments.last().is_some_and(|segment| {
      segment.ident == "Status"
        && matches!(segment.arguments, PathArguments::None)
    }),
    _ => false,
  }
}

fn is_owned_string_or_vec(ty: &Type) -> bool {
  match ty {
    Type::Path(path) => path.path.segments.last().is_some_and(|segment| {
      segment.ident == "String" || segment.ident == "Vec"
    }),
    _ => false,
  }
}

fn is_unit(ty: &Type) -> bool {
  matches!(ty, Type::Tuple(tuple) if tuple.elems.is_empty())
}

fn is_str_ref(ty: &Type) -> bool {
  matches!(ty, Type::Reference(reference) if reference.mutability.is_none() && is_ident(&reference.elem, "str"))
}

fn is_bytes_ref(ty: &Type) -> bool {
  matches!(ty, Type::Reference(reference) if reference.mutability.is_none() && is_u8_slice(&reference.elem))
}

fn is_u8_slice(ty: &Type) -> bool {
  match ty {
    Type::Slice(slice) => is_ident(&slice.elem, "u8"),
    _ => false,
  }
}

fn is_ident(ty: &Type, name: &str) -> bool {
  match ty {
    Type::Path(path) => path.path.is_ident(name),
    _ => false,
  }
}

/// Renders one method for the declaration fingerprint.
///
/// The text is the normalized signature: it covers the name, the receiver,
/// every parameter type and the return type. Whitespace does not matter
/// because the token stream is normalized before it is stringified.
fn method_signature_text(method: &Method) -> String {
  use quote::ToTokens;

  method.sig.to_token_stream().to_string()
}

fn raw_type(ty: &Type) -> TokenStream2 {
  quote!(<#ty as ::abi::Abi>::Raw)
}

fn vtable_field_type(
  ret: &ReturnKind, raw_types: &[TokenStream2],
) -> TokenStream2 {
  match ret {
    ReturnKind::Unit | ReturnKind::Status => quote! {
      unsafe extern "C" fn(
        this: *const ::core::ffi::c_void,
        #(#raw_types),*
      ) -> ::abi::Status
    },
    ReturnKind::Value(ty) => quote! {
      unsafe extern "C" fn(
        this: *const ::core::ffi::c_void,
        #(#raw_types,)*
        out: *mut <#ty as ::abi::Abi>::Raw
      ) -> ::abi::Status
    },
    ReturnKind::Result { ok, err, ok_is_unit } => {
      if *ok_is_unit {
        quote! {
          unsafe extern "C" fn(
            this: *const ::core::ffi::c_void,
            #(#raw_types,)*
            err: *mut <#err as ::abi::Abi>::Raw
          ) -> ::abi::Status
        }
      } else {
        quote! {
          unsafe extern "C" fn(
            this: *const ::core::ffi::c_void,
            #(#raw_types,)*
            out: *mut <#ok as ::abi::Abi>::Raw,
            err: *mut <#err as ::abi::Abi>::Raw
          ) -> ::abi::Status
        }
      }
    },
  }
}

fn trampoline(
  trait_ident: &Ident, trampoline_ident: &Ident, method: &Method,
  raw_decls: &[TokenStream2], conversions: &[TokenStream2],
  call_args: &[&Ident],
) -> TokenStream2 {
  let method_ident = &method.ident;
  let (extra_decl, extra_check) = match &method.ret {
    ReturnKind::Unit | ReturnKind::Status => (quote!(), quote!()),
    ReturnKind::Value(ty) => {
      (quote!(out: *mut <#ty as ::abi::Abi>::Raw,), quote!(|| out.is_null()))
    },
    ReturnKind::Result { ok, err, ok_is_unit } => {
      if *ok_is_unit {
        (quote!(err: *mut <#err as ::abi::Abi>::Raw,), quote!(|| err.is_null()))
      } else {
        (
          quote!(
            out: *mut <#ok as ::abi::Abi>::Raw,
            err: *mut <#err as ::abi::Abi>::Raw,
          ),
          quote!(|| out.is_null() || err.is_null()),
        )
      }
    },
  };

  let body = match &method.ret {
    ReturnKind::Unit => quote! {
      ::core::mem::drop(__service.#method_ident(#(#call_args),*));
      ::abi::Status::Ok
    },
    ReturnKind::Status => quote! {
      __service.#method_ident(#(#call_args),*)
    },
    ReturnKind::Value(ty) => quote! {
      let __value = __service.#method_ident(#(#call_args),*);
      unsafe { out.write(<#ty as ::abi::Abi>::into_raw(__value)) };
      ::abi::Status::Ok
    },
    ReturnKind::Result { ok, err, ok_is_unit } => {
      let ok_pattern = if *ok_is_unit { quote!(_) } else { quote!(__value) };
      let write_ok = if *ok_is_unit {
        quote!()
      } else {
        quote! {
          unsafe { out.write(<#ok as ::abi::Abi>::into_raw(__value)) };
        }
      };

      quote! {
        match __service.#method_ident(#(#call_args),*) {
          ::core::result::Result::Ok(#ok_pattern) => {
            #write_ok
            ::abi::Status::Ok
          },
          ::core::result::Result::Err(__error) => {
            unsafe {
              err.write(<#err as ::abi::Abi>::into_raw(__error))
            };
            ::abi::Status::Failed
          },
        }
      }
    },
  };

  quote! {
    #[allow(non_snake_case)]
    unsafe extern "C" fn #trampoline_ident<T>(
      this: *const ::core::ffi::c_void,
      #(#raw_decls,)*
      #extra_decl
    ) -> ::abi::Status
    where
      T: #trait_ident
        + ::core::marker::Send
        + ::core::marker::Sync
        + 'static,
    {
      if this.is_null() #extra_check {
        return ::abi::Status::Failed;
      }

      let __result = ::std::panic::catch_unwind(
        ::std::panic::AssertUnwindSafe(|| {
          // SAFETY: the registration keeps the service alive.
          let __service = unsafe { &*this.cast::<T>() };

          #(#conversions)*

          #body
        }),
      );

      match __result {
        ::core::result::Result::Ok(__status) => __status,
        ::core::result::Result::Err(_) => ::abi::Status::Panicked,
      }
    }
  }
}

fn client_method(
  method: &Method, client_args: &[TokenStream2],
) -> TokenStream2 {
  let sig = &method.sig;
  let method_ident = &method.ident;

  let body = match &method.ret {
    ReturnKind::Unit => quote! {
      let __status = unsafe {
        ((*self.vtable).#method_ident)(self.this, #(#client_args),*)
      };

      match __status {
        ::abi::Status::Ok => (),
        __other => panic!(
          "provider returned {__other} from `{}`",
          stringify!(#method_ident)
        ),
      }
    },
    ReturnKind::Status => quote! {
      unsafe {
        ((*self.vtable).#method_ident)(self.this, #(#client_args),*)
      }
    },
    ReturnKind::Value(ty) => quote! {
      let mut __out =
        ::core::mem::MaybeUninit::<<#ty as ::abi::Abi>::Raw>::uninit();

      let __status = unsafe {
        ((*self.vtable).#method_ident)(
          self.this,
          #(#client_args,)*
          __out.as_mut_ptr(),
        )
      };

      match __status {
        ::abi::Status::Ok => {
          let __raw = unsafe { __out.assume_init() };
          let __value = unsafe { <#ty as ::abi::Abi>::from_raw(__raw) };
          unsafe {
            <#ty as ::abi::Abi>::release(
              __raw, (*self.vtable).dealloc,
            )
          };
          __value
        },
        __other => panic!(
          "provider returned {__other} from `{}`",
          stringify!(#method_ident)
        ),
      }
    },
    ReturnKind::Result { ok, err, ok_is_unit } => {
      if *ok_is_unit {
        quote! {
          let mut __err =
            ::core::mem::MaybeUninit::<<#err as ::abi::Abi>::Raw>::uninit();

          let __status = unsafe {
            ((*self.vtable).#method_ident)(
              self.this,
              #(#client_args,)*
              __err.as_mut_ptr(),
            )
          };

          match __status {
            ::abi::Status::Ok => ::core::result::Result::Ok(()),
            ::abi::Status::Failed => {
              let __raw = unsafe { __err.assume_init() };
              let __value = unsafe { <#err as ::abi::Abi>::from_raw(__raw) };
              unsafe {
                <#err as ::abi::Abi>::release(
                  __raw, (*self.vtable).dealloc,
                )
              };
              ::core::result::Result::Err(__value)
            },
            __other => panic!(
              "provider returned {__other} from `{}`",
              stringify!(#method_ident)
            ),
          }
        }
      } else {
        quote! {
          let mut __out =
            ::core::mem::MaybeUninit::<<#ok as ::abi::Abi>::Raw>::uninit();
          let mut __err =
            ::core::mem::MaybeUninit::<<#err as ::abi::Abi>::Raw>::uninit();

          let __status = unsafe {
            ((*self.vtable).#method_ident)(
              self.this,
              #(#client_args,)*
              __out.as_mut_ptr(),
              __err.as_mut_ptr(),
            )
          };

          match __status {
            ::abi::Status::Ok => {
              let __raw = unsafe { __out.assume_init() };
              let __value = unsafe { <#ok as ::abi::Abi>::from_raw(__raw) };
              unsafe {
                <#ok as ::abi::Abi>::release(
                  __raw, (*self.vtable).dealloc,
                )
              };
              ::core::result::Result::Ok(__value)
            },
            ::abi::Status::Failed => {
              let __raw = unsafe { __err.assume_init() };
              let __value = unsafe { <#err as ::abi::Abi>::from_raw(__raw) };
              unsafe {
                <#err as ::abi::Abi>::release(
                  __raw, (*self.vtable).dealloc,
                )
              };
              ::core::result::Result::Err(__value)
            },
            __other => panic!(
              "provider returned {__other} from `{}`",
              stringify!(#method_ident)
            ),
          }
        }
      }
    },
  };

  quote! {
    #sig {
      #body
    }
  }
}

#[cfg(test)]
mod tests {
  use super::Args;

  use syn::parse_str;

  #[test]
  fn parses_an_id() {
    let args: Args = parse_str("id = \"courier:test\"").unwrap();
    assert_eq!(args.id, "courier:test");
  }

  #[test]
  fn accepts_a_trailing_comma() {
    let args: Args = parse_str("id = \"courier:test\",").unwrap();
    assert_eq!(args.id, "courier:test");
  }

  #[test]
  fn rejects_a_missing_id() {
    assert!(parse_str::<Args>("").is_err());
  }

  #[test]
  fn rejects_an_empty_id() {
    assert!(parse_str::<Args>("id = \"\"").is_err());
  }

  #[test]
  fn rejects_unknown_arguments() {
    assert!(parse_str::<Args>("name = \"x\"").is_err());
  }
}
