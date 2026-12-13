# Courier 协议模型 v2 改动方案

- 状态：提案（Proposal）
- 目标版本：0.2.0（当前 `0.1.0-alpha.2`）
- 影响 crate：`protocol`、`depot`、`network`、`builtins/*`、`courier`
- 关联规范：[comments-style.md](./comments-style.md)、[naming-style.md](./naming-style.md)

---

## 1. 文档目的

Courier 的定位是「transport 与 protocol 无关的通用网络服务框架」（见
[README.md](../README.md)）。当前模型足以支撑 echo、HTTP/1.1 这类**被动应答**协议，
但支撑不了三类真实用法：

1. 需要异步副作用的协议（查库、读文件、调上游服务）；
2. 需要主动建立连接的协议（反向代理、隧道、SMTP/DNS 客户端）；
3. 大流量数据路径（零拷贝、批量 syscall）。

本文档给出一次**分阶段、可增量合并**的改造方案。每一节都包含：
**改动位置 → 改动原因 → 改前代码 → 改后代码 → 验收标准**。
第 13 节给出改造后的协议模型总图。

---

## 2. 现状模型

### 2.1 三层职责

| 层 | crate | 职责 |
|---|---|---|
| 传输 | `network` | `Stream` / `ReadHalf` / `WriteHalf` / `Transport`，只做字节搬运 |
| 协议 | `protocol` | 纯数据模型：`Protocol`、`Input`、`Context`、`Output`、`EffectBuf` |
| 驱动 | `depot` | 每连接一个 `select` 事件循环，持有 socket 与缓冲，把事件翻译成 `Input` |

关键设计是：**协议不拥有 I/O，driver 不拥有语义**。这个取舍是本文档要保留的核心。

### 2.2 当前协议模型（代码事实）

```rust
// protocol/src/protocol.rs
pub trait Protocol: Send + Sized + 'static {
  type Command: Send;
  type Error: std::error::Error + Send + Sync + 'static;
  const NAME: &'static str;
}

// protocol/src/stream/protocol.rs
pub trait StreamProtocol: Protocol {
  fn step(&mut self, ctx: &mut Context<'_>, input: Input<Self::Command>)
    -> Result<(), Self::Error>;

  fn poll(&mut self, ctx: &mut Context<'_>, waker: &Waker)
    -> Poll<Result<(), Self::Error>>;
}

// protocol/src/stream/input.rs
pub enum Input<C> {
  Opened,
  Data(Payload),
  Command(C),          // 已定义，但全仓没有任何代码构造它
  Timer(TimerId),
  Closed(CloseReason),
}
```

