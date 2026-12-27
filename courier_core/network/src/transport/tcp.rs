use std::{
  fs::File,
  io::{ErrorKind, IoSlice, Result},
  net::{SocketAddr, TcpListener},
  sync::Arc,
  task::{Context, Poll},
};

use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadBuf};

use crate::{
  stream::{ReadHalf, Stream, WriteHalf},
  transport::{StreamTransport, Transport},
};

pub struct TcpTransport(tokio::net::TcpListener);

impl Transport for TcpTransport {
  const NAME: &'static str = "courier:tcp";

  fn bind(addr: SocketAddr) -> Result<Self> {
    /*
      To avoid Tokio panic, set_nonblocking is necessary.
    */
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    Ok(Self(tokio::net::TcpListener::from_std(listener)?))
  }

  #[cfg(not(windows))]
  fn bind_reuse(addr: SocketAddr) -> Result<Self> {
    use socket2::{Domain, Protocol, Socket, Type};

    let socket = Socket::new(
      Domain::for_address(addr),
      Type::STREAM,
      Some(Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    socket.set_reuse_port(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(128)?;

    let std_listener: std::net::TcpListener = socket.into();

    std_listener.set_nonblocking(true)?;

    Ok(Self(tokio::net::TcpListener::from_std(std_listener)?))
  }

  fn set_ttl(&self, ttl: u32) -> Result<()> {
    self.0.set_ttl(ttl)
  }

  fn ttl(&self) -> Result<u32> {
    self.0.ttl()
  }

  fn local_addr(&self) -> Result<SocketAddr> {
    self.0.local_addr()
  }
}

impl StreamTransport for TcpTransport {
  type ReadHalf = TcpReadHalf;
  type WriteHalf = TcpWriteHalf;

  type Stream = TcpStream;

  async fn accept(&self) -> Result<Self::Stream> {
    let (stream, _) = self.0.accept().await?;
    stream.set_nodelay(true)?;

    Ok(TcpStream::new(stream))
  }

  async fn connect(addr: SocketAddr) -> Result<Self::Stream> {
    let stream = tokio::net::TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;

    Ok(TcpStream::new(stream))
  }
}

pub struct TcpStream(tokio::net::TcpStream);

impl TcpStream {
  pub fn new(inner: tokio::net::TcpStream) -> Self {
    Self(inner)
  }
}

impl Stream for TcpStream {
  type ReadHalf = TcpReadHalf;
  type WriteHalf = TcpWriteHalf;

  async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
    self.0.read(buf).await
  }

  async fn read_buf(&mut self, buf: &mut bytes::BytesMut) -> Result<usize> {
    self.0.read_buf(buf).await
  }

  async fn write(&mut self, buf: &[u8]) -> Result<usize> {
    self.0.write(buf).await
  }

  async fn readable(&mut self) -> Result<()> {
    self.0.readable().await
  }

  async fn writable(&mut self) -> Result<()> {
    self.0.writable().await
  }

  async fn flush(&mut self) -> Result<()> {
    self.0.flush().await
  }

  async fn peek(&mut self, buf: &mut [u8]) -> Result<usize> {
    self.0.peek(buf).await
  }

  fn try_read(&self, buf: &mut [u8]) -> Result<usize> {
    self.0.try_read(buf)
  }

  fn try_write(&self, buf: &[u8]) -> Result<usize> {
    self.0.try_write(buf)
  }

  #[cfg(target_os = "linux")]
  fn try_send_file(&self, file: &File, offset: u64, len: u64) -> Result<usize> {
    sendfile(&self.0, file, offset, len)
  }

  fn peer_addr(&self) -> Result<SocketAddr> {
    self.0.peer_addr()
  }

  fn local_addr(&self) -> Result<SocketAddr> {
    self.0.local_addr()
  }

  fn split(self) -> (Self::ReadHalf, Self::WriteHalf) {
    let this = Arc::new(self.0);
    (TcpReadHalf(this.clone()), TcpWriteHalf(this))
  }
}

pub struct TcpReadHalf(Arc<tokio::net::TcpStream>);

impl ReadHalf for TcpReadHalf {
  async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
    loop {
      match self.0.try_read(buf) {
        Ok(n) => return Ok(n),
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
          self.0.readable().await?;
        },
        Err(e) => return Err(e),
      }
    }
  }

  async fn read_buf(&mut self, buf: &mut bytes::BytesMut) -> Result<usize> {
    loop {
      match self.0.try_read_buf(buf) {
        Ok(n) => return Ok(n),
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
          self.0.readable().await?;
        },
        Err(e) => return Err(e),
      }
    }
  }

  async fn peek(&mut self, buf: &mut [u8]) -> Result<usize> {
    self.0.peek(buf).await
  }

  fn poll_peek(
    &mut self, cx: &mut Context<'_>, buf: &mut [u8],
  ) -> Poll<Result<usize>> {
    let mut read_buf = ReadBuf::new(buf);
    self.0.poll_peek(cx, &mut read_buf)
  }

  fn local_addr(&self) -> Result<SocketAddr> {
    self.0.local_addr()
  }

  fn try_read(&self, buf: &mut [u8]) -> Result<usize> {
    self.0.try_read(buf)
  }
}

pub struct TcpWriteHalf(Arc<tokio::net::TcpStream>);

impl WriteHalf for TcpWriteHalf {
  async fn write(&mut self, buf: &[u8]) -> Result<usize> {
    loop {
      match self.0.try_write(buf) {
        Ok(n) => return Ok(n),
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
          self.0.writable().await?;
        },
        Err(e) => return Err(e),
      }
    }
  }

  async fn writable(&mut self) -> Result<()> {
    self.0.writable().await
  }

  fn local_addr(&self) -> Result<SocketAddr> {
    self.0.local_addr()
  }

  fn peer_addr(&self) -> Result<SocketAddr> {
    self.0.peer_addr()
  }

  fn try_write(&self, buf: &[u8]) -> Result<usize> {
    self.0.try_write(buf)
  }

  fn try_write_vectored(&self, bufs: &[IoSlice<'_>]) -> Result<usize> {
    self.0.try_write_vectored(bufs)
  }

  #[cfg(target_os = "linux")]
  fn try_send_file(&self, file: &File, offset: u64, len: u64) -> Result<usize> {
    sendfile(&self.0, file, offset, len)
  }

  async fn flush(&mut self) -> Result<()> {
    Ok(())
  }

  async fn shutdown(&mut self) -> Result<()> {
    socket2::SockRef::from(&*self.0).shutdown(std::net::Shutdown::Write)
  }
}

#[cfg(target_os = "linux")]
fn sendfile(
  stream: &tokio::net::TcpStream, file: &File, offset: u64, len: u64,
) -> Result<usize> {
  use std::os::fd::AsRawFd;

  stream.try_io(tokio::io::Interest::WRITABLE, || {
    let mut off = libc::off_t::try_from(offset)
      .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;

    loop {
      let sent = unsafe {
        libc::sendfile(
          stream.as_raw_fd(),
          file.as_raw_fd(),
          &mut off,
          len as libc::size_t,
        )
      };
      if sent >= 0 {
        return Ok(sent as usize);
      }
      let error = std::io::Error::last_os_error();
      if error.kind() == std::io::ErrorKind::Interrupted {
        continue;
      }
      return Err(error);
    }
  })
}
