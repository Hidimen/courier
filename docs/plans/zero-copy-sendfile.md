# 零拷贝文件发送（sendfile）扩展计划

## 1. 背景

当前框架的流式发送路径全部基于用户态内存：

```text
StreamProtocol::step / poll
  -> Context::write / write_bytes
  -> protocol::stream::Output(Vec<Payload>, budget)
  -> depot::driver::stream::Pending(VecDeque<Payload>, watermarks)
  -> network::stream::WriteHalf::try_write_vectored
  -> TcpWriteHalf(tokio::net::tcp::OwnedWriteHalf)
```

关键事实：

- `protocol::Payload` 只包装 `bytes::Bytes`，没有任何文件来源类型
  （`courier_core/protocol/src/payload.rs:34-222`）。
- `stream::Context` 只提供 `write(&[u8])` / `write_bytes(Payload)`，
  数据进入 `Output` 后受 `OUTPUT_SIZE` 预算限制
  （`courier_core/protocol/src/stream/context.rs:54-97`、
  `courier_core/protocol/src/stream/output.rs:37-74`）。
- `StreamDriver` 用 `WriteHalf::try_write_vectored` 从内存 `Payload` 写 socket
  （`courier_core/depot/src/driver/stream.rs:164-206, 613-647`）。
- `TcpWriteHalf` 包装的 `tokio::net::tcp::OwnedWriteHalf` 是私有字段，
  没有暴露 raw fd；tokio 的 `OwnedWriteHalf` 本身也没有 `AsRawFd`
  （`courier_core/network/src/transport/tcp.rs:169-203`）。
- 仓库中不存在 `sendfile`、`splice`、`copy_file_range`、`mmap` 或
  `libc`/`nix` 依赖；`builtins/http/src/file.rs` 目前为空文件。

目标是在保持现有协议模型、顺序性、背压和单写者语义的前提下，增加
**把文件区间直接交给内核发送（Linux `sendfile`）** 的能力，同时为不支持
`sendfile` 的传输/平台保留安全的拷贝回退路径。

## 2. 目标与非目标

### 目标

1. 在 `network` 层为 `WriteHalf` 增加可选的零拷贝文件发送能力。
2. 在 `protocol` 层为流式协议输出模型增加文件区间输出块，保持纯模型、
   不依赖 OS syscall。
3. 在 `depot` 的流 driver 中把字节块和文件块统一进同一个有序发送队列，
   复用现有预算、水位、背压、close/flush 生命周期。
4. 在 Linux TCP 上用 `sendfile(2)` 实现真正的 fd 级零拷贝发送。
5. 其他平台/传输自动回退到有界内存拷贝，保证功能一致。
6. 以 HTTP 静态文件发送作为第一个真实消费者和验收场景。

### 非目标（本计划不包含）

- UDP/datagram 模型不支持文件发送，保持不动。
- 不实现 `splice(2)`、`copy_file_range(2)`、`mmap` 发送。
- 不在第一阶段实现 macOS/BSD 的 `sendfile` 或 Windows `TransmitFile`；
  这些平台先走回退路径（后续可加独立适配器）。
- 不解决 TLS、HTTP 压缩等本身需要用户态处理的场景（这些场景无法真正零拷贝）。
- 不重构协议模型为异步 `step`；协议仍然通过同步 `step` + `poll` + 命令驱动。

## 3. 设计原则

1. **协议层保持传输无关**：`StreamProtocol` 只声明“我要发送文件区间”，
   不感知 socket fd、`sendfile` 或平台差异。
2. **由传输层决定是否零拷贝**：`WriteHalf` 声明是否支持 `sendfile`；
   协议不查能力，统一调用 `write_file`，driver 自动选零拷贝或回退。
3. **保持单写者与严格 FIFO 顺序**：不允许协议持有并直接写 socket。
   文件块和字节块进入同一个队列，必须先写完前面的块才能发送后面的块。
4. **复用现有预算与背压**：文件区间长度计入 `Output` 预算和 `Pending`
   的 `bytes`/高低水位；不能因为文件很大就一次性把文件塞进内存或绕过背压。
5. **有界内存**：回退路径每次只读取固定上限（如 64 KiB）的数据，不把整个
   文件读入内存。
6. **Unix 能力用 `cfg` 隔离**：`libc` 依赖只在目标平台引入；公共 API 在所有
   平台可编译。

## 4. 目标架构

