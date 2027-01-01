use std::ops::Deref;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u32);

impl Deref for TimerId {
  type Target = u32;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

macro_rules! impl_for_numbers {
  ($($type:ty),*) => {
    $(
      impl From<$type> for TimerId {
        fn from(value: $type) -> Self {
          Self(value as u32)
        }
      }
    )*
  };
}

impl_for_numbers! {
  u8, u16, u32
}