`Context` 的能力面（[context.rs](../courier_core/protocol/src/stream/context.rs#L14-L75)）：
`now` / `peer` / `write` / `write_bytes` / `flush` / `close` / `pause_read` /
`resume_read` / `arm_timer` / `cancel_timer`。

`Output` 的出口面（[output.rs](../courier_core/protocol/src/stream/output.rs)）：
字节 parts + `EffectBuf`（flush / 读暂停 / 关闭 / 定时器）。

driver 的等待条件（[stream.rs](../courier_core/depot/src/driver/stream.rs#L334-L336)）：

```rust
let can_read = !*input_paused && !*output_blocked && !*read_done;
let can_poll = !*output_blocked && !*closed_delivered && !*protocol_ready;
let can_write = !pending.is_empty();
```

### 2.3 当前模型图

```text
        client socket
             │ bytes
             ▼
   ┌──────────────────────────────────────────┐
   │             StreamDriver                 │
   │                                          │
   │  read ─┐                                 │
   │  poll ─┤   tokio::select!   ┌─ pending   │
   │  timer─┼───────────────────▶│   queue    │
   │  writable                                │
   │  shutdown                                │
   └───────┬──────────────────────▲───────────┘
           │ Input<C>             │ Output + effects
           ▼                      │
   ┌──────────────────────────────────────────┐
   │        Protocol::step / poll             │
   │  同步状态机：无 I/O、无 await、无 socket     │
   └──────────────────────────────────────────┘
```

### 2.4 能力矩阵

| 能力 | 现状 | 结论 |
|---|---|---|
| 被动应答协议（HTTP/1.1） | 支持 | 可用，但有性能上限 |
| keep-alive / 超时 / 优雅关闭 | 支持 | 可用 |
| 异步副作用（DB / 文件 / RPC） | **不支持** | 协议无法被外部事件驱动 |
| 主动连接（代理 / 客户端协议） | **不支持** | `Transport` 只有 `bind` |
| 双向中继 / 半关闭 | **不支持** | 没有 `connect`，`CloseMode` 无 Half |
| 大 body 流式写出 | 脆弱 | 依赖「恰好写满 16 KiB」的隐式契约 |
| 静态文件零拷贝 | 不支持 | 读路径每读必拷贝 |

---

## 3. 问题清单

每条问题给出「现象 / 根因 / 代码位置」，后续阶段与之一一对应。

### Q-1 协议无法被外部事件驱动

- **现象**：任何异步结果都无法回灌到 `step`。
- **根因**：`Input::Command(C)` 在 [input.rs](../courier_core/protocol/src/stream/input.rs#L3-L9)
  中定义，但全仓只有 driver 内部 `feed()`，没有任何一处构造 `Input::Command`，
  也没有任何通道把外部数据送进 driver。
- **影响**：HTTP 动态 handler、DNS 解析、限流器回调全部无法实现。协议只能读内存状态。
- **补充证据**：[depot/src/lib.rs](../courier_core/depot/src/lib.rs#L8-L23) 的模块文档
  描述了 `relay` 管线与「数据流入 pipeline 系统」，但 `pub mod` 列表中并不存在
  `relay` 模块（[lib.rs#L97-L104](../courier_core/depot/src/lib.rs#L97-L104)），
  说明应用层管线是**设计承诺但未实现**。

### Q-2 `protocol_ready` 锁死外部唤醒

- **现象**：协议一旦在 `poll` 中返回 `Ready` 且产出少于 16 KiB，driver 就永远不再
  `poll` 它，直到 socket 或定时器来事件。
- **根因**：[stream.rs#L413-L416](../courier_core/depot/src/driver/stream.rs#L413-L416)
  把 `protocol_ready` 置位，只有 `feed()` 会复位。
- **影响**：即使将来接入了外部事件源，也无法「挂着等」，因为没有新的 socket 事件。
- **注意**：这条不是 bug 而是节能设计，**不应删除**；正确做法是给外部事件一条
  能触发 `feed()` 的路径（见 P1）。

### Q-3 没有出站连接能力

- **根因**：[transport.rs#L8-L30](../courier_core/network/src/transport.rs#L8-L30)
  只有 `bind` / `bind_reuse`，`StreamTransport` 只有 `accept`。
- **影响**：反向代理、CONNECT 隧道、SMTP/DNS 客户端协议全部不可实现。

### Q-4 没有半关闭

- **根因**：[close.rs](../courier_core/protocol/src/stream/close.rs) 只有
  `Graceful` 与 `Abort`；`Graceful` 会 drain 后整体 `shutdown`。
- **影响**：代理在「上游已发完、客户端还要读」的场景下会提前断开。

### Q-5 budget 契约隐式且脆弱

- **现象**：一次 `step` 只能写 16 KiB；超出部分 `write_bytes` 返回 `Err(payload)`，
  `write` 则**静默截断**并返回实际写入长度。
- **根因**：[output.rs#L22](../courier_core/protocol/src/stream/output.rs#L22) 固定
  `DEFAULT_BUDGET = 16 * 1024`；[output.rs#L34-L39](../courier_core/protocol/src/stream/output.rs#L34-L39)
  的 `write` 截断语义没有文档化。
- **影响**：大响应体必须靠「恰好写满 16 KiB」才能继续被 poll，否则静默停摆。
  [echo](../builtins/echo/src/lib.rs#L53-L60) 直接忽略了 `write_bytes` 的错误返回，
  证明该契约对使用者不友好。

### Q-6 读路径每读一次拷贝

- **根因**：[stream.rs#L261-L266](../courier_core/depot/src/driver/stream.rs#L261-L266)
  用 `Payload::from(&self.buf[..n])` 把 64 KiB 缓冲复制进新的 `Bytes`。
- **影响**：小请求场景下每请求一次 alloc + memcpy，是当前最主要的框架固定开销。

### Q-7 写路径每 part 一次 syscall

- **根因**：[Pending::try_write](../courier_core/depot/src/driver/stream.rs#L129-L158)
  对队列中每个 `Payload` 各调一次 `try_write`。
- **影响**：响应头 + 体 + 分块尾 = 多次 syscall，拉低小响应吞吐。

### Q-8 每连接 64 KiB 零初始化缓冲 + 每步两次 `Instant::now`

- **根因**：[stream.rs#L210](../courier_core/depot/src/driver/stream.rs#L206-L212)
  `BytesMut::zeroed(64 * 1024)`；[context.rs#L15-L17](../courier_core/protocol/src/stream/context.rs#L14-L17)
  构造函数里调 `Instant::now()`，而 `Proto::step` 与 `Proto::poll` 每轮各构造一次。
- **影响**：短连接密集时 alloc + memset 明显；时钟调用虽走 vDSO 但属于纯浪费。

### Q-9 枚举无法扩展

- **根因**：`Input`、`CloseMode`、`CloseReason` 都是可穷举枚举，没有 `#[non_exhaustive]`。
- **影响**：本方案 P1/P2 的每一次增变体都会破坏下游编译。

---

## 4. 设计目标与非目标

### 目标

- **G1** 协议仍然是一台**同步**状态机：没有 `async fn step`，没有 runtime 泄漏进
  `protocol`（保持其仅依赖 `bytes`）。
- **G2** 协议可以被**任意异步任务**驱动：命令投递 + 唤醒。
- **G3** 协议可以**发起出站连接**并把连接交棒给框架（隧道/代理）。
- **G4** 数据路径去掉每读一次拷贝与每 part 一次 syscall。
- **G5** 所有新增都是**默认方法或默认常量**，echo 这类既有 builtin 不改语义。

### 非目标

- **N1** 不内置 HTTP/2、QUIC、TLS 终结。
- **N2** 不做 io_uring / 自研 reactor；`network` 保留扩展位。
- **N3** 不为插件 ABI 增加异步（FFI 边界异步是独立工程，G2 已从 builtin 侧解决）。
- **N4** 不在本方案内实现「连接池 + 多请求复用」的完整 Nginx 级反代（见 8.6）。

---

## 5. 总体设计

### 5.1 新增概念

| 概念 | 位置 | 作用 |
|---|---|---|
| `channel::{Sender, Receiver, Event}` | `protocol/src/channel.rs`（新） | 运行无关的有界投递原语，承载 `Command` 与纯唤醒 |
| `Host<C>` | `protocol/src/stream.rs` 中 `pub use` | 协议的「外部输入句柄」，可克隆后交给任意任务 |
| `Input::Wake` | `protocol/src/stream/input.rs` | 不带载荷的唤醒事件 |
| `Context::wants_more` | `protocol/src/stream/context.rs` | 显式声明「我还能写，继续 poll 我」 |
| `Protocol::OUTPUT_BUDGET` | `protocol/src/protocol.rs` | 每协议可配的输出预算 |
| `CloseMode::Half` | `protocol/src/stream/close.rs` | 半关闭（只 shutdown 写端） |
| `Context::upgrade` | `protocol/src/stream/context.rs` | 把连接交棒给框架做双向中继 |
| `Tuning` | `depot/src/provider.rs` | 预算 / 水位 / 读块大小的统一配置 |
| `BufPool` | `depot/src/buffer.rs`（新） | 读缓冲池，配零拷贝交付 |

**为什么通道放在 `protocol` 而不是 `sync`**：`sync` 已经依赖 `tokio`
（[Cargo.toml](../courier_core/sync/Cargo.toml#L10-L12)），若 `protocol` 依赖 `sync`
就会把 tokio 传递性引入协议层，违反 G1。通道只用到 `std::task`，放在 `protocol`
既符合分层（它服务的就是 `Command`），也不新增 crate。

### 5.2 改后模型图（简版）

```text
 external tasks ──send(c)/wake()──┐
                                  ▼
 client socket ──read──▶ ┌──────────────────┐
                         │   StreamDriver   │──pending(vectored)──▶ client
                         │ select 6 路输入  │
                         └───┬──────────▲───┘
                             │Input<C>  │Output+effects
                             ▼          │
                         ┌──────────────────┐
                         │ Protocol::step   │
                         └───┬──────────────┘
                             │ upgrade(addr, preface)
                             ▼
                         ┌──────────────────┐
                         │ Bridge 双向中继  │──▶ upstream
                         └──────────────────┘
```

### 5.3 兼容策略

1. 新增 trait 方法一律带默认实现。
2. 新增常量一律带默认值。
3. 枚举增变体前先加 `#[non_exhaustive]`（P0 先行），并把 echo 的 match 改为带 `_`。
4. `StreamProvider` / `DatagramProvider` 的签名不变，配置走新的默认方法 `tuning()`。

---

## 6. P0：契约加固（无新能力，必须先合入）

### 6.1 改动清单

| 文件 | 改动 | 性质 |
|---|---|---|
| `protocol/src/protocol.rs` | 增加 `const OUTPUT_BUDGET` | 非破坏 |
| `protocol/src/stream/context.rs` | 增加 `at` / `wants_more` / `remaining_budget` | 非破坏 |
| `protocol/src/stream/output.rs` | budget 可配 + `more` 效果 | 非破坏 |
| `protocol/src/stream/effect.rs` | 增加 `wants_more` 效果位 | 非破坏 |
| `protocol/src/stream/input.rs` | `#[non_exhaustive]` | 破坏（需改 echo） |
| `protocol/src/stream/close.rs` | `#[non_exhaustive]` | 破坏（需改 driver） |
| `depot/src/driver/stream.rs` | 单次 `now`、可配 budget、`wants_more` 处理 | 非破坏 |

### 6.2 改动 1：每协议可配输出预算

**为什么改**：16 KiB 是对 UDP 式小报文友好的默认值，但对 HTTP 大响应体太小；
固定常量让协议无法针对自身形态调优（Q-5、Q-8）。

改前（[protocol.rs](../courier_core/protocol/src/protocol.rs#L1-L5)）：

```rust
pub trait Protocol: Send + Sized + 'static {
  type Command: Send;
  type Error: std::error::Error + Send + Sync + 'static;
  const NAME: &'static str;
}
```

改后：

```rust
pub trait Protocol: Send + Sized + 'static {
  type Command: Send;
  type Error: std::error::Error + Send + Sync + 'static;
  const NAME: &'static str;

  /// The maximum number of bytes one `step` or `poll` may write.
  ///
  /// The driver refills the budget after every call. A protocol that streams
  /// large bodies should raise it instead of relying on exact-budget writes.
  ///
  /// # Examples
  ///
  /// ```rust
  /// # use protocol::Protocol;
  /// struct Demo;
  ///
  /// impl Protocol for Demo {
  ///   type Command = ();
  ///   type Error = std::io::Error;
  ///   const NAME: &'static str = "demo";
  ///   const OUTPUT_BUDGET: usize = 64 * 1024;
  /// }
  ///
  /// assert_eq!(Demo::OUTPUT_BUDGET, 65_536);
  /// ```
  const OUTPUT_BUDGET: usize = 16 * 1024;
}
```

### 6.3 改动 2：`Output` 支持运行时预算

**为什么改**：budget 从关联常量来，必须在构造时注入；同时给 `wants_more`
一个存放位置（Q-5）。

改前（[output.rs#L21-L32](../courier_core/protocol/src/stream/output.rs#L21-L32)）：

```rust
pub fn new() -> Self {
  Self {
    parts: Vec::new(),
    copy_buf: BytesMut::new(),
    effects: EffectBuf::new(),
    budget: Self::DEFAULT_BUDGET,
    remaining: Self::DEFAULT_BUDGET,
  }
}
```

改后：

```rust
impl Output {
  pub const DEFAULT_BUDGET: usize = 16 * 1024;

  /// Creates an output buffer with the default budget.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::Output;
  ///
  /// let output = Output::new();
  /// assert_eq!(output.remaining_budget(), Output::DEFAULT_BUDGET);
  /// ```
  pub fn new() -> Self {
    Self::with_budget(Self::DEFAULT_BUDGET)
  }

  /// Creates an output buffer with an explicit per-call budget.
  ///
  /// # Panics
  ///
  /// Panics if `budget` is zero.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::Output;
  ///
  /// let output = Output::with_budget(64 * 1024);
  /// assert_eq!(output.budget(), 64 * 1024);
  /// ```
  pub fn with_budget(budget: usize) -> Self {
    assert!(budget > 0, "output budget must be positive");

    Self {
      parts: Vec::new(),
      copy_buf: BytesMut::new(),
      effects: EffectBuf::new(),
      budget,
      remaining: budget,
    }
  }

  /// Returns the budget of one step or poll.
  pub fn budget(&self) -> usize {
    self.budget
  }

  /// Returns the bytes that may still be written in this call.
  pub fn remaining_budget(&self) -> usize {
    self.remaining
  }

  /// Declares that the protocol still has bytes to produce.
  ///
  /// The driver keeps polling the protocol instead of latching it as
  /// quiescent. Consecutive declarations without progress are capped and
  /// logged, so a protocol cannot spin the driver forever.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::stream::Output;
  ///
  /// let mut output = Output::with_budget(1024);
  /// output.wants_more();
  /// assert!(output.take_more_effect());
  /// ```
  pub fn wants_more(&mut self) {
    self.effects.wants_more();
  }

  pub fn take_more_effect(&mut self) -> bool {
    self.effects.take_more_effect()
  }
}
```

### 6.4 改动 3：`Context` 增加 `at` / `wants_more` / `remaining_budget`

**为什么改**：`now` 每步取一次即可（Q-8）；`wants_more` 与 `remaining_budget`
是 P0 契约的一部分；`write` 的截断语义必须写进文档（Q-5）。

改前（[context.rs#L14-L38](../courier_core/protocol/src/stream/context.rs#L14-L38)）：

```rust
pub fn new(peer: SocketAddr, out: &'a mut Output) -> Self {
  Self { now: Instant::now(), peer, out }
}

pub fn write(&mut self, src: &[u8]) -> usize { self.out.write(src) }
```

改后：

```rust
impl<'a> Context<'a> {
  /// Creates a context anchored at the current instant.
  ///
  /// Prefer [`Context::at`] inside a driver, so one iteration uses exactly one
  /// clock reading.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use std::net::{IpAddr, Ipv4Addr, SocketAddr};
  ///
  /// use protocol::stream::{Context, Output};
  ///
  /// let mut output = Output::new();
  /// let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
  /// let _context = Context::new(peer, &mut output);
  /// ```
  pub fn new(peer: SocketAddr, out: &'a mut Output) -> Self {
    Self::at(Instant::now(), peer, out)
  }

  /// Creates a context anchored at `now`.
  pub fn at(now: Instant, peer: SocketAddr, out: &'a mut Output) -> Self {
    Self { now, peer, out }
  }

  /// Writes bytes into the output, truncating to the remaining budget.
  ///
  /// # Returns
  ///
  /// The number of bytes actually written. A value smaller than `src.len()`
  /// means the budget ran out and the caller must retry later; call
  /// [`Context::remaining_budget`] to size the next chunk.
  pub fn write(&mut self, src: &[u8]) -> usize {
    self.out.write(src)
  }

  /// Returns the bytes that may still be written in this call.
  pub fn remaining_budget(&self) -> usize {
    self.out.remaining_budget()
  }

  /// Declares that more output is pending, so the driver keeps polling.
  pub fn wants_more(&mut self) {
    self.out.wants_more();
  }
}
```

`write_bytes` / `flush` / `close` / `pause_read` / `resume_read` / `arm_timer` /
`cancel_timer` 全部保持原样，仅内部改为委托 `Output`。

### 6.5 改动 4：driver 端消费新效果

**为什么改**：`protocol_ready` 的 latch 必须保留（节能），但要给协议一个显式的
「我还要写」出口，且必须防止自旋（Q-2、Q-5）。

改前（[stream.rs#L405-L416](../courier_core/depot/src/driver/stream.rs#L405-L416)）：

```rust
fn collect_output(&mut self) -> usize {
  let (data, len) = self.proto.output.take_bytes();
  self.pending.push(data, len);
  len
}

fn on_protocol_ready(&mut self) {
  let produced = self.collect_output();
  self.protocol_ready = produced < Output::DEFAULT_BUDGET;
}
```

改后：

```rust
/// Consecutive no-progress resume requests tolerated before latching.
const MAX_STALLED_RESUMES: u32 = 16;

fn collect_output(&mut self) -> usize {
  let (data, len) = self.proto.output.take_bytes();
  self.pending.push(data, len);
  len
}

/// Latches the protocol as quiescent unless it still has bytes to produce.
fn on_protocol_ready(&mut self) {
  let produced = self.collect_output();
  let more = self.proto.output.take_more_effect();

  if more && produced == 0 {
    self.stalled = self.stalled.saturating_add(1);
  } else {
    self.stalled = 0;
  }

  if self.stalled >= MAX_STALLED_RESUMES {
    error!(
      "protocol requested more output {} times without progress",
      self.stalled
    );
    self.protocol_ready = true;
    return;
  }

  let exhausted = produced >= self.proto.output.budget();
  self.protocol_ready = !more && !exhausted;
}
```

`StreamDriver` 增加一个计数字段（初始化 `0`）：

```rust
struct StreamDriver<P: StreamProtocol, S: Stream> {
  // ...
  /// Consecutive `poll` rounds that requested more output but wrote nothing.
  stalled: u32,
}
```

`Proto::new` 与 `Proto::step/poll` 同时改为使用 `P::OUTPUT_BUDGET` 与单次 `now`：

```rust
impl<P: StreamProtocol> Proto<P> {
  fn new(state: P, peer: SocketAddr) -> Self {
    Self {
      peer,
      state,
      output: Output::with_budget(P::OUTPUT_BUDGET),
    }
  }

  fn step(&mut self, now: Instant, input: Input<P::Command>)
    -> Result<(), P::Error> {
    let mut context = Context::at(now, self.peer, &mut self.output);
    self.state.step(&mut context, input)
  }

  fn poll(&mut self, now: Instant, waker: &Waker)
    -> Poll<Result<(), P::Error>> {
    let mut context = Context::at(now, self.peer, &mut self.output);
    self.state.poll(&mut context, waker)
  }
}
```

`tick()` 开头取一次 `let now = Instant::now();`，整轮复用。

### 6.6 改动 5：枚举加 `#[non_exhaustive]`

**为什么改**：P1/P2 必然增变体（Q-9）。先加，避免后续引入二连破坏。

**注意**：本阶段只加属性，**不新增变体**。`Input::Wake` 在 P1 引入（7.4），
`CloseMode::Half` 在 P2 引入（8.2）。

```rust
#[non_exhaustive]
pub enum Input<C> {
  Opened,
  Data(Payload),
  Command(C),
  Timer(TimerId),
  Closed(CloseReason),
}

#[non_exhaustive]
pub enum CloseMode {
  Graceful,
  Abort,
}

#[non_exhaustive]
pub enum CloseReason {
  PeerClose,
  PeerReset,
  LocalClose,
  Timeout,
  TransportError,
}
```

**迁移**：echo 现有 5 个分支的 match 需补 `_ => Ok(())`（见 10.1）。

### 6.7 验收

- `cargo test` 全绿；`cargo test --doc` 覆盖新增示例。
- 新增测试：`mock` 协议每次只写 8 KiB 并调用 `wants_more()`，断言 driver 连续
  poll 直到写完；再新增一个只 `wants_more()` 而零产出的协议，断言告警后 latch。
- `cargo clippy --all-features` 无新告警。

---

## 7. P1：外部输入通道（解锁异步应用）

### 7.1 为什么改

Q-1 与 Q-2 的共同解法：**给 driver 增加一条能产生 `Input` 的非 socket 事件源**。
有了它，协议就能把「解析完的请求」交给后台任务，任务完成后把结果送回协议。

### 7.2 新增 `protocol/src/channel.rs`

**为什么放在 `protocol`**：见 5.1。零依赖，只用 `std::task`。

```rust
//! A bounded, runtime-agnostic channel used to deliver commands to a protocol.
//!
//! The receiver is polled by the driver, so no runtime is required on either
//! side. Sending from another thread or task simply wakes the driver.

use std::{
  collections::VecDeque,
  sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex, MutexGuard,
  },
  task::{Context, Poll, Waker},
};

/// What [`Receiver::poll_recv`] yields.
#[derive(Debug)]
#[non_exhaustive]
pub enum Event<T> {
  /// A command was sent.
  Item(T),
  /// The sender only asked for a wake-up.
  Wake,
  /// Every sender has been dropped.
  Closed,
}

struct State<T> {
  queue: VecDeque<T>,
  wake: bool,
  closed: bool,
  waker: Option<Waker>,
}

struct Inner<T> {
  capacity: usize,
  senders: AtomicUsize,
  state: Mutex<State<T>>,
}

impl<T> Inner<T> {
  fn lock(&self) -> MutexGuard<'_, State<T>> {
    self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  fn notify(&self, waker: Option<Waker>) {
    if let Some(waker) = waker {
      waker.wake();
    }
  }
}

/// The sending half of a command channel.
///
/// Cloning a sender does not duplicate the capacity; the bound is per channel.
pub struct Sender<T> {
  inner: Arc<Inner<T>>,
}

/// The receiving half of a command channel.
pub struct Receiver<T> {
  inner: Arc<Inner<T>>,
}

/// Creates a bounded channel that holds at most `capacity` commands.
///
/// # Panics
///
/// Panics if `capacity` is zero.
///
/// # Examples
///
/// ```rust
/// use protocol::channel::{self, Event};
///
/// let (tx, mut rx) = channel::bounded(4);
/// tx.send(7).unwrap();
///
/// let waker = std::task::Waker::noop();
/// let mut cx = std::task::Context::from_waker(waker);
/// match rx.poll_recv(&mut cx) {
///   std::task::Poll::Ready(Event::Item(7)) => {},
///   _ => panic!("expected the queued command"),
/// }
/// ```
pub fn bounded<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
  assert!(capacity > 0, "channel capacity must be positive");

  let inner = Arc::new(Inner {
    capacity,
    senders: AtomicUsize::new(1),
    state: Mutex::new(State {
      queue: VecDeque::with_capacity(capacity),
      wake: false,
      closed: false,
      waker: None,
    }),
  });

  (Sender { inner: inner.clone() }, Receiver { inner })
}

impl<T> Sender<T> {
  /// Queues `command`, returning it back when the channel is full or closed.
  ///
  /// A full channel is ordinary backpressure, not an error: the protocol
  /// should stop reading (`Context::pause_read`) and retry on the next input.
  ///
  /// # Errors
  ///
  /// Returns the command back when the queue is at capacity.
  ///
  /// # Examples
  ///
  /// ```rust
  /// use protocol::channel;
  ///
  /// let (tx, _rx) = channel::bounded(1);
  /// assert!(tx.send(1).is_ok());
  /// assert_eq!(tx.send(2), Err(2));
  /// ```
  pub fn send(&self, command: T) -> Result<(), T> {
    let waker = {
      let mut state = self.inner.lock();
      if state.closed || state.queue.len() >= self.inner.capacity {
        return Err(command);
      }

      state.queue.push_back(command);
      state.waker.take()
    };

    self.inner.notify(waker);
    Ok(())
  }

  /// Wakes the driver without carrying a command.
  ///
  /// The protocol receives [`Event::Wake`], re-reads its own shared state and
  /// produces output. Multiple calls before the driver runs are coalesced.
  pub fn wake(&self) {
    let waker = {
      let mut state = self.inner.lock();
      if state.closed {
        return;
      }

      state.wake = true;
      state.waker.take()
    };

    self.inner.notify(waker);
  }

  /// Returns `true` when a `send` would fail because the queue is full.
  pub fn is_full(&self) -> bool {
    let state = self.inner.lock();
    state.queue.len() >= self.inner.capacity
  }
}

impl<T> Clone for Sender<T> {
  fn clone(&self) -> Self {
    self.inner.senders.fetch_add(1, Ordering::Relaxed);
    Self { inner: self.inner.clone() }
  }
}

impl<T> Drop for Sender<T> {
  fn drop(&mut self) {
    if self.inner.senders.fetch_sub(1, Ordering::AcqRel) != 1 {
      return;
    }

    let waker = {
      let mut state = self.inner.lock();
      state.closed = true;
      state.waker.take()
    };

    self.inner.notify(waker);
  }
}

impl<T> Receiver<T> {
  /// Polls the next event.
  ///
  /// Returns `Pending` after registering `cx`'s waker.
  pub fn poll_recv(&self, cx: &mut Context<'_>) -> Poll<Event<T>> {
    let mut state = self.inner.lock();

    if let Some(command) = state.queue.pop_front() {
      return Poll::Ready(Event::Item(command));
    }

    if state.wake {
      state.wake = false;
      return Poll::Ready(Event::Wake);
    }

    if state.closed {
      return Poll::Ready(Event::Closed);
    }

    state.waker = Some(cx.waker().clone());
    Poll::Pending
  }
}
```

**设计取舍**：

- `send` 满时**退回**而不是阻塞。阻塞需要跨 runtime 的同步原语，会把
  `protocol` 拖进 `tokio`；退回让协议自己决定降级策略。
- `wake` 会合并，`Item` 不会。因为 `wake` 的语义是「状态可能变了，来看一眼」。
- 单消费者。多消费者会让 `Input::Command` 的投递顺序变得不确定，不符合状态机模型。

### 7.3 `StreamProtocol::attach` 与 `Host`

**为什么改**：协议需要一个 `Send + Sync + Clone` 的句柄才能把活交给别的任务。

```rust
// protocol/src/stream.rs
pub use channel::Sender as Host;

// protocol/src/stream/protocol.rs
pub trait StreamProtocol: Protocol {
  fn step(
    &mut self, ctx: &mut Context<'_>, input: Input<Self::Command>,
  ) -> Result<(), Self::Error>;

  fn poll(
    &mut self, ctx: &mut Context<'_>, waker: &Waker,
  ) -> Poll<Result<(), Self::Error>> {
    let _ = (ctx, waker);
    Poll::Ready(Ok(()))
  }

  /// Binds an external input handle before the first [`Input::Opened`].
  ///
  /// The driver calls this exactly once. A protocol that only reacts to socket
  /// bytes keeps the default implementation.
  ///
  /// # Examples
  ///
  /// ```rust
  /// # use protocol::{Protocol, stream::{Host, Input, StreamProtocol}};
  /// struct Demo {
  ///   host: Option<Host<()>>,
  /// }
  ///
  /// impl Protocol for Demo {
  ///   type Command = ();
  ///   type Error = std::io::Error;
  ///   const NAME: &'static str = "demo";
  /// }
  ///
  /// impl StreamProtocol for Demo {
  ///   fn step(
  ///     &mut self, _: &mut protocol::stream::Context<'_>, _: Input<()>,
  ///   ) -> Result<(), Self::Error> { Ok(()) }
  ///
  ///   fn attach(&mut self, host: Host<Self::Command>) {
  ///     self.host = Some(host);
  ///   }
  /// }
  /// ```
  fn attach(&mut self, host: Host<Self::Command>) {
    let _ = host;
  }

  /// The number of commands the driver-side mailbox can hold.
  const COMMAND_CAPACITY: usize = 32;
}
```

`DatagramProtocol` 同步增加 `attach` 与 `COMMAND_CAPACITY`，两套模型保持一致。

### 7.4 `Input` 增加 `Wake`

```rust
#[non_exhaustive]
pub enum Input<C> {
  Opened,
  Data(Payload),
  Command(C),
  /// The protocol was woken without a payload; re-read its own state.
  Wake,
  Timer(TimerId),
  Closed(CloseReason),
}
```

### 7.5 driver 接线

**为什么这样接**：mailbox 事件走 `feed()`，而 `feed()` 会复位 `protocol_ready`
（[stream.rs#L389-L393](../courier_core/depot/src/driver/stream.rs#L389-L393)），
于是 Q-2 的 latch 无需改动语义就被解开。

改前（[stream.rs#L27-L42](../courier_core/depot/src/driver/stream.rs#L27-L42)）：

```rust
pub async fn drive_stream<P: StreamProtocol, S: Stream>(
  protocol: P, shutdown_handle: ShutdownHandle,
  connection_count: Arc<ActivityTracker>, stream: S,
) {
  // ...
  StreamDriver::new(protocol, peer, stream).run(&shutdown_handle).await;
}
```

改后：

```rust
pub async fn drive_stream<P: StreamProtocol, S: Stream>(
  protocol: P, shutdown_handle: ShutdownHandle,
  connection_count: Arc<ActivityTracker>, stream: S,
) {
  let peer = match stream.peer_addr() {
    Ok(peer) => peer,
    Err(e) => {
      error!("Unable to get peer address: {}", e);
      return;
    },
  };

  let (host, mailbox) = channel::bounded(P::COMMAND_CAPACITY);
  let mut protocol = protocol;
  protocol.attach(host);

  connection_count.acquire();
  StreamDriver::new(protocol, peer, stream, mailbox).run(&shutdown_handle).await;
  connection_count.release();
}
```

`next_event` 增加第六路：

```rust
enum Wake<E> {
  Data(usize),
  Eof,
  Failed(io::Error),
  Timer(TimerId),
  Writable,
  /// A command or a bare wake-up arrived from an external task.
  External(channel::Event<P::Command>),
  Protocol(Result<(), E>),
  Shutdown,
}
```

同时把 `mailbox` 加进 `next_event` 已有的一揽子解构：

```rust
let Self {
  io,
  proto,
  buf,
  pending,
  sleep,
  mailbox,
  input_paused,
  // ...
} = self;
```

```rust
let can_receive = !*output_blocked && !*closed_delivered;

let wake = tokio::select! {
  result = io.read.read(buf), if can_read => match result {
    Ok(0) => Wake::Eof,
    Ok(bytes_read) => Wake::Data(bytes_read),
    Err(e) => Wake::Failed(e),
  },
  event = std::future::poll_fn(|cx| mailbox.poll_recv(cx)), if can_receive => {
    Wake::External(event)
  },
  result = std::future::poll_fn(|cx| proto.poll(now, cx.waker())), if can_poll => {
    Wake::Protocol(result)
  },
  _ = sleep.as_mut(), if due.is_some() && !*closed_delivered => {
    Wake::Timer(due.expect("the timer branch requires a due timer"))
  },
  _ = io.write.writable(), if can_write => Wake::Writable,
  _ = shutdown.wait() => Wake::Shutdown,
};
```

`poll_recv` 需要 `&mut Context`，所以用 `poll_fn` 包一层；`proto.poll` 同理
（原代码已经用 `poll_fn` 包）。`can_receive` 与 `can_read` 对齐，都是
「输出未阻塞且连接仍可读」。

处理分支：

```rust
Wake::External(channel::Event::Item(command)) => {
  self.feed(Input::Command(command))
},
Wake::External(channel::Event::Wake) => self.feed(Input::Wake),
// All senders gone; the protocol keeps its own state, so keep serving.
Wake::External(channel::Event::Closed) => Flow::Continue,
```

### 7.6 `Tuning`：把散落的常量收拢

**为什么改**：mailbox 容量、读块大小、水位、预算现在分散在
[Pending::new](../courier_core/depot/src/driver/stream.rs#L110-L118) 与
[stream.rs#L210](../courier_core/depot/src/driver/stream.rs#L206-L212)，
builtin 无法调整（Q-8）。

```rust
// depot/src/provider.rs
/// Runtime knobs of one served endpoint.
#[derive(Debug, Clone, Copy)]
pub struct Tuning {
  /// Bytes one read may return.
  pub read_chunk: usize,
  /// Pending bytes that stop reading from the peer.
  pub high_watermark: usize,
  /// Pending bytes that resume reading from the peer.
  pub low_watermark: usize,
}

impl Default for Tuning {
  fn default() -> Self {
    Self {
      read_chunk: 64 * 1024,
      high_watermark: 64 * 1024,
      low_watermark: 32 * 1024,
    }
  }
}

pub trait StreamProvider: Sized {
  type Transport: StreamTransport;
  type Protocol: Protocol + StreamProtocol;

  fn protocol() -> Self::Protocol;

  /// Returns the runtime knobs of this provider.
  ///
  /// # Examples
  ///
  /// ```rust,ignore
  /// fn tuning() -> depot::Tuning {
  ///   depot::Tuning { high_watermark: 256 * 1024, ..Default::default() }
  /// }
  /// ```
  fn tuning() -> Tuning {
    Tuning::default()
  }
}
```

`Output` 的预算仍由 `Protocol::OUTPUT_BUDGET` 决定，`Tuning` 只影响驱动侧缓冲，
两者互不覆盖。

### 7.7 echo 的迁移与新增用法

**迁移**（编译期错误驱动）：

```rust
fn step(
  &mut self, ctx: &mut stream::Context<'_>, input: stream::Input<Self::Command>,
) -> Result<(), Self::Error> {
  match input {
    stream::Input::Data(bytes) => {
      // ...
    },
    _ => Ok(()),
  }
}
```

**新增用法**：把慢操作丢给后台任务。

```rust
impl stream::StreamProtocol for ChatProtocol {
  fn attach(&mut self, host: stream::Host<Self::Command>) {
    self.host = Some(host);
  }

  fn step(
    &mut self, ctx: &mut stream::Context<'_>, input: stream::Input<Self::Command>,
  ) -> Result<(), Self::Error> {
    match input {
      stream::Input::Data(bytes) => {
        let Some(request) = self.parse(bytes) else { return Ok(()) };

        if let Some(host) = self.host.clone() {
          tokio::spawn(async move {
            // Any async work: database, file, upstream call.
            let response = lookup(request).await;
            let _ = host.send(Self::Command::Ready(response));
          });
        }

        // Stop reading until the reply is queued.
        ctx.pause_read();
        Ok(())
      },
      stream::Input::Command(Self::Command::Ready(response)) => {
        ctx.resume_read();
        ctx.write_bytes(Payload::from(response)).ok();
        Ok(())
      },
      _ => Ok(()),
    }
  }
}
```

### 7.8 验收

- `#[tokio::test]`：spawn 一个 50 ms 后 `send` 的任务，断言协议在没有 socket 输入时
  被唤醒、`resume_read` 生效、响应写出。
- 满队列测试：`capacity = 1` 时第二次 `send` 返回 `Err(value)`，协议走 `pause_read`。
- `Sender::drop` 只投递一次 `Event::Closed`。
- 基准：mailbox 空转不得引入额外唤醒（`poll_recv` 返回 `Pending` 后 driver 正常阻塞）。

---

## 8. P2：链路能力（代理与客户端协议）

### 8.1 `StreamTransport::connect`

**为什么改**：Q-3。没有出站连接就没有代理。

改前（[transport.rs#L23-L30](../courier_core/network/src/transport.rs#L23-L30)）：

```rust
pub trait StreamTransport: Transport {
  type ReadHalf: ReadHalf + 'static;
  type WriteHalf: WriteHalf + 'static;
  type Stream: Stream<ReadHalf = Self::ReadHalf, WriteHalf = Self::WriteHalf>
    + 'static;

  fn accept(&self) -> impl Future<Output = Result<Self::Stream>> + Send;
}
```

改后：

```rust
pub trait StreamTransport: Transport {
  type ReadHalf: ReadHalf + 'static;
  type WriteHalf: WriteHalf + 'static;
  type Stream: Stream<ReadHalf = Self::ReadHalf, WriteHalf = Self::WriteHalf>
    + 'static;

  fn accept(&self) -> impl Future<Output = Result<Self::Stream>> + Send;

  /// Opens an outbound stream to `addr`.
  ///
  /// # Errors
  ///
  /// Returns an I/O error when the connection cannot be established.
  fn connect(
    addr: SocketAddr,
  ) -> impl Future<Output = Result<Self::Stream>> + Send;
}
```

`TcpTransport` 的实现：

```rust
impl StreamTransport for TcpTransport {
  // ...

  async fn connect(addr: SocketAddr) -> Result<Self::Stream> {
    let stream = tokio::net::TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;

    Ok(TcpStream::new(stream))
  }
}
```

### 8.2 `CloseMode::Half`

**为什么改**：Q-4。代理必须能「上游关了，客户端还没读完」。

```rust
/// How the driver tears the connection down.
#[non_exhaustive]
pub enum CloseMode {
  /// Drain pending bytes, then shut the write half down and stop.
  Graceful,
  /// Shut one direction down and keep the other alive.
  Half(Shutdown),
  /// Drop everything immediately.
  Abort,
}

/// Which direction a half-close applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
  /// Stop writing; keep reading.
  Write,
  /// Stop reading; keep writing.
  Read,
}
```

**效果合并规则必须同步修改**。现在 `EffectBuf::close`
（[effect.rs#L41-L52](../courier_core/protocol/src/stream/effect.rs#L41-L52)）
只处理 `Abort` 与 `Graceful`；加入 `Half` 后按「Abort > Graceful > Half」合并：

```rust
pub fn close(&mut self, mode: CloseMode) {
  self.close = Some(match (self.close, mode) {
    (Some(CloseMode::Abort), _) | (_, CloseMode::Abort) => CloseMode::Abort,
    (Some(CloseMode::Graceful), _) | (_, CloseMode::Graceful) => {
      CloseMode::Graceful
    },
    // Two different half-closes mean both directions: escalate.
    (Some(CloseMode::Half(a)), CloseMode::Half(b)) if a != b => {
      CloseMode::Graceful
    },
    (Some(CloseMode::Half(a)), _) | (_, CloseMode::Half(a)) => {
      CloseMode::Half(a)
    },
  });
}
```

driver 侧（在 `settle` 中、`try_write` 之后）：

```rust
Some(CloseMode::Half(Shutdown::Write)) => {
  if !self.half_closed {
    self.half_closed = true;
    if let Err(e) = self.io.write.shutdown().await {
      error!("Unable to shut the write half down: {}", e);
    }
  }

  Flow::Continue
},
Some(CloseMode::Half(Shutdown::Read)) => {
  self.input_paused = true;
  Flow::Continue
},
```

**语义细节**：`Half(Write)` 之后协议仍会收到 `Input::Data`，只是自己的输出被丢弃
（`write`/`write_bytes` 返回错误）。这必须写进 trait 文档。

### 8.3 `Context::upgrade`

**为什么改**：反向代理真正需要的是「交棒」——协议解析完请求头后，把连接剩下的
双向流量交给框架处理，自己退出。

```rust
/// Hands the connection over to the framework for bidirectional relaying.
///
/// Pending output is flushed to the peer first, then `preface` is written to
/// the upstream connection and both sockets are pumped until either side
/// closes. After this call the protocol receives no further input.
///
/// # Examples
///
/// ```rust,ignore
/// // CONNECT tunnel: answer, then relay whatever follows.
/// ctx.write_bytes(Payload::from_static(b"HTTP/1.1 200 OK\r\n\r\n")).ok();
/// ctx.upgrade(upstream, Payload::new());
/// ```
pub fn upgrade(&mut self, upstream: SocketAddr, preface: Payload) {
  self.out.upgrade(upstream, preface);
}
```

`EffectBuf` 增加一个 `upgrade: Option<(SocketAddr, Payload)>` 槽位，`take_upgrade_effect()`
取出。driver 在 `settle` 末尾处理：

```rust
if let Some((addr, preface)) = self.proto.output.take_upgrade_effect() {
  if self.pending.drain(&mut self.io.write).await.is_err() {
    return Flow::Stop;
  }

  self.bridge(addr, preface).await;
  return Flow::Stop;
}
```

**先决条件：driver 的泛型参数要换。** 现在 `StreamDriver<P: StreamProtocol, S: Stream>`
只认识 `Stream`，拿不到 `connect`。把它改为以传输类型为参数（crate 内部改动，
对外只影响 `Depot::run_stream` 的调用点）：

```rust
pub async fn drive_stream<P: StreamProtocol, T: StreamTransport>(
  protocol: P, shutdown_handle: ShutdownHandle,
  connection_count: Arc<ActivityTracker>, stream: T::Stream,
) {
  // ...
}

struct StreamDriver<P: StreamProtocol, T: StreamTransport> {
  io: Io<T::Stream>,
  // ...
}
```

```rust
impl<P: StreamProtocol, T: StreamTransport> StreamDriver<P, T> {
  async fn bridge(mut self, addr: SocketAddr, preface: Payload)
    -> io::Result<()> {
    let upstream = T::connect(addr).await?;

    crate::bridge::bridge(
      (self.io.read, self.io.write),
      upstream,
      preface,
      self.tuning,
    )
    .await
  }
}
```

### 8.4 `depot/src/bridge.rs`

**为什么需要**：`upgrade` 的核心是双向中继，必须有独立实现；它不能塞进
`StreamDriver`，因为后者假设只有一个 socket。

```rust
//! Bidirectional relay between the accepted stream and an upstream stream.
//!
//! Both directions keep their own pending queue and watermarks, so a slow
//! upstream cannot stall the response path and vice versa. Half-close is
//! propagated only after the opposite queue drained.

use std::{collections::VecDeque, io, net::SocketAddr};

use bytes::BytesMut;
use network::stream::{ReadHalf, Stream, WriteHalf};
use protocol::Payload;

use crate::provider::Tuning;

struct Pipe {
  queue: VecDeque<Payload>,
  bytes: usize,
  high: usize,
  low: usize,
  blocked: bool,
}

impl Pipe {
  fn new(tuning: Tuning) -> Self {
    Self {
      queue: VecDeque::new(),
      bytes: 0,
      high: tuning.high_watermark,
      low: tuning.low_watermark,
      blocked: false,
    }
  }

  fn push(&mut self, payload: Payload) {
    self.bytes += payload.len();
    self.queue.push_back(payload);
    self.blocked = self.bytes >= self.high;
  }

  fn is_empty(&self) -> bool {
    self.bytes == 0
  }

  /// Writes queued payloads with one `writev` per batch.
  fn try_write<W: WriteHalf>(&mut self, dst: &mut W) -> io::Result<()> {
    // `write_batch` is the extracted body of `Pending::try_write`, see 9.4.
    crate::driver::write_batch(&mut self.queue, &mut self.bytes, dst)?;

    if self.bytes <= self.low {
      self.blocked = false;
    }

    Ok(())
  }
}

pub(crate) async fn bridge<S: Stream>(
  client: (S::ReadHalf, S::WriteHalf), upstream: S, preface: Payload,
  tuning: Tuning,
) -> io::Result<()> {
  let (mut cl_r, mut cl_w) = client;
  let (mut up_r, mut up_w) = upstream.split();

  let mut to_up = Pipe::new(tuning);
  let mut to_cl = Pipe::new(tuning);

  if !preface.is_empty() {
    to_up.push(preface);
  }

  to_up.try_write(&mut up_w)?;

  let mut cl_buf = BytesMut::zeroed(tuning.read_chunk);
  let mut up_buf = BytesMut::zeroed(tuning.read_chunk);
  let mut cl_eof = false;
  let mut up_eof = false;
  let mut up_shut = false;
  let mut cl_shut = false;

  loop {
    if cl_eof && up_eof && to_up.is_empty() && to_cl.is_empty() {
      return Ok(());
    }

    let can_read_cl = !cl_eof && !to_up.blocked;
    let can_read_up = !up_eof && !to_cl.blocked;

    tokio::select! {
      result = cl_r.read(&mut cl_buf), if can_read_cl => {
        let n = result?;
        if n == 0 {
          cl_eof = true;
        } else {
          to_up.push(Payload::from(&cl_buf[..n]));
        }
      },
      result = up_r.read(&mut up_buf), if can_read_up => {
        let n = result?;
        if n == 0 {
          up_eof = true;
        } else {
          to_cl.push(Payload::from(&up_buf[..n]));
        }
      },
      _ = up_w.writable(), if !to_up.is_empty() => {
        to_up.try_write(&mut up_w)?;
      },
      _ = cl_w.writable(), if !to_cl.is_empty() => {
        to_cl.try_write(&mut cl_w)?;
      },
    }

    // Propagate EOF only once the pipe towards the other side is drained.
    if cl_eof && to_up.is_empty() && !up_shut {
      up_w.shutdown().await?;
      up_shut = true;
    }

    if up_eof && to_cl.is_empty() && !cl_shut {
      cl_w.shutdown().await?;
      cl_shut = true;
    }

    // Both directions are done; nothing can make progress any more.
    if cl_eof && up_eof && to_up.is_empty() && to_cl.is_empty() {
      return Ok(());
    }
  }
}
```

**注意**：本节代码依赖 9.1 的 `ReadHalf::read_buf`。若 P3 尚未落地，把
`read` + `Payload::from(&buf[..n])` 保留即可，功能等价、只是多一次拷贝。

### 8.5 隧道时序

```text
client            driver/protocol            upstream
  │ CONNECT a.b:443 │
  ├────────────────▶│
  │                 │ step(Data) → 解析请求头
  │                 │ ctx.write_bytes(200 OK)
  │                 │ ctx.upgrade(a.b:443, preface)
  │  200 OK         │
  │◀────────────────┤ drain pending
  │                 ├──── connect ────────────▶│
  │                 ├──── preface ────────────▶│
  │  raw bytes      │                          │
  ├────────────────▶│ bridge (双向中继)        ├────────▶
  │◀────────────────┼──────────────────────────┤
  │   EOF           │                          │
  ├────────────────▶│ half-close → upstream    ├────────▶
```

### 8.6 P2b（可选）：单 driver 多端点

只有当需要「上游连接池 + 多请求复用」时才做。**本方案不实现，仅固定 API 形状**。

```rust
/// Identifies one secondary connection owned by a protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkId(pub u32);

impl Context<'_> {
  pub fn open(&mut self, addr: SocketAddr) -> LinkId;
  pub fn write_to(&mut self, id: LinkId, bytes: Payload) -> Result<(), Payload>;
  pub fn close_link(&mut self, id: LinkId, mode: CloseMode);
  pub fn pause_link(&mut self, id: LinkId, paused: bool);
}

pub enum Input<C> {
  // ...
  Peer { id: LinkId, event: LinkEvent },
}

#[non_exhaustive]
pub enum LinkEvent {
  Opened,
  Data(Payload),
  Closed(CloseReason),
}
```

驱动侧需要三样新结构：`Slab<Link>`、每 link 独立 `Pending` 与水位、
`FuturesUnordered` 做动态 select。复杂度约为 P2a 的三倍，且会让
「一个连接一个状态机」的调试模型失效。**建议在 P2a + P1 稳定运行一个版本后再单独提案。**

### 8.7 验收

- 内存 `Stream`（`tokio::io::duplex` 包装）做端到端隧道测试：
  - 客户端半关闭后上游仍能继续发数据；
  - 上游 EOF 后客户端仍能读到已缓冲数据；
  - 上游慢时客户端读取会被 `to_up.blocked` 抑制，反向亦然。
- 代理 builtin 能通过 `curl --proxy` 访问一个本地 echo 服务。

---

## 9. P3：数据路径

### 9.1 `ReadHalf::read_buf`

**为什么改**：Q-6。当前 driver 只能读进 `&mut [u8]`，再整体复制成 `Payload`。
把缓冲的所有权交给调用方，才能 `split_to().freeze()` 零拷贝交付。

改前（[stream.rs#L111-L140](../courier_core/network/src/stream.rs#L111-L140) 摘要）：

```rust
pub trait ReadHalf: Send + Sync + Sized + 'static {
  fn read(&mut self, buf: &mut [u8])
    -> impl Future<Output = Result<usize>> + Send;
  // ...
}
```

改后（新增，其余不变）：

```rust
use bytes::BytesMut;

pub trait ReadHalf: Send + Sync + Sized + 'static {
  /// Reads into the spare capacity of `buf`, growing it when needed.
  ///
  /// # Returns
  ///
  /// The number of bytes appended. `0` means the peer closed the read half.
  fn read_buf(
    &mut self, buf: &mut BytesMut,
  ) -> impl Future<Output = Result<usize>> + Send;

  // `read`, `peek`, `poll_peek`, `try_read`, `local_addr` unchanged.
}
```

`TcpReadHalf` 实现：

```rust
impl ReadHalf for TcpReadHalf {
  async fn read_buf(&mut self, buf: &mut BytesMut) -> Result<usize> {
    use tokio::io::AsyncReadExt;

    self.0.read_buf(buf).await
  }

  // ...
}
```

### 9.2 `depot/src/buffer.rs`

**为什么改**：Q-8。每连接 64 KiB 零初始化缓冲在短连接场景是纯浪费。

```rust
//! A tiny chunk pool shared by every connection of a depot.

use std::sync::{Arc, Mutex};

use bytes::BytesMut;

/// Recycles read chunks between connections.
///
/// The pool is best-effort: a chunk that does not have at least
/// `LOW_WATERMARK` spare capacity is dropped instead of reused.
pub struct BufferPool {
  chunk: usize,
  spare: Mutex<Vec<BytesMut>>,
  limit: usize,
}

impl BufferPool {
  /// The smallest spare capacity worth recycling.
  pub const LOW_WATERMARK: usize = 8 * 1024;

  /// Creates a pool that recycles at most `limit` chunks of `chunk` bytes.
  pub fn new(chunk: usize, limit: usize) -> Arc<Self> {
    Arc::new(Self {
      chunk,
      spare: Mutex::new(Vec::with_capacity(limit)),
      limit,
    })
  }

  /// Takes a zero-length chunk with `chunk` bytes of capacity.
  pub fn take(&self) -> BytesMut {
    if let Ok(mut spare) = self.spare.lock() {
      if let Some(buf) = spare.pop() {
        return buf;
      }
    }

    BytesMut::with_capacity(self.chunk)
  }

  /// Returns a chunk to the pool.
  pub fn give(&self, buf: BytesMut) {
    if buf.capacity() < Self::LOW_WATERMARK {
      return;
    }

    if let Ok(mut spare) = self.spare.lock() {
      if spare.len() < self.limit {
        spare.push(buf);
      }
    }
  }
}
```

**注意**：`BytesMut::with_capacity` 不写零，比 `zeroed` 便宜；`read_buf` 只写实际
读取的前缀，安全性由 `BytesMut` 的长度管理保证。

### 9.3 driver 读路径改写

**为什么改**：Q-6 的主体。

改前（[stream.rs#L261-L266](../courier_core/depot/src/driver/stream.rs#L261-L266)）：

```rust
Wake::Data(bytes_read) => {
  // `buf` is reused across iterations, so the bytes are copied out
  // instead of split off (splitting would shrink the buffer until it
  // is empty and reads look like EOF).
  let data = Payload::from(&self.buf[..bytes_read]);
  self.feed(Input::Data(data))
},
```

改后：

```rust
Wake::Data(bytes_read) => {
  // Zero copy: the read chunk becomes the payload, and the driver takes a
  // fresh chunk from the pool for the next read.
  let head = self.buf.split_to(bytes_read);
  let data = Payload::from(head.freeze());
  self.pool.give(std::mem::replace(&mut self.buf, self.pool.take()));

  self.feed(Input::Data(data))
},
```

配套改动：

```rust
struct StreamDriver<P, S> {
  // ...
  buf: BytesMut,
  pool: Arc<BufferPool>,
  tuning: Tuning,
}
```

`StreamDriver::new` 用 `pool.take()` 初始化 `buf`。

**为什么不会「越读越短」**：旧代码的注释担心 `split_to` 会不断蚕食缓冲；改成每次
从池里换一块新 `BytesMut` 后，`buf` 的容量恒定，旧问题消失。

### 9.4 `WriteHalf::try_write_vectored` 与 `Pending` 改写

**为什么改**：Q-7。响应头 + 体 + 分块尾应当是**一次** `writev`。

```rust
use std::io::IoSlice;

pub trait WriteHalf: Send + Sync + Sized + 'static {
  /// Attempts a non-blocking vectored write.
  ///
  /// The default implementation writes the first non-empty slice, so a
  /// transport that cannot batch still works.
  fn try_write_vectored(&self, bufs: &[IoSlice<'_>]) -> Result<usize> {
    let Some(first) = bufs.iter().find(|buf| !buf.is_empty()) else {
      return Ok(0);
    };

    self.try_write(first)
  }

  // ...
}
```

`TcpWriteHalf` 覆盖为 `self.0.try_write_vectored(bufs)`。

`Pending` 改后：

```rust
/// Upper bound of a single batched write.
const MAX_IOV: usize = 64;

impl Pending {
  fn try_write<W: WriteHalf>(&mut self, dst: &mut W) -> io::Result<()> {
    loop {
      while self.queue.front().is_some_and(Payload::is_empty) {
        self.queue.pop_front();
      }

      if self.queue.is_empty() {
        return Ok(());
      }

      let mut bufs: [IoSlice<'_>; MAX_IOV] =
        std::array::from_fn(|_| IoSlice::new(&[]));
      let mut count = 0;

      for part in &self.queue {
        if count == MAX_IOV {
          break;
        }

        if part.is_empty() {
          continue;
        }

        bufs[count] = IoSlice::new(part);
        count += 1;
      }

      match dst.try_write_vectored(&bufs[..count]) {
        Ok(0) => {
          return Err(io::Error::new(
            ErrorKind::WriteZero,
            "try_write_vectored returned 0",
          ));
        },
        Ok(n) => self.advance(n),
        Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
        Err(e) => return Err(e),
      }
    }
  }

  /// Consumes `n` already-written bytes from the front of the queue.
  fn advance(&mut self, mut n: usize) {
    while n > 0 {
      let front = self.queue.front_mut().expect("advance beyond queued bytes");

      if front.len() <= n {
        n -= front.len();
        self.bytes -= front.len();
        self.queue.pop_front();
      } else {
        *front = front.slice(n..);
        self.bytes -= n;
        n = 0;
      }
    }
  }
}
```

**抽成公共函数**：`try_write` 的循环体与 `bridge::Pipe` 完全一致，落地时抽成
`driver::write_batch(queue: &mut VecDeque<Payload>, bytes: &mut usize, dst: &mut W)`，
由 `Pending::try_write`（8.4 中的 `Pipe::try_write` 也调用它）复用，避免两处
`advance` 逻辑漂移。

**边界用例**（必须有单测）：

- `count == 0`：队列里只剩空 part，应直接返回 `Ok(())` 而不是调用 `writev`。
- `n` 落在第 1 个 iov 中间：`advance` 只切分队首。
- `n` 等于前 k 个 iov 之和：`advance` 恰好弹出 k 个 part，不残留空 part。
- 返回 `WouldBlock` 时 `bytes` 不变，下一次 `writable` 后继续。

### 9.5 静态文件：用 mmap 而不是 `sendfile`

**为什么不用 `sendfile`**：`tokio::net::tcp::OwnedWriteHalf` 不暴露 fd，
`tokio::net::TcpStream::try_io` 只在未拆分时可用；为它改造 `Stream::split`
会把整个驱动模型推翻，收益不抵成本（Q-6 已由 9.3 解决大部分）。

**务实方案**：用 `Bytes::from_owner` 包装 `memmap2::Mmap`，用户态零拷贝、
页缓存直出。

```rust
use bytes::Bytes;
use protocol::Payload;

/// Maps `path` and exposes it as a payload without copying.
///
/// # Errors
///
/// Returns the mapping error when the file cannot be opened or mapped.
pub fn map_file(path: &std::path::Path) -> std::io::Result<Payload> {
  let file = std::fs::File::open(path)?;
  // SAFETY: the mapping is read-only and every byte of the file may be read.
  let map = unsafe { memmap2::Mmap::map(&file)? };

  Ok(Payload::from(Bytes::from_owner(map)))
}
```

`memmap2` 只加到使用它的 builtin，不进 `protocol`。

### 9.6 水位与读块可配

`Pending::new` 与 driver 的 `64 * 1024` 改为从 `Tuning` 读取：

```rust
impl Pending {
  fn new(tuning: Tuning) -> Self {
    Self {
      queue: VecDeque::new(),
      bytes: 0,
      low_watermark: tuning.low_watermark,
      high_watermark: tuning.high_watermark,
    }
  }
}
```

### 9.7 验收

- `depot/benches/stream_driver.rs`（沿用 `harness = false` 风格，见
  [timer_set.rs](../courier_core/depot/benches/timer_set.rs)）覆盖三个场景：
  小响应 ping-pong、64 KiB 回显、16 MiB 流式写出。
- 记录 P0 基线与 P3 后的数字，写回本文件第 11 节。**不接受无基线的「更快」结论。**
- `cargo tarpaulin` 覆盖率不低于改动前。

---

## 10. 兼容性与迁移

### 10.1 编译期破坏点

| API | 旧写法 | 新写法 | 是否编译期报错 |
|---|---|---|---|
| `Input<C>` | 穷举 5 分支 | 补 `_ => ...` 或 `Wake`/`Peer` 分支 | 是（`non_exhaustive`） |
| `CloseMode` | `match { Graceful, Abort }` | 补 `Half(_)` | 是 |
| `StreamTransport` | 只实现 `accept` | 补 `connect` | 是 |
| `ReadHalf` | 只实现 `read` 等 | 补 `read_buf` | 是 |
| `StreamProvider` | 三个关联项 | `tuning()` 有默认值 | 否 |
| `Protocol` | 两个关联项 | `OUTPUT_BUDGET` 有默认值 | 否 |
| `Output::new()` | 无参数 | 不变 | 否 |

`0.1.0-alpha.2` 处于 alpha，允许以上破坏；每条都要写进 `CHANGELOG.md`。

### 10.2 语义不变保证

- `protocol` 依然只依赖 `bytes`。
- `step` 依然是同步函数，执行时间应由使用者保证（禁止在 `step` 内阻塞）。
- `Output` 与 `EffectBuf` 的取用顺序不变：flush → 读暂停 → 定时器 → 关闭。

### 10.3 datagram 侧的影响

| 阶段 | datagram 是否同步改动 |
|---|---|
| P0 | 是（`OUTPUT_BUDGET`、`wants_more`、`Context::at`、`non_exhaustive`） |
| P1 | 是（`attach`、`Input::Wake`、channel） |
| P2 | 否（`connect` 只对 stream 有意义） |
| P3 | 部分（`Tuning` 与缓冲池；datagram 无 vectored 写需求） |

---

## 11. 测试与基准计划

### 11.1 单元测试

| 目标 | 位置 | 用例 |
|---|---|---|
| channel | `protocol/src/channel.rs` | 顺序、容量上限、`wake` 合并、`Closed` 只发一次 |
| budget | `protocol/src/stream/output.rs` | `with_budget`、`wants_more` 取用 |
| 半关闭 | `depot/src/driver/stream.rs` | `Half(Write)` 后仍能收 `Data` |
| 升级 | `depot/src/driver/stream.rs` | `upgrade` 后 pending 先 drain |
| 桥接 | `depot/src/bridge.rs` | 双向、半关闭传播、背压 |

### 11.2 集成测试

需要一个内存 `Stream` 实现。骨架：

```rust
// depot/tests/support/mod.rs
use std::io::Result;
use std::net::SocketAddr;

use bytes::BytesMut;
use network::stream::{ReadHalf, Stream, WriteHalf};

/// A pair of in-memory halves used to drive the stream driver in tests.
pub struct MockStream {
  read: MockRead,
  write: MockWrite,
}
```

> 该 mock 必须实现 `read` / `read_buf` / `peek` / `poll_peek` / `try_read` /
> `write` / `writable` / `flush` / `shutdown` / `try_write` /
> `try_write_vectored`，约 120 行，建议放在 `depot/tests/support/` 供所有测试复用。

### 11.3 基准

- `depot/benches/stream_driver.rs`：单连接 RTT、64 KiB 回显、16 MiB 流式写。
- 改动前后必须使用同一台机器、同一 `rustc`、同一 release profile。
- 结果记录格式：

```text
| 场景            | P0 基线 | P3 之后 | 说明              |
|-----------------|---------|---------|-------------------|
| 小响应 RTT      |         |         |                   |
| 64 KiB 回显     |         |         |                   |
| 16 MiB 流式写   |         |         |                   |
```

### 11.4 覆盖率

`cargo tarpaulin` 作为必过项（AGENTS.md 要求）。新增模块（`channel`、`buffer`、
`bridge`）都应包含对应的 `#[cfg(test)]` 模块。

---

## 12. 风险与回滚

| 风险 | 触发条件 | 缓解 |
|---|---|---|
| 通道满导致协议饿死 | 生产者快于消费者 | `send` 退回 + `is_full` + 协议侧 `pause_read`；文档给完整示例 |
| 唤醒风暴 | 生产者反复 `wake()` | `Wake` 合并；driver 每轮只投递一次 |
| `wants_more` 自旋 | 协议声明有货却零产出 | `MAX_STALLED_RESUMES = 16` + 告警 |
| `upgrade` 后错误无处上报 | 隧道期 socket 出错 | 只能记日志；文档明确，并提供 `Host::wake` 作为结束通知的替代 |
| 零拷贝改动引入生命周期错误 | `BytesMut::split_to` 与池复用 | 池只回收容量足够的尾部；`Payload` 与池不共享所有权 |
| vectored 写部分写处理错误 | `advance` 边界 | 单独单测覆盖「部分跨 iov」「空 part」 |

**回滚粒度**：每个阶段独立 PR，互不依赖（P2 依赖 P1 的 `attach`，但可以关掉
`upgrade` 分支单独合并）。任意阶段可单独 revert 而不影响其他阶段。

---

## 13. 附录 A：改造后的协议模型总图

```text
┌─ external tasks ──────────────────────────────────────────────
│  async handler · DB · file · upstream · RPC
└────────────┬──────────────────────────────────────────────────
             │ Sender<C>::send(c) / Sender<C>::wake()
             ▼
                         ┌─ StreamDriver ────────────────────────
   client socket         │  select: read_buf · mailbox · poll
   ── bytes ────────────▶│  · timer · writable · shutdown
                         │
                         │  pending: VecDeque<Payload>
                         │  write: try_write_vectored (≤ 64 iov)
                         └──────┬───────────────────▲───────────
                                │ Input<C>          │ Output + EffectBuf
                                ▼                   │
                         ┌─ Protocol::step / poll ──┴───────────
                         │  · 同步，无 I/O，无 await
                         │  · 只依赖 bytes
                         │  · 输入: Opened / Data / Command / Wake
                         │          / Timer / Closed
                         │  · 输出: bytes + flush / pause / close
                         │          / timer / wants_more / upgrade
                         └──────┬───────────────────────────────
                                │ upgrade(addr, preface)
                                ▼
                         ┌─ Bridge ─────────────────────────────
                         │  to_up ⇄ to_cl，各自水位与队列
                         │  半关闭：对侧排空后再 shutdown
                         └──────┬───────────────────────────────
                                ▼
                         upstream socket
```

### 事件与效果的对应关系

| 输入 | 触发者 | 协议应做什么 |
|---|---|---|
| `Opened` | driver，一次 | 初始化，可 `arm_timer` |
| `Data(Payload)` | socket 读 | 解析、增量产出 |
| `Command(C)` | 外部任务 | 处理异步结果 |
| `Wake` | 外部任务（无载荷） | 重读共享状态 |
| `Timer(id)` | 定时器到期 | 超时 / keep-alive |
| `Closed(reason)` | 对端关闭或错误 | 收尾，最后一个事件 |

| 效果 | 触发方式 | driver 行为 |
|---|---|---|
| 字节 | `write` / `write_bytes` | 入 pending，`writev` 发出 |
| `flush` | `flush()` | `write.flush()` |
| 读暂停 | `pause_read` / `resume_read` | 关闭/打开 read 分支 |
| 定时器 | `arm_timer` / `cancel_timer` | 维护 `TimerSet` |
| 关闭 | `close(Graceful / Half / Abort)` | drain / 半关闭 / 立刻终止 |
| 续写 | `wants_more()` | 不 latch，继续 poll（有上限） |
| 交棒 | `upgrade(addr, preface)` | drain → connect → bridge |

---

## 14. 附录 B：HTTP/1.1 请求时序（P0 + P1 完成后）

```text
client                 driver                  protocol             async task
  │                      │                        │                     │
  │  GET /a              │                        │                     │
  ├─────────────────────▶│                        │                     │
  │                      │  Input::Data           │                     │
  │                      ├───────────────────────▶│                     │
  │                      │                        │ 解析请求头           │
  │                      │                        │ host.send(Request)  │
  │                      │                        ├────────────────────▶│
  │                      │                        │ ctx.pause_read()    │
  │                      │                        │                     │ 查库
  │                      │                        │                     │ 读文件
  │                      │  Event::Item(Response) │                     │
  │                      │◀───────────────────────┼─────────────────────┤
  │                      │  Input::Command        │                     │
  │                      ├───────────────────────▶│                     │
  │                      │                        │ ctx.resume_read()   │
  │                      │                        │ 组装响应头 + body    │
  │                      │  Output                │                     │
  │                      │◀───────────────────────┤                     │
  │  200 OK              │  writev(头 + 体)        │                     │
  │◀─────────────────────┤                        │                     │
```

关键点：`pause_read` 期间 driver 不读 socket，内核接收窗口自然施压；
`send` 走的是 `feed()`，因此协议重新进入可 poll 状态，不存在 Q-2 的死锁。

---

## 15. 附录 C：API 变更总表

### protocol

| 项 | 变更 | 默认行为 |
|---|---|---|
| `Protocol::OUTPUT_BUDGET` | 新增常量 | `16 * 1024` |
| `StreamProtocol::attach` | 新增方法 | 无操作 |
| `StreamProtocol::COMMAND_CAPACITY` | 新增常量 | `32` |
| `Input::Wake` | 新增变体 | — |
| `Input<C>` | `#[non_exhaustive]` | — |
| `Context::at` | 新增 | — |
| `Context::wants_more` | 新增 | — |
| `Context::remaining_budget` | 新增 | — |
| `Context::upgrade` | 新增 | — |
| `Output::with_budget` / `budget` / `remaining_budget` / `wants_more` | 新增 | — |
| `CloseMode::Half(Shutdown)` | 新增变体 | — |
| `channel::{bounded, Sender, Receiver, Event}` | 新增模块 | — |
| `stream::Host` | `Sender` 的别名导出 | — |

### network

| 项 | 变更 |
|---|---|
| `StreamTransport::connect` | 新增（必需） |
| `ReadHalf::read_buf` | 新增（必需） |
| `WriteHalf::try_write_vectored` | 新增（默认实现降级为 `try_write`） |

### depot

| 项 | 变更 |
|---|---|
| `Tuning` | 新增，`StreamProvider::tuning()` 默认为 `Tuning::default()` |
| `BufferPool` | 新增（`depot::buffer`） |
| `bridge` | 新增（crate 内部） |
| `MAX_STALLED_RESUMES` | 新增常量（16） |

### courier

按 AGENTS.md 要求，新模块需在 `courier/src/lib.rs` 与 `courier/Cargo.toml`
中同步 re-export。

---

## 16. 落地顺序建议

1. **P0**：一次 PR。纯契约与内部改写，风险最低。
2. **P1**：一次 PR。`protocol::channel` + `attach` + driver 第六路。
   与 P0 合并后，HTTP 动态服务端即可开发。
3. **P3**：可与 P1 并行（只动 driver 与 `network`，不碰 `protocol` 语义）。
4. **P2a**：在 P1 稳定后。`connect` + `Half` + `upgrade` + `bridge`。
5. **P2b**：单独立项，不在本方案内实现。

每个 PR 都必须带上对应阶段的测试与基准，`cargo fmt` / `clippy` / `tarpaulin` 全绿。