```text
Protocol
  Context::write_file(FileChunk)
          |
          v
protocol::stream::Output
  parts: Vec<Chunk>   // Chunk::Bytes(Payload) | Chunk::File(FileChunk)
  budget / remaining
          |
          | collect_output -> take_chunks_into
          v
depot::driver::stream::Pending
  queue: VecDeque<Chunk>
          |
          +-- front == Bytes -> 批量 try_write_vectored（最多 16 个连续字节块）
          |
          +-- front == File
                |-- transport supports sendfile
                |     -> WriteHalf::try_send_file(&File, offset, len)
                |        -> TcpWriteHalf -> libc::sendfile(fd, file_fd, &off, len)
                |
                +-- 不支持 / 运行时 Unsupported
                      -> 读取有界区间到 Bytes -> 插回队首 -> 走字节写路径
```

## 5. 分 crate 详细设计

### 5.1 `protocol` crate

#### 5.1.1 新增 `FileChunk`

新增模块 `protocol/src/stream/file.rs`，并在 `protocol/src/stream.rs` 重导出：

```rust
use std::{fs::File, sync::Arc};

/// 一个待发送的文件区间。
#[derive(Clone, Debug)]
pub struct FileChunk {
  file: Arc<File>,
  offset: u64,
  len: u64,
}

impl FileChunk {
  pub fn new(file: Arc<File>, offset: u64, len: u64) -> Self;
  pub fn file(&self) -> &Arc<File>;
  pub fn offset(&self) -> u64;
  pub fn len(&self) -> u64;
  pub fn is_empty(&self) -> bool;

  /// 从区间头部切下 `at` 字节并返回，`self` 保留剩余部分。
  pub fn split_to(&mut self, at: u64) -> Self;

  /// 前移区间头部（用于部分发送后推进）。
  pub fn advance(&mut self, n: u64);
}
```

设计细节：

- `Arc<File>` 让同一文件可被多个范围请求共享，也让队列持有期间文件描述符
  不会提前关闭；`File` 是 `Send + Sync`。
- 使用显式 `offset`，不依赖或修改文件描述符当前游标；后续 `sendfile`
  调用传入 `&mut off_t` 实现相同语义。
- 所有区间操作使用 `checked_add`，禁止 `offset + len` 溢出。
- `len == 0` 视为空块，与空 `Payload` 一致，不入队。
- 长度 `u64` 是文件语义；进入 `Output` 时检查是否超过 `remaining`（`usize`），
  需要 `u64 -> usize` 的 checked 转换/比较，避免 32 位平台溢出。

#### 5.1.2 `Output` 队列模型

把 `Output.parts` 从 `Vec<Payload>` 改为 `Vec<Chunk>`：

```rust
/// 协议产出的一个有序发送块。
#[derive(Clone, Debug)]
pub enum Chunk {
  Bytes(Payload),
  File(FileChunk),
}

impl Chunk {
  pub fn len(&self) -> usize; // FileChunk 已在入队时保证 <= usize::MAX
  pub fn is_empty(&self) -> bool;
}
```

在 `courier_core/protocol/src/stream/output.rs` 中新增：

```rust
impl Output {
  /// 原子写入一个文件区间：完整接受，或超出剩余预算时原样返回。
  pub fn write_file(&mut self, chunk: FileChunk) -> Result<(), FileChunk>;

  /// 取出所有块（用于 driver）。
  pub fn take_chunks(&mut self) -> (Vec<Chunk>, usize);

  /// 原地 drain 到 VecDeque，复用容量（driver 使用）。
  pub fn take_chunks_into(&mut self, dst: &mut VecDeque<Chunk>) -> usize;
}
```

实现要点：

- `write_file` 与 `write_bytes` 保持**完全一致的预算语义**：
  - 空块直接成功且不占预算；
  - `chunk.len() > self.remaining` 时原样返回，不改变 `parts` 和 `remaining`；
  - 接受前先 `flush_copy_buf()`，保证 `write(&[u8])` 写入的 `copy_buf`
    与文件块之间的顺序不变；
  - 接受后 `self.remaining -= len`。
- 现有 `write` / `write_bytes` / `flush_copy_buf` 改为产出 `Chunk::Bytes`。
- 现有 `take_bytes` / `take_bytes_into` 只能表达纯字节输出，建议在 0.1.0-alpha
  阶段替换为 `take_chunks` / `take_chunks_into`，并更新所有内部调用点：
  - `builtins/http/src/proto.rs` 的测试辅助和 `drain_output`；
  - `protocol/src/stream/output.rs` 内部测试；
  - 其他 `take_bytes` 调用点（当前仅上述位置）。
  - 若担心一次性破坏外部用户，可先保留 `take_bytes` 作为仅兼容字节块的
    wrapper，并在文档标明遇到文件块会触发 `debug_assert!`；但长期应迁移到
    chunk API。

