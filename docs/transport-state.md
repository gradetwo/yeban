# 走带状态的三个档位，以及 `TransportState::Recording` 为什么留着

本文登记 `yeban-engine` 的 `TransportState`（`crates/yeban-engine/src/transport.rs`）与
各 UI 面「录音态」的关系，避免以后有人把两件事混成一个状态机。

## 事实

| 档位 | 谁写它 | 语义 |
|---|---|---|
| `Stopped` | 实时侧（`TransportCommand::Stop` 等） | 时钟不推进、输出静音、位置保留 |
| `Playing` | 实时侧（`Play`） | 每量子推进 tick |
| `Recording` | **只有 `yeban-tui`** 的读数（`crates/yeban-tui/src/app.rs`：`record.is_some()` → `Recording`） | TUI 的 ●／「录音中」显示档 |

- 实时走带状态机（`TransportCommand` → 原子镜面 `code()` / `from_code()`）**没有任何转换**进入
  `Recording`；`from_code(2)` 只是为了让编码自洽，实际不会被实时侧写出。
- GUI 的录音与预备拍都不靠这个枚举：预备拍由走带栏的 `record-count-in-visible` 决定
  （时间码位显示「预备」，a11y 值与可视同一个属性），录音态由轨道/传输面板自己的读数决定。
- `crates/yeban-app/src/metronome.rs` 里 `Stopped | Recording => {}` 只是「换工程后不自动续播」
  的兜底分支：录制档在 GUI 侧不会出现，出现时也不该开播。

## 结论（不许静默改回）

**UI 录音态不是 `TransportState::Recording`。** 这个变体留给 TUI 的显示读数，删掉它会让
TUI 的 ●／「录音中」失去唯一来源；若要删除，必须先给 TUI 换成自己的显示枚举，再一并删
`as_str`/`is_running`/`code`/`from_code` 与四处 `match`，并同步 `docs/` 与判据。

机器判据：`crates/yeban-engine/tests/transport_recording_is_display_only.rs`
（引擎内无构造点、全仓唯一构造点在 TUI 读数、文档登记存在）。
