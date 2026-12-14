# Session 量化触发 / Back-to-Arrangement 语义设计与子单建议（T-FIX-1541）

> 范围：`yeban-tui`（ISS-MX1J8VLS-1ECF3F，T-FIX-1473 审计 TUI-EDIT-GAP-004）。
> 活尖端基线：`495f9102a9b147e8a13491ba856740e61cd60730`。
> 裁决：**只出语义设计，不在 TUI 硬接假开关**。理由见 §1 的引擎现状证据——
> 会话级语义（量化触发状态机、回编曲播放权回归）在引擎与模型层尚未落地；
> TUI 接通只是 UI 翻牌会制造"看似能用"的假象，违背默认不静默原则。

---

## 1. 引擎 / 模型现状证据（逐处文件:行号）

| 层 | 文件:行号 | 现状 | 判定 |
| :--- | :--- | :--- | :--- |
| 模型 | `crates/yeban-model/src/session.rs:196-209` | `SessionRuntimeState` 仅 6 字段：`playhead_ticks` / `is_playing` / `tasks` / `plugin_processes` / `open_windows` / `undo_cursor`，**无量化触发档、无 pending 触发、无播放权归属** | 会话层缺语义 |
| 模型配置 | `crates/yeban-model/src/project.rs:427` | `TransportConfig::launch_quantization` 是**工程配置**（持久化），非会话运行态 | 有档位词义，无运行态 |
| 引擎命令 | `crates/yeban-engine/src/ring.rs:89-98` | `TransportCommand` 只 `Play/Stop/Pause/SeekTicks`，**无 scene launch / 回编曲命令** | 命令面缺 |
| 引擎事件 | `crates/yeban-engine/src/ring.rs:196-208` | `EngineEvent::SceneLaunch { scene_id, tempo_bpm, quantization, time_signature }` —— **量化启动原语在**，且事件载荷带 quantization | 原语在（低层） |
| 时钟算法 | `crates/yeban-engine/src/transport.rs:259` | `next_launch_quantization_tick(tick, quantization, time_signature)` —— 下一条量化边界的**唯一整数算法** | 在（可复用） |
| 引擎控制口 | `crates/yeban-engine/src/rt.rs:4965` | `EngineRuntime::queue_scene_launch(...)` —— 量化启动武装本体；`:1349` `scene_launch_switch_frame` 控制/事件共用一套"何时生效" | 在（可复用） |
| GUI 自述 | `crates/yeban-app/ui/workspace/session_view.slint:11-12` | 头注逐字："仍未实现: `EngineSnapshot` 绑定、量化触发状态机、拖拽装载。触发/量化/Back-to-Arrangement 的引擎侧语义等 `yeban-engine` 落地" | 管理侧/上游均已登记未实现 |
| GUI 回编曲 | `crates/yeban-app/src/host/tracks_mixer.rs` 的 `on_back_to_arrangement` 注册处（设计时 `host.rs:9805-9817`） | `on_back_to_arrangement` **只写 `set_arrangement_view(true)`**，纯视图态；注释明说"播放权从场景回归时间轴的引擎侧语义不在本切片" | 假开关（只翻视图） |
| TUI 现状 | `crates/yeban-tui/src/app.rs:4184-4190` | `:view session\|arrangement` 与 F5/F6 同落点 `set_view`，**无量化触发、无回编曲** | 与本单问题一致 |
| 台账 | `docs/ledger/feature-alignment.md:176` | "GUI 的 Session 有量化触发与 Back-to-Arrangement，TUI 只做视图与场景选择；计划：量化触发 / Back-to-Arrangement 仍未接，随引擎语义单开" | 任务依据成立 |

**结论**：量化启动的**低层原语**已在引擎，但**会话级触发状态机与回编曲播放权归属**未实现
（`SessionRuntimeState` 无字段、`TransportCommand` 无命令、GUI 自己也只是翻视图位）。
按任务落点"引擎缺语义 ⇒ 交付语义设计并拆子单，不在 TUI 硬接假开关"执行。

---

## 2. 语义设计

### 2.1 量化触发（Session Scene Launch）

**事实源**：工程配置 `TransportConfig::launch_quantization`（档位词义，见
`crates/yeban-model/src/project.rs` 的 `LaunchQuantization`：`Off` / `HalfBeat` /
`QuarterBeat` / `Bar` / `TwoBars` …）。**不新增第二套档位表**。

**运行态**（建议加进 `SessionRuntimeState`，属挥发性层，严禁进 Commit）：

| 字段 | 类型 | 语义 |
| :--- | :--- | :--- |
| `pending_launch` | `Option<PendingLaunch>` | 一次已武装、尚未到点的量化启动；`None` = 无在途触发 |
| `scene_launch_count` | `u64` | 累计**真正到点生效**次数（供 MCP `yeban_launch_scene` 的 `queued:true` 回执确认） |

`PendingLaunch` 至少含：`scene_id`（引擎只当读数）、`quantization`（从工程配置现读）、
`armed_at_tick`、`switch_frame`（由控制面算好，实时侧只减整数）。

**触发网格与走带时钟关系**（复用既有唯一算法，零新口径）：