#### 5.1.3 `Context` 新增 API

在 `courier_core/protocol/src/stream/context.rs` 增加：

```rust
impl<'a, C> Context<'a, C> {
  /// 写入一个文件区间，若当前输出预算不足则原样返回。
  pub fn write_file(&mut self, chunk: FileChunk) -> Result<(), FileChunk> {
    self.out.write_file(chunk)
  }
}
```

不需要在 `Context` 暴露“是否支持 sendfile”：能力判断和回退完全在 driver 内，
协议只表达意图。这样协议行为在 Linux 和其他平台完全一致，也便于测试。

文档要求遵循 `AGENTS.md` / `docs/comments-style.md`：`FileChunk`、`Chunk`、
`Output::write_file`、`Context::write_file` 都需要一句描述 + `# Examples`，
返回 `Result` 的方法提供 `# Errors`；涉及 panic 的方法提供 `# Panics`。
doc test 可用临时目录创建小文件，避免依赖仓库路径。

### 5.2 `network` crate

#### 5.2.1 `WriteHalf` 能力接口

在 `courier_core/network/src/stream.rs` 的 `WriteHalf` trait 增加带默认实现的
方法，保证现有自定义 `WriteHalf` 实现不破坏编译：

```rust
pub trait WriteHalf: Send + Sync + Sized + 'static {
  // ... existing methods ...

  /// 当前传输是否支持内核级文件发送（如 Linux sendfile）。
  fn supports_send_file(&self) -> bool {
    false
  }

  /// 非阻塞地尝试从 `file` 的 `offset` 发送 `len` 字节到对端。
  ///
  /// 返回 `Ok(n)`：已发送 `n` 字节（`n <= len`）；
  /// `Err(WouldBlock)`：socket 暂不可写，调用方应等待 `writable()`；
  /// `Err(Unsupported)`：当前传输/平台不支持，调用方应回退到拷贝路径。
  fn try_send_file(
    &self, file: &std::fs::File, offset: u64, len: usize,
  ) -> io::Result<usize> {
    let _ = (file, offset, len);
    Err(io::Error::new(
      io::ErrorKind::Unsupported,
      "send_file is not supported by this transport",
    ))
  }
}
```

语义约定：

- 该方法**不修改文件游标**：内部使用显式 offset 调用 `sendfile`；
  调用方负责在 `Ok(n)` 后推进自己的 `FileChunk` offset。
- 返回 `Ok(0)` 且 `len > 0` 表示源文件提前 EOF（文件被截断）；driver 按
  错误处理，避免死循环。
- 返回 `WouldBlock` 的判定兼容 `ErrorKind::WouldBlock`。
- `len` 上限在实现内再按内核限制截断（例如 Linux `sendfile` 单次最大约
  `0x7fff_f000` 字节），调用方无需知道该常量。

#### 5.2.2 `TcpWriteHalf` 保存 raw fd

`OwnedWriteHalf` 不暴露 fd，因此需要在 `TcpStream::split` 时先取 fd：

```rust
pub struct TcpWriteHalf {
  inner: tokio::net::tcp::OwnedWriteHalf,
  #[cfg(target_os = "linux")]
  raw_fd: RawFd,
}
```

在 `courier_core/network/src/transport/tcp.rs`：

```rust
fn split(self) -> (Self::ReadHalf, Self::WriteHalf) {
  #[cfg(target_os = "linux")]
  let raw_fd = {
    use std::os::unix::io::AsRawFd;
    self.0.as_raw_fd()
  };
  let (read, write) = self.0.into_split();
  (
    TcpReadHalf(read),
    TcpWriteHalf {
      inner: write,
      #[cfg(target_os = "linux")]
      raw_fd,
    },
  )
}
```

安全性约束：

- `raw_fd` 的有效性由同结构体内部的 `inner: OwnedWriteHalf` 保证：
  `OwnedWriteHalf` 在 `TcpWriteHalf` 存活期间拥有 socket fd；`Drop` 时先析构
  内部字段/整体释放，不存在 `&self` 方法执行期间 fd 被关闭的情况。
