use std::{
  fs::File,
  io::{Error, ErrorKind, IoSlice, Result},
  net::SocketAddr,
  task::{Context, Poll},
};

pub trait Stream: Send + Sync + 'static {
  type ReadHalf: ReadHalf + Send + Sync + 'static;
  type WriteHalf: WriteHalf + Send + Sync + 'static;

  /// Reads data from the stream into `buf`.
  ///
  /// # Returns
  ///
  /// The number of bytes read. `0` indicates the peer has closed the
  /// read half of the stream.
  fn read(
    &mut self, buf: &mut [u8],
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Reads data from the read half into the unfilled capacity of `buf`.
  ///
  /// The bytes are appended to `buf`; implementations must not grow `buf` and
  /// must read into its existing spare capacity only, so callers control the
  /// maximum read size by sizing `buf`. Callers can then split off the new
  /// bytes without copying them again.
  fn read_buf(
    &mut self, buf: &mut bytes::BytesMut,
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Writes data from `buf` to the stream.
  ///
  /// # Returns
  ///
  /// The number of bytes written.
  fn write(&mut self, buf: &[u8])
  -> impl Future<Output = Result<usize>> + Send;

  /// Waits for readable event.
  ///
  /// This method will be yielding until `readable` event comes in.
  fn readable(&mut self) -> impl Future<Output = Result<()>> + Send;

  /// Waits for writable event.
  ///
  /// This method will be yielding until `writable` event comes in.
  fn writable(&mut self) -> impl Future<Output = Result<()>> + Send;

  /// Flushes any buffered writes to the underlying transport.
  fn flush(&mut self) -> impl Future<Output = Result<()>> + Send;

  /// Peeks at data in the stream without consuming it.
  ///
  /// # Returns
  ///
  /// The number of bytes peeked. `0` indicates the peer has closed the
  /// read half.
  fn peek(
    &mut self, buf: &mut [u8],
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Attempts a non-blocking read from the stream.
  ///
  /// # Returns
  /// - `Ok(n)` where `n > 0` — data was read.
  /// - `Ok(0)` — the peer has closed the read half (EOF).
  /// - `Err(ref e)` if `e.kind() == WouldBlock` — stream is open but
  ///   no data is available right now.
  /// - `Err(e)` — a fatal error (connection reset, etc.).
  ///
  /// **Note**: this method may consume data from the stream.
  fn try_read(&self, buf: &mut [u8]) -> Result<usize>;

  /// Attempts a non-blocking write to the stream.
  ///
  /// # Returns
  /// - `Ok(n)` — `n` bytes were written.
  /// - `Err(ref e)` if `e.kind() == WouldBlock` — the write would
  ///   block (stream buffer is full).
  /// - `Err(e)` — a fatal error (broken pipe, etc.).
  fn try_write(&self, buf: &[u8]) -> Result<usize>;

  /// Attempts to send a file without copying data.
  ///
  /// # Returns
  /// - `Ok(n)` — `n` bytes of file were written.
  /// - `Err(e)` if `e.kind() == Unsupported` — not support `sendfile`.
  /// - `Err(e)` — a fatal error (broken pipe, etc.).
  fn try_send_file(&self, file: &File, offset: u64, len: u64) -> Result<usize> {
    let _ = (file, offset, len);
    Err(Error::from(ErrorKind::Unsupported))
  }

  /// Returns the peer address of this stream.
  fn peer_addr(&self) -> Result<SocketAddr>;

  /// Returns the local address of this stream.
  fn local_addr(&self) -> Result<SocketAddr>;

  fn read_exact(
    &mut self, buf: &mut [u8],
  ) -> impl Future<Output = Result<()>> + Send {
    async {
      let mut read_len = 0;
      while read_len < buf.len() {
        let n = self.read(&mut buf[read_len..]).await?;
        if n == 0 {
          return Err(Error::new(ErrorKind::UnexpectedEof, "Unexpected EOF"));
        }

        read_len += n;
      }

      Ok(())
    }
  }

  fn write_all(
    &mut self, mut buf: &[u8],
  ) -> impl Future<Output = Result<()>> + Send {
    async move {
      while !buf.is_empty() {
        let n = self.write(buf).await?;
        if n == 0 {
          return Err(Error::new(ErrorKind::WriteZero, "write returned Ok(0)"));
        }
        buf = &buf[n..];
      }

      Ok(())
    }
  }

  fn split(self) -> (Self::ReadHalf, Self::WriteHalf);
}

pub trait ReadHalf: Send + Sync + Sized + 'static {
  /// Reads data from the read half into `buf`.
  ///
  /// # Returns
  ///
  /// The number of bytes read. `0` means the peer has closed.
  fn read(
    &mut self, buf: &mut [u8],
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Reads data from the read half into the unfilled capacity of `buf`.
  ///
  /// The bytes are appended to `buf`; implementations must not grow `buf` and
  /// must read into its existing spare capacity only, so callers control the
  /// maximum read size by sizing `buf`. Callers can then split off the new
  /// bytes without copying them again.
  fn read_buf(
    &mut self, buf: &mut bytes::BytesMut,
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Returns the local address of this stream.
  fn local_addr(&self) -> Result<SocketAddr>;

  fn read_exact(
    &mut self, buf: &mut [u8],
  ) -> impl Future<Output = Result<()>> + Send {
    async {
      let mut read_len = 0;
      while read_len < buf.len() {
        let n = self.read(&mut buf[read_len..]).await?;
        if n == 0 {
          return Err(Error::new(ErrorKind::UnexpectedEof, "Unexpected EOF"));
        }

        read_len += n;
      }

      Ok(())
    }
  }

  /// Peeks at data without consuming it.
  fn peek(
    &mut self, buf: &mut [u8],
  ) -> impl Future<Output = Result<usize>> + Send;

  /// Attempts to peek at pending data without consuming it, without
  /// yielding.
  ///
  /// Unlike [`peek`](Self::peek), this polls the underlying socket
  /// once and reports readiness through [`Poll`] instead of waiting.
  ///
  /// # Returns
  ///
  /// - `Poll::Ready(Ok(n))` with `n > 0` — `n` bytes were peeked into
  ///   `buf` without being consumed.
  /// - `Poll::Ready(Ok(0))` — the peer has closed the read half (EOF).
  /// - `Poll::Ready(Err(e))` — a fatal error occurred.
  /// - `Poll::Pending` — the stream is open but no data is available
  ///   right now.
  fn poll_peek(
    &mut self, cx: &mut Context<'_>, buf: &mut [u8],
  ) -> Poll<Result<usize>>;

  /// Attempts a non-blocking read from the read half.
  ///
  /// # Returns:
  /// - `Ok(n)` where `n > 0` — data was read.
  /// - `Ok(0)` — the peer has closed (EOF).
  /// - `Err(ref e)` if `e.kind() == WouldBlock` — open but no data
  ///   available right now.
  /// - `Err(e)` — a fatal error.
  fn try_read(&self, buf: &mut [u8]) -> Result<usize>;
}

pub trait WriteHalf: Send + Sync + Sized + 'static {
  /// Writes data from `buf` to the write half of the stream.
  ///
  /// # Returns
  ///
  /// The number of bytes written.
  fn write(&mut self, buf: &[u8])
  -> impl Future<Output = Result<usize>> + Send;

  /// Waits for writable event.
  ///
  /// This method will be yielding until `writable` event comes in.
  fn writable(&mut self) -> impl Future<Output = Result<()>> + Send;

  /// Returns the local address of this stream.
  fn local_addr(&self) -> Result<SocketAddr>;

  /// Returns the peer address of this stream.
  fn peer_addr(&self) -> Result<SocketAddr>;

  /// Attempts a non-blocking write to the write half.
  ///
  /// # Returns
  /// - `Ok(n)` — `n` bytes were written.
  /// - `Err(ref e)` if `e.kind() == WouldBlock` — the write would
  ///   block.
  /// - `Err(e)` — a fatal error (broken pipe, etc.).
  fn try_write(&self, buf: &[u8]) -> Result<usize>;

  /// Attempts to send a file without copying data.
  ///
  /// # Returns
  /// - `Ok(n)` — `n` bytes of file were written.
  /// - `Err(e)` if `e.kind() == Unsupported` — not support `sendfile`.
  /// - `Err(e)` — a fatal error (broken pipe, etc.).
  fn try_send_file(&self, file: &File, offset: u64, len: u64) -> Result<usize> {
    let _ = (file, offset, len);
    Err(Error::from(ErrorKind::Unsupported))
  }

  /// Attempts a non-blocking vectored write to the write half.
  ///
  /// # Returns
  /// Returns immediately with the same error semantics as
  /// [`try_write`](Self::try_write). The default implementation writes the
  /// first non-empty buffer so transports without native gather support stay
  /// correct.
  fn try_write_vectored(&self, bufs: &[IoSlice<'_>]) -> Result<usize> {
    for buf in bufs {
      if !buf.is_empty() {
        return self.try_write(buf);
      }
    }

    Ok(0)
  }

  fn write_all(
    &mut self, mut buf: &[u8],
  ) -> impl Future<Output = Result<()>> + Send {
    async move {
      while !buf.is_empty() {
        let n = self.write(buf).await?;
        if n == 0 {
          return Err(Error::new(ErrorKind::WriteZero, "write returned Ok(0)"));
        }
        buf = &buf[n..];
      }

      Ok(())
    }
  }

  fn flush(&mut self) -> impl Future<Output = Result<()>> + Send;

  fn shutdown(&mut self) -> impl Future<Output = Result<()>> + Send;
}
