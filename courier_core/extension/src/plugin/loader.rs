use std::{
  marker::PhantomData,
  panic::{AssertUnwindSafe, catch_unwind},
  path::Path,
  sync::Arc,
};

use abi::{
  ABI_VERSION, BytesRef, ENTRY_SYMBOL, PluginEntry, PluginVTable, Status,
};
use libloading::Library;
use marquage::{
  Map,
  data::Value,
  generate::{Generator, generators::CompactGenerator},
};

use crate::{
  plugin::{
    error::LoadError, host::PluginHostState, module::Module,
    router::EventRouter,
  },
  service::ServiceRegistry,
};

/// Runs a call into plugin code with a panic guard.
///
/// A panic that unwinds out of an `extern "C"` function aborts the process, so
/// every host-to-plugin call is wrapped: the panic is turned into a status the
/// caller can report. The guard is also the reason a plugin built with
/// `panic = "abort"` is unusable: nothing can be recovered there.
pub(crate) fn guarded<T>(call: impl FnOnce() -> T, on_panic: T) -> T {
  match catch_unwind(AssertUnwindSafe(call)) {
    Ok(value) => value,
    Err(_) => on_panic,
  }
}

/// Loads one plugin library and hands it to the router.
///
/// The library is validated before anything is called: the entry point must
/// exist, the vtable must match the ABI version and the declaration signature,
/// and the mandatory callbacks must be present. The plugin receives the object
/// in `extensions` whose key matches its reported name, or an empty object
/// when there is none. A plugin that fails its load hook is destroyed before
/// the error is returned, so no instance is leaked.
pub fn load_plugin_module(
  path: &Path, router: &Arc<EventRouter>, services: &Arc<ServiceRegistry>,
  extensions: &Map,
) -> Result<Module, LoadError> {
  let library = unsafe { Library::new(path) }?;

  let entry = unsafe { library.get::<PluginEntry>(ENTRY_SYMBOL) }
    .map_err(|_| LoadError::NoEntry)?;

  // SAFETY: the symbol has the declared signature; the guard contains a panic
  // in the plugin's own code instead of letting it unwind out of the host.
  let vtable = guarded(|| unsafe { entry() }, std::ptr::null());

  if vtable.is_null() {
    return Err(LoadError::InvalidVtable);
  }

  // SAFETY: the pointer is the static vtable the plugin owns for the whole
  // lifetime of the library, which is kept alive by `library`.
  let vtable: PluginVTable = unsafe { *vtable };

  if vtable.abi_version != ABI_VERSION {
    return Err(LoadError::VersionMismatch {
      expected: ABI_VERSION,
      found: vtable.abi_version,
    });
  }

  let expected = abi::plugin_signature();

  if vtable.signature != expected {
    return Err(LoadError::SignatureMismatch {
      expected,
      found: vtable.signature,
    });
  }

  let (Some(info), Some(create), Some(destroy)) =
    (vtable.info, vtable.create, vtable.destroy)
  else {
    return Err(LoadError::InvalidVtable);
  };

  // SAFETY: the table was validated above and the library is still mapped.
  let info = guarded(|| unsafe { info() }, abi::PluginInfo::empty());

  // SAFETY: `info` hands out static views owned by the plugin library.
  let name = unsafe { info.name.as_str() }.to_owned();
  let version = unsafe { info.version.as_str() }.to_owned();
  let description = unsafe { info.description.as_str() }.to_owned();

  if name.is_empty() {
    return Err(LoadError::InvalidVtable);
  }

  let state = PluginHostState::new(&name, Arc::clone(services));
  let host = Box::new(state.host_service());
  let encoded = encode_config(&name, extensions)?;

  // SAFETY: `create` takes the host handle, which outlives the instance
  // because the module owns both boxes, and a borrowed view over `encoded`
  // that stays alive for the duration of the call.
  let instance = guarded(
    || unsafe {
      create(
        (&*host as *const host_abi::HostService).cast(),
        BytesRef::from_slice(encoded.as_bytes()),
      )
    },
    std::ptr::null_mut(),
  );

  if instance.is_null() {
    return Err(LoadError::CreateFailed);
  }

  if let Some(load) = vtable.hooks.load {
    // SAFETY: the instance came from `create` and the plugin is still mapped.
    let status = guarded(|| unsafe { load(instance) }, Status::Panicked);

    if status != Status::Ok {
      // SAFETY: the instance is released exactly once, here, because the
      // module that would own it is never built.
      guarded(|| unsafe { destroy(instance) }, ());

      return Err(LoadError::HookFailed(status));
    }
  }

  let (entry_id, slot) = router.attach(&name, instance, vtable.events);

  Ok(Module {
    name,
    description,
    version,
    vtable,
    instance,
    _state: state,
    _host: host,
    router: Arc::clone(router),
    slot,
    entry_id,
    library: Some(library),
    _not_send: PhantomData,
  })
}

fn encode_config(name: &str, extensions: &Map) -> Result<String, LoadError> {
  let config = match extensions.get(name) {
    Some(Value::Object(config)) => config.clone(),
    Some(_) => {
      return Err(LoadError::InvalidConfiguration { name: name.to_string() });
    },
    None => Map::new(),
  };

  Ok(CompactGenerator::create().generate(config))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn configuration_objects_are_encoded_for_plugins() {
    let extensions = Map::from_iter([(
      "echo".to_string(),
      Value::Object(Map::from_iter([
        (
          "suffix".to_string(),
          Value::QuotedString(
            "quote \" slash \\ newline \n tab \t".to_string(),
          ),
        ),
        ("weird key".to_string(), Value::Boolean(true)),
        ("count".to_string(), Value::UnsignedIntegerNumber(3)),
      ])),
    )]);

    let encoded =
      encode_config("echo", &extensions).expect("configuration is an object");
    let decoded: Value = marquage::from_str(&encoded)
      .expect("the encoded configuration parses back");

    assert_eq!(
      decoded,
      Value::Object(Map::from_iter([
        (
          "suffix".to_string(),
          Value::QuotedString(
            "quote \" slash \\ newline \n tab \t".to_string()
          ),
        ),
        ("weird key".to_string(), Value::Boolean(true)),
        ("count".to_string(), Value::UnsignedIntegerNumber(3)),
      ]))
    );
  }

  #[test]
  fn missing_configuration_encodes_as_an_empty_object() {
    let encoded =
      encode_config("missing", &Map::new()).expect("no configuration is fine");
    let decoded: Map =
      marquage::from_str(&encoded).expect("empty text is an empty object");

    assert!(decoded.is_empty());
  }

  #[test]
  fn non_object_configuration_is_rejected() {
    let extensions = Map::from_iter([(
      "echo".to_string(),
      Value::RawString("loud".to_string()),
    )]);

    assert!(matches!(
      encode_config("echo", &extensions),
      Err(LoadError::InvalidConfiguration { name }) if name == "echo"
    ));
  }
}