- 不在公开 API 暴露 `raw_fd` / `into_raw_fd`，避免上层绕过 driver 并发写。
- `try_send_file` 的 `unsafe` 调用写清楚 `SAFETY` 注释：fd 有效、文件 fd
  来自借用的 `&File`、`off_t` 指针仅在 syscall 调用期间有效、不保留指针。

#### 5.2.3 Linux `sendfile` 实现

在 `TcpWriteHalf` 的 `impl WriteHalf` 中（仅 `#[cfg(target_os = "linux")]`）：

```rust
fn supports_send_file(&self) -> bool {
  true
}

fn try_send_file(
  &self, file: &std::fs::File, offset: u64, len: usize,
) -> io::Result<usize> {
  use std::os::unix::io::AsRawFd;
  const MAX_SENDFILE: usize = 0x7fff_f000;

  let len = len.min(MAX_SENDFILE);
  if len == 0 {
    return Ok(0);
  }

  loop {
    let mut off = offset as libc::off_t;
    // SAFETY: raw_fd is kept alive by `inner`; file.as_raw_fd() is valid
    // for the borrow; `off` lives for the duration of the call and the
    // kernel does not retain the pointer.
    let n = unsafe {
      libc::sendfile(
        self.raw_fd,
        file.as_raw_fd(),
        &mut off,
        len as libc::size_t,
      )
    };
    if n >= 0 {
      return Ok(n as usize);
    }

    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::Interrupted {
      continue;
    }
    // WouldBlock is mapped naturally to ErrorKind::WouldBlock.
    return Err(err);
  }
}
```

平台策略：

- 第一阶段只在 Linux 启用；macOS/BSD 的 `sendfile` 签名和 flags 不同，
  后续单独实现适配，不阻塞第一阶段。
- Windows 没有 `sendfile`，`supports_send_file` 保持默认 `false`，driver 走
  拷贝回退。
- 调用方（driver）需额外处理 `ErrorKind::Unsupported`、`EINVAL`、
  `ENOSYS`/`EOPNOTSUPP`：将当前连接标记为“禁用 sendfile”并走回退，
  因为某些特殊文件系统（如 procfs 的个别文件）可能不支持 `sendfile`。

依赖调整：

- workspace `Cargo.toml` 增加 `libc = "0.2"`（或仅目标平台依赖）。
- `courier_core/network/Cargo.toml` 增加：
  ```toml
  [target.'cfg(target_os = "linux")'.dependencies]
  libc = { workspace = true }
  ```

### 5.3 `depot` crate：stream driver 改造

涉及 `courier_core/depot/src/driver/stream.rs`。

#### 5.3.1 `Pending` 队列改为混合 chunk

```rust
struct Pending {
  queue: VecDeque<Chunk>,
  bytes: usize,
  low_watermark: usize,
  high_watermark: usize,
  /// 当前连接是否已禁用 sendfile（运行时遇到 Unsupported/EINVAL 等）。
  sendfile_disabled: bool,
}
```

- `Proto::collect_output` 调用 `take_chunks_into(&mut pending.queue)`，
  返回的总字节数继续累加到 `pending.bytes`。
- `bytes` 统计所有未发送字节：`Chunk::Bytes(len)` 与 `Chunk::File(len)` 之和；
  `FileChunk` 进入队列时长度已经受 `Output` 预算约束，转换为 `usize` 安全。
- `refresh_backpressure` 逻辑完全复用，不需要改变水位算法。

#### 5.3.2 写循环同时处理字节块和文件块

改造 `Pending::try_write`（以及 close 使用的 `drain`），统一状态机：

```rust
enum TryWrite {
  Drained,
  WouldBlock,
  /// 队首文件块需要走拷贝回退。
  NeedsCopy,
}
```

`try_write` 循环：

1. 跳过队首空块（防御性）。
2. `front` 是 `Chunk::Bytes`：
   - 只收集**连续的**字节块，最多 16 个 `IoSlice`，一旦遇到 `File` 停止；
   - 调用 `dst.try_write_vectored`；
   - `Ok(0)` 仍按现有逻辑返回 `WriteZero` 错误；
   - `Ok(n)` 从队首消费 `n` 字节（部分写时对前端 `Payload` 做 `split_to`/slice）。
