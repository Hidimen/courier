//! End-to-end tests for the generated VTable, client and registration.

use abi::{InterfaceClient, ServiceRegistration, Status, abi_expose};

#[abi_expose(id = "test.roundtrip")]
pub trait Roundtrip {
  fn add(&self, a: u32, b: u32) -> u64;
  fn greet(&self, name: &str) -> String;
  fn parse(&self, input: &str) -> Result<u32, String>;
  fn check(&self, value: u32) -> Result<(), String>;
  fn notify(&self, msg: &str);
  fn status(&self) -> Status;
  fn maybe(&self, value: u32) -> Option<u32>;
  fn echo(&self, bytes: &[u8]) -> Vec<u8>;
  fn boom(&self) -> u32;
}

struct Service;

impl Roundtrip for Service {
  fn add(&self, a: u32, b: u32) -> u64 {
    u64::from(a) + u64::from(b)
  }

  fn greet(&self, name: &str) -> String {
    format!("hello {name}")
  }

  fn parse(&self, input: &str) -> Result<u32, String> {
    input.parse().map_err(|_| String::from("bad number"))
  }

  fn check(&self, value: u32) -> Result<(), String> {
    if value == 0 { Err(String::from("zero")) } else { Ok(()) }
  }

  fn notify(&self, _msg: &str) {}

  fn status(&self) -> Status {
    Status::Unsupported
  }

  fn maybe(&self, value: u32) -> Option<u32> {
    if value == 0 { None } else { Some(value) }
  }

  fn echo(&self, bytes: &[u8]) -> Vec<u8> {
    bytes.to_vec()
  }

  fn boom(&self) -> u32 {
    panic!("boom");
  }
}

fn client() -> (RoundtripRegistration<Service>, RoundtripClient) {
  let registration = RoundtripRegistration::new(Service);

  // SAFETY: the registration keeps the service and VTable alive.
  let interface = unsafe { registration.interface() };

  // SAFETY: the registration keeps the service and VTable alive.
  let client =
    unsafe { RoundtripClient::from_raw(interface.this(), interface.header()) };

  (registration, client)
}

#[test]
fn scalars_round_trip() {
  let (_registration, client) = client();

  assert_eq!(client.add(2, 3), 5);
  assert_eq!(client.add(u32::MAX, 1), u64::from(u32::MAX) + 1);
}

#[test]
fn borrowed_parameters_and_owned_returns_round_trip() {
  let (_registration, client) = client();

  assert_eq!(client.greet("courier"), "hello courier");
  assert_eq!(client.echo(b"ok"), b"ok".to_vec());
}

#[test]
fn results_round_trip() {
  let (_registration, client) = client();

  assert_eq!(client.parse("42"), Ok(42));
  assert_eq!(client.parse("nope"), Err(String::from("bad number")));

  assert_eq!(client.check(1), Ok(()));
  assert_eq!(client.check(0), Err(String::from("zero")));
}

#[test]
fn units_and_status_round_trip() {
  let (_registration, client) = client();

  client.notify("hello");

  assert_eq!(client.status(), Status::Unsupported);
}

#[test]
fn options_round_trip() {
  let (_registration, client) = client();

  assert_eq!(client.maybe(0), None);
  assert_eq!(client.maybe(7), Some(7));
}

#[test]
fn panics_are_contained_by_the_trampoline() {
  let (_registration, client) = client();

  let result =
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| client.boom()));

  assert!(result.is_err());
}

#[test]
fn the_interface_id_is_the_one_from_the_attribute() {
  assert_eq!(
    <RoundtripClient as InterfaceClient>::ID,
    abi::InterfaceId::from_name("test.roundtrip")
  );
}

#[test]
fn the_signature_covers_the_declaration() {
  let signature = <RoundtripClient as InterfaceClient>::SIGNATURE;

  assert_eq!(signature, ROUNDTRIP_SIGNATURE);

  // The signature is derived from the method list, so it is not a fixed
  // constant that survives an edit.
  assert_ne!(signature, 0);
  assert_ne!(
    signature,
    abi::signature_hash(&[stringify!(Roundtrip), "fn add(&self)"])
  );
}

#[test]
fn a_drifted_header_is_rejected() {
  let registration = RoundtripRegistration::new(Service);

  // SAFETY: the registration keeps the service and VTable alive.
  let interface = unsafe { registration.interface() };
  // SAFETY: the header is live while the registration is alive.
  let header = unsafe { &*interface.header() };

  assert!(abi::check_header(
    header,
    <RoundtripClient as InterfaceClient>::ID,
    <RoundtripClient as InterfaceClient>::SIGNATURE
  ));

  // A provider built from different source reports a different signature, and
  // `resolve` treats that as a failure instead of casting the VTable.
  assert!(!abi::check_header(header, header.id, header.signature ^ 1));
  assert!(!abi::check_header(
    header,
    abi::InterfaceId::from_name("test.other"),
    header.signature
  ));
}
