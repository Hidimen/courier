use protocol::{
  Protocol,
  stream::{Context, Input, StreamProtocol},
};

use crate::error::HttpError;

#[derive(Default)]
pub struct HttpProtocol {}

impl HttpProtocol {
  pub fn new() -> Self {
    Self::default()
  }
}

impl Protocol for HttpProtocol {
  const NAME: &'static str = "courier:http";
  type Command = ();
  type Error = HttpError;
}

impl StreamProtocol for HttpProtocol {
  fn step(
    &mut self, ctx: &mut Context<'_, Self::Command>,
    input: Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      Input::Opened => Ok(()),
      Input::Command(()) => Ok(()),
      Input::Timer(_) => Ok(()),
      Input::Closed(_) => Ok(()),
      Input::Data(payload) => {
        todo!()
      },
    }
  }
}