3. `front` 是 `Chunk::File(file_chunk)`：
   - 若 `sendfile_disabled || !dst.supports_send_file()`：返回
     `TryWrite::NeedsCopy`，交给回退逻辑；
   - 否则调用 `dst.try_send_file(file_ref, offset, len)`：
     - `Ok(0)` 且 `len > 0`：返回 `UnexpectedEof` 错误（文件缩短/截断）；
     - `Ok(n)`：推进 `FileChunk` 的 `offset`/`len`，递减 `bytes`，空块弹出，
       继续循环；
     - `Err(WouldBlock)`：返回 `TryWrite::WouldBlock`；
     - `Err(Unsupported)` / `EINVAL` / `ENOSYS` 类错误：设置
       `sendfile_disabled = true`，返回 `TryWrite::NeedsCopy`；
     - 其他错误：返回 `Err`，driver 记录错误并停止连接（与现有写错误一致）。

driver 的 `try_write` / `settle` 调整：

- 传入 `&mut self.io.write`，并在 `write_blocked` 时不继续推进。
- 返回 `NeedsCopy` 时调用异步回退 helper，读一小块、插入队首，再回到
  `try_write`。
- `write_blocked` 的唤醒条件仍依赖 `next_event` 的
  `write.writable(), if can_write`；`Writable` 事件清零 `write_blocked` 后
  在下一个 `tick` 的 `settle` 继续推进。
- `flush` effect 语义保持不变：仍然是对底层 transport 调用
  `io.write.flush()`，不承诺同步阻塞写完；不需要修改 `EffectBuf`。

#### 5.3.3 拷贝回退路径

回退用于非 Linux、非 TCP、或运行时被标记禁用 sendfile 的连接。

流程：

1. 只在队首为 `Chunk::File` 且未处于 `write_blocked` 时触发。
2. 每次最多读取 `FALLBACK_CHUNK_SIZE`（建议 64 KiB，可配置常量，且不超过
   当前 `bytes`/剩余预算意义上的合理值）。
3. 读取必须在异步运行时中执行，避免阻塞 driver 事件循环：
   - 使用 `Arc<File>` 配合 `tokio::task::spawn_blocking`；
   - 读取指定 offset 区间时避免修改共享文件游标：Unix 用
     `std::os::unix::fs::FileExt::read_at`，Windows 用
     `std::os::windows::fs::FileExt::seek_read`；封装成小 helper；
   - 若读取 0 字节且请求长度 > 0，返回 `UnexpectedEof`；
   - 读取错误（权限、IO）返回错误并结束连接，保持与零拷贝写错误一致的
     连接级处理（协议无法单方面撤回已声明 Content-Length 的响应）。
4. 把读到的字节包装为 `Chunk::Bytes(Payload::from(buf))`：
   - 从原 `FileChunk` 前部切掉同样长度（`advance`/`split_to`）；
   - 将新 `Bytes` 块 `push_front` 到 `Pending.queue`；
   - 原 `FileChunk` 若还有剩余，留在其后，保持 FIFO 顺序。
5. 此时 `pending.bytes` 总数不变（文件区间减少多少，字节块增加多少），
   水位和背压状态不需要刷新。
6. 回到 `try_write`，由现有 vectored write 路径把字节写出。

注意点：

- `tokio` 的 `rt` 能力需要支持 `spawn_blocking`；`depot` 的 tokio features
  当前含 `rt-multi-thread`，实现时确认 `spawn_blocking` 可用，必要时显式加
  `rt` feature。
- 第一版可在 `settle` 中 `await` 一次有界读取；由于每次最多 64 KiB 且在
  `write_blocked` 时不会继续读，事件循环不会被整文件拖住。如果后续压测发现
  大文件场景下该 await 影响命令/定时器延迟，可把读取 future 提升为
  `next_event` 的独立 select 分支，或改用 `tokio::fs::File` 的异步读。
- 回退读取只使用 `Arc<File>` 的文件描述符副本，不拥有/关闭协议传入的文件。

#### 5.3.4 close / drain / abort 语义

- `CloseMode::Graceful` / `CloseMode::Half`：现有 `Pending::drain` 需要像
  `try_write` 一样支持混合队列：
  - 字节块走 `try_write_vectored` + `dst.writable().await`；
  - 文件块优先 `try_send_file`，遇 `WouldBlock` 等待 `writable()`；
  - 不支持或运行时错误切换回退，读到有界块后写字节；
  - 全部 drain 后 `flush()` + `shutdown()`。
- `CloseMode::Abort`：`pending.clear()` 同时丢弃所有 `Chunk`，`Arc<File>`
  随队列项析构释放。
- 驱动 shutdown/断连中断任务时，pending 队列被 drop，文件句柄自然释放。
- `Input::Closed` 先于最终响应写入的现有顺序不变：协议在收到 `Closed`
  的 `step` 里仍可调用 `write_file`，随后 driver 在 `settle` 中 drain。