1. 控制面收到"启动场景 X" ⇒ 从工程现读 `launch_quantization` 与拍号；
2. `next_launch_quantization_tick(playhead_ticks, quantization, time_signature)`
   （`crates/yeban-engine/src/transport.rs:259`）算出目标 tick；`Off` ⇒ 当前 tick 立即；
3. `transport.frames_for_tick(tick)` 落到绝对帧 ⇒ `queue_scene_launch`
   （`crates/yeban-engine/src/rt.rs:4965`）武装；
4. 实时回调每量子只做一次整数递减，到 0 才作用（幂等，触发后状态回 `None`）；
   **⛔ 触发时刻不得由 UI 侧计时**——UI 只发意意图并展示 `pending_launch` 读数。

**TUI 呈现**（待子单落地后）：场景矩阵里给每个场景一格"武装中/已到点"读数；
`:scene-launch <场景>` 发意图（非假开关）；状态行读 `pending_launch` 与 `scene_launch_count`。

### 2.2 Back-to-Arrangement（回编曲落点）

**语义缺陷**：今天 GUI/TUI 的"回编曲"只是把视图切回 Arrangement，播放权仍归场景矩阵；
规范 §2.2 要求"播放权平滑回归时间轴"，引擎侧没有这条状态转移。

**建议落点**（加进会话运行态，不进 Commit）：

| 字段 / 命令 | 语义 |
| :--- | :--- |
| `playback_owner: PlaybackOwner`（`Timeline` / `SessionScene(scene_id)`） | 当前谁掌握播放权；回编曲 = 原子写回 `Timeline` |
| `TransportCommand::HandoffToTimeline { at_tick }` | 走带命令面新增一条：在下一量化边界把播放权交回时间轴 |
| `SessionRuntimeState::handoff_to_timeline()` | 只写运行态 + 发命令，⛔ 不在 UI 层伪装成功 |

**与走带时钟关系**：回编曲与量化启动**共用同一条边界算法**
（`next_launch_quantization_tick`）：到点的那一帧原子切换 `playback_owner`，
播放头位置**不回零**——从当前 `playhead_ticks` 继续沿时间轴推进
（验收判据要钉"回编曲后播放位置正确"，即切换前后 tick 连续）。
若会话未播放，则立即写 `Timeline`，不武装。

**TUI 呈现**（待子单落地后）：Session 视图提供 `:back-to-arrangement` 与一个可见按钮，
写的是 `playback_owner` 读数 + 视图切换两件事；**当前不得先加只读视图位的假按钮**。

---

## 3. 可立线子单规格（建议）

### 子单 A（引擎/模型，前置）：会话级触发与播放权语义
- 落点：`crates/yeban-model/src/session.rs` 加 `PendingLaunch` / `playback_owner` /
  `scene_launch_count`（全部挥发性，`assert_serializable::<SessionRuntimeState>()` 继续编译失败）；
  `crates/yeban-engine/src/ring.rs` 的 `TransportCommand` 加 `HandoffToTimeline`，
  `EngineEvent` 复用 `SceneLaunch` 不新增第二套。
- 量级：模型结构体 + 命令枚举 + 引擎状态机，约一个引擎切片；
  需 `rt_zero_alloc` 加场景（零分配/零锁/零 I/O），并跑 `transport_contract`。
- 判据：量化边界到点计数、回编曲前后 tick 连续、重复武装幂等、未播放立即回。

### 子单 B（宿主，依赖 A）：意图与投影
- 落点：`crates/yeban-app/src/host/` 宿主模块（设计时 `host.rs`）把 `yeban_launch_scene` 的 `queued:true` 回执
  与 `scene_launch_count` 对齐；`back-to-arrangement` 从"只翻视图"升级为
  "发 `HandoffToTimeline` + 翻视图"，并保留 CLI/MCP 同源。
- 量级：一个宿主接线切片；默认帧像素会变（需 golden 手动档重录）。

### 子单 C（TUI，依赖 A+B）：键义与呈现
- 落点：`crates/yeban-tui/src/app.rs` 新增 `:scene-launch <场景>` / `:back-to-arrangement`，
  状态行读 `pending_launch` / `playback_owner`；`README.md` 命令表同步。
- 量级：一个 TUI 切片；红绿判据钉"到点生效"与"回编曲位置正确"。

### 本单不做什么
- 不改 `SessionRuntimeState` / 引擎 / 宿主 / TUI 的任何生产逻辑；
- 不加"看似能点、实际只翻视图"的假开关；
- 不改台账第 176 行的三侧标记与状态词（本单只在文末追加可立线规格，不替上游裁决）。

---

## 4. 静态守卫（防假开关回潮）

原静态守卫 `session_semantics_gap.rs`（已随测试剪枝删除，现无对应守卫）曾钉三件事：
① 引擎会话层仍缺语义（证据不漂移）；② TUI 无假开关；③ 本设计文档存在且含上述三节。
若有人绕过子单 A/B 在 TUI 直接加 `:scene-launch` / `:back-to-arrangement` 的"实现"，守卫变红，
迫使其先补引擎语义——这正是"默认不静默"的落点。