### 5.4 `builtins/http`：第一个消费方与配置问题

`builtins/http/src/file.rs` 目前为空。建议作为独立阶段实现最小静态文件响应：

1. **路径解析与安全**
   - 基于 `config::Config.work_dir` 解析请求路径；
   - 拒绝 `..` 越界、绝对路径注入、符号链接逃逸（规范化后必须位于
     `work_dir` 内）；
   - 用 `config::Config.mime_types` 选择 `Content-Type`。
2. **文件打开（异步）**
   - 协议 `step` 是同步的，不能直接阻塞打开大文件/磁盘；
   - 利用现有 `Context::spawn_command`：`spawn_blocking`/异步打开文件并
     `metadata()` 后，把 `io::Result<(Arc<File>, u64)>` 作为命令送回协议；
   - 需要给 `HttpProtocol` 定义内部 `Command` 枚举（当前是 `()`），并给每个
     响应保留占位槽（`VecDeque<ResponseSlot>`），保证 HTTP pipelining 下
     异步打开完成顺序不会打乱响应顺序；
   - 文件打开失败回 `404`/`403`/`500`。
3. **响应发送**
   - 响应头（`HTTP/1.1 200 OK`、`Content-Length`、`Content-Type` 等）用
     现有 `Payload`/`Chunk::Bytes` 发送；
   - 文件体用 `FileChunk::new(file, 0, len)` 分块写入：`drain_output` 按
     `ctx.remaining_output()` 切出 `min(remaining, max_chunk)` 的
     `FileChunk` 调用 `ctx.write_file`，预算不足时像现有逻辑一样保留待发送；
   - 大文件会在 `poll` 中按 `OUTPUT_SIZE` 预算逐批产出，driver 负责零拷贝
     发送和背压。
4. **配置传递的前置改造**
   当前 `builtin_module_entry(registry, config)` 接收了 `config::Config`，
   但 `HttpProvider::protocol()` 无参数，config 实际未被使用（`builtins/http/src/lib.rs:32-43`）。
   需要二选一：
   - 方案 A（推荐）：把 `extension::builtin::capability::Provider<R>.install`
     从函数指针改为可捕获环境并 `Sync` 的 closure
     （`Box<dyn Fn(&mut R, SocketAddr) -> io::Result<()> + Send + Sync>`），
     并为 `Depot` 增加接收协议工厂的 `run_stream_with<T, P>(addr, make)`
     （`run_stream` 内部复用该接口）；HTTP 注册时在 closure 中捕获解析后的
     `config::Config`，构造带配置的 `HttpProtocol`。
   - 方案 B：暂不改通用 provider，仅把 HTTP 静态文件做成独立示例/后续 PR，
     第一阶段的 sendfile 核心能力先由 protocol/network/driver 测试和一个测试
     用协议覆盖验收。
   无论选哪个，`HttpProvider` 的 `StreamProvider` 简单路径保持兼容，
   echo 等模块不受影响。

## 6. 兼容性与迁移

### 破坏性变更

- `protocol::stream::Output::take_bytes` / `take_bytes_into` 替换为
  `take_chunks` / `take_chunks_into`（或保留兼容 wrapper）。内部调用点：
  `builtins/http/src/proto.rs` 测试、`protocol/src/stream/output.rs` 测试。
- `Provider<R>` 的 `install` 字段类型若改为 closure，需要更新
  `extension` 的文档示例/测试、`depot::provider::stream/datagram` 和
  `waybill` 中的调用（`(pvd.install)(&mut depot, parsed)` 仍可工作，若字段
  是 `Box<dyn Fn...>` 语法不变）。
- `FileChunk` 引入 `std::fs::File`/`Arc` 到 protocol 公共 API，但不引入新 crate
  依赖（std 已有）。

### 非破坏性扩展

- `WriteHalf` 新方法都有默认实现，自定义 `WriteHalf` 不实现也能编译，
  走回退路径。
- `Stream` / `StreamProtocol` / `Payload` 现有 API 不变。
- `EffectBuf` / `flush` / `close` / timer 语义不变。

### 文档与版本

- 更新 `CHANGELOG.md` 记录新增零拷贝文件发送能力与 API 变更。
- 公开 API 按 `AGENTS.md` 要求写完整文档注释与 `# Examples`；
  Linux 专用示例注意 `#[cfg]` 只作用于测试/实现，doc test 应保证在非 Linux
  平台也能编译通过（否则用 `no_run` 或只展示协议无关 API）。
- 若 `Provider` / `Depot::run_stream_with` 变更进入公共 API，同步更新
  `docs` 示例。

## 7. 分阶段实施路线

### Phase 0：基线确认与接口定稿

- 确认 Linux `sendfile` 在目标 kernel 上的行为、`OwnedWriteHalf` 没有
  `AsRawFd` 的现状（已确认）、工作区 rustc/MSRV 支持 `io::ErrorKind::Unsupported`。
- 冻结 `FileChunk` / `Chunk` / `Context::write_file` /
  `WriteHalf::try_send_file` 签名。
- 先写协议层纯数据测试（使用临时文件或 mock `FileChunk` 元数据）。
- 验收：`cargo test -p protocol`。

### Phase 1：protocol 输出模型

- 新增 `stream/file.rs`（`FileChunk`）、`Chunk`，改造 `Output` 为混合队列，
  新增 `write_file`/`take_chunks*`，`Context::write_file`。
- 更新 `builtins/http/src/proto.rs` 测试辅助与 driver 之外所有旧调用点。
- 验收：现有 protocol/http 测试通过；新增预算边界、空文件块、混合顺序、
  `take_chunks_into` 容量复用测试。

### Phase 2：network 零拷贝能力

- `WriteHalf` 增加 `supports_send_file` / `try_send_file` 默认实现。
- `TcpWriteHalf` 保存 Linux `raw_fd` 并实现 `sendfile`；workspace/network
  增加 `libc` 目标依赖。
- 验收：`network` 单测建立 loopback TCP 连接，发送临时文件（含超过
  `MAX_SENDFILE` 的大区间、部分写、offset 推进、`WouldBlock`/EAGAIN 重试）；
  非 Linux 编译检查通过。

### Phase 3：driver 混合队列 + 回退

- `Pending` 改为 `VecDeque<Chunk>`，`collect_output`/`bytes`/水位更新；
- `try_write` / `drain` 支持 Bytes/File 两种块与状态机；
- 实现 `sendfile_disabled` 运行时回退与有界异步拷贝；
- 确保 `settle`、close、flush、abort、shutdown 路径全部覆盖。
- 验收：`depot` 既有测试通过；新增 driver 端到端测试（下面单列）。

### Phase 4：HTTP 静态文件消费者（可与 Phase 1-3 分 PR）

- 实现 `builtins/http/src/file.rs` 与 `HttpProtocol` 的异步打开/响应槽；
- 按 5.4 方案 A 或 B 处理配置传递；
- 验收：HTTP 集成测试（文件响应、头部、404、越界路径、pipelining 顺序）；
  用 `sendfile` 路径发送 > socket 缓冲区的文件时客户端完整收到且内容一致。

### Phase 5：观测、覆盖与后续平台

- 运行 `cargo fmt --all -- --check`、`cargo clippy --all-features`、
  `cargo test`、`cargo test --doc`、`cargo tarpaulin`；
- 补充大文件性能基准对比（sendfile vs 拷贝回退），确认零拷贝分支 CPU
  与拷贝次数表现；
- 后续独立 PR：macOS/BSD sendfile 适配、Windows `TransmitFile` 适配、
  HTTP Range/条件请求/ETag、TLS 场景明确回退策略。

## 8. 边界情况与错误处理清单

| 场景 | 期望行为 |
| --- | --- |
| `len == 0` / 空文件 | 不入队，不占预算，成功返回 |
| 文件区间 > 当前 `remaining` | `write_file` 返回原 `FileChunk`；协议自行切块或留待 `poll` |
| 文件区间 > `OUTPUT_SIZE` | 协议按 `remaining_output()` 切片逐步产出 |
| `offset + len` 溢出 | `FileChunk` 构造/切片使用 checked 运算并返回错误或拒绝 |
| offset 超过文件末尾 / 文件截断 | `try_send_file` 返回 `Ok(0)` 且 `len > 0`，driver 返回 `UnexpectedEof` 并终止连接 |
| socket 写满（EAGAIN/WouldBlock） | 返回 `TryWrite::WouldBlock`，置 `write_blocked`，等待 `writable()`，不忙等 |
| 系统调用被信号打断（EINTR） | `sendfile` 内部重试 |
| 文件系统不支持 sendfile（EINVAL/EOPNOTSUPP/ENOSYS） | 标记连接 `sendfile_disabled = true`，后续文件块走有界拷贝回退，不反复失败 |
| 非 Linux / 非 TCP | `supports_send_file() == false`，直接走回退 |
| 混合写入 `Bytes` + `File` + `Bytes` | 严格按调用顺序发送；`try_write_vectored` 不跨过 File 块批量取 Iovec |
| 回退读取 IO 错误 / 权限错误 | driver 记录错误并停止连接（与现有 write error 一致） |
| `CloseMode::Abort` | 丢弃 pending 队列（含所有文件块），立即关闭 |
| `CloseMode::Graceful` / `Half` | drain 完所有字节块和文件块后再 flush/shutdown |
| 客户端提前断开 | 下一次写文件块时得到 BrokenPipe/ConnectionReset，终止连接并释放文件 |
| 协议/驱动关闭时仍有文件块 | 队列 drop，`Arc<File>` 释放文件描述符 |
| 32 位平台大文件区间 | 入队前 checked 比较/转换，拒绝超出 `usize` 预算的块 |

## 9. 测试与验收计划

### 9.1 单元测试

- `protocol/src/stream/file.rs`：
  - `FileChunk` 构造、`split_to`/`advance`、空块、溢出检查；
- `protocol/src/stream/output.rs`：
  - `write_file` 预算内/超预算返回、空块忽略、与 `write`/`write_bytes` 混合
    顺序、`take_chunks` / `take_chunks_into` 容量复用和 copy_buf flush；
- `network/src/transport/tcp.rs`（Linux）：
  - `supports_send_file() == true`；
  - loopback 连接 + 临时文件，调用 `try_send_file` 多次直到发完，校验接收内容；
  - 目标 offset 与部分长度；零长度返回；截断文件返回 0；非 Linux 走默认
    `Unsupported`（可编译测试）。
- `depot/src/driver/stream.rs`：
  - mock `WriteHalf` 单元测试 `Pending` 混合队列的 WouldBlock、部分发送、
    sendfile 禁用回退、bytes 水位变化；
  - 真实 TCP 端到端：协议用 `write_file` 发送大临时文件，客户端读取一致；
  - 混合 Bytes + File 顺序；Graceful/Half close drain 文件；
  - backpressure：慢读客户端下 pending 达到高水位、停止读取/protocol，避免
    无界内存增长（可用小 `OUTPUT_SIZE` 协议常量放大行为）。

### 9.2 HTTP 集成测试（Phase 4）

- `builtins/http`：
  - GET 静态文件返回正确状态行、`Content-Length`、`Content-Type` 与完整 body；
  - 文件不存在/越界路径返回预期错误响应；
  - 同一连接 pipelined 多个请求时响应顺序正确（包含异步打开文件的情况）；
  - 大于一次输出预算/大于 socket 缓冲区的文件完整发送；
  - 回退路径（如通过 mock 强制禁用 sendfile）结果一致。

### 9.3 必需命令

```bash
cargo fmt --all -- --check
cargo clippy --all-features
cargo test -p protocol
cargo test -p network
cargo test -p depot
cargo test -p http
cargo test --doc
cargo tarpaulin
```

（按 `AGENTS.md`，覆盖率检查 `cargo tarpaulin` 为必需项；新增平台分支如
`#[cfg(target_os = "linux")]` 在没有 Linux 覆盖条件的 CI 上需在对应平台跑。）

## 10. 风险与后续讨论点

1. **raw fd 安全性**：`TcpWriteHalf.raw_fd` 必须始终由内部
   `OwnedWriteHalf` 托管生命周期；任何公开 fd 的 API 都会破坏 driver 单写者
   约束，应明确禁止。
2. **回退路径的异步性**：`spawn_blocking` 读取磁盘文件在极慢磁盘/大文件下
   可能影响单连接事件循环延迟；第一阶段采用有界读取 + 仅未阻塞时读取，
   压测后再决定是否把读取做成 `next_event` 独立 future 分支。
3. **平台差异**：macOS/BSD sendfile 参数和语义不同；Windows 只能
   `TransmitFile` 或拷贝回退；需要 CI 平台验证至少保证编译通过。
4. **HTTP 配置传递范围**：把 `Provider` 改成 closure + `Depot::run_stream_with`
   是比 sendfile 核心更大的公共架构更改，建议拆成独立前置 PR，避免把文件
   发送和依赖注入改造混在一个变更里。
5. **零拷贝的收益边界**：只有在文件内容无需 TLS 加密/压缩、且直接走 TCP
   `sendfile` 时才有效；HTTP Range、缓存、压缩仍需用户态逻辑，文档需要明确
   说明回退条件和性能预期。
