# `app-mixer` 工作线台账 —— 混音台通道条由工程驱动并消费真实电平 + 三个管理动作真接线

- **台账类型**：交付映射 / 接线图 / 判据清单 / 实测证据 / 未决项（**不是规范**）
- **工作线**：`line/app-mixer`（worktree `yeban/.worktrees/app-mixer`，基线 main `b014e8f`）
- **所有者目录**：`crates/yeban-app/**` + `crates/yeban-ui-mcp/**`（本台账是唯一新增的共享区文档）
- **本机纪律**：全程 `scripts/dev/cargo-local.sh`；**没有**在本机编译 Slint
  （`run-gates.sh crate yeban-app|yeban-ui-mcp` 会按设计 SKIP 本机档位）。
  零 Slint 的那一半在本机用 `rustc --edition 2024 --test -D warnings` **真跑**，
  并用 `clippy-driver -D clippy::all` 真跑 clippy（手法沿用 `live-port` 线，见 §5）。
- **规范来源**：
  - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md`：§1.2 `[ARCH-UI-002]`（电平 SPSC 解耦原文）、
    §5.3 `[ARCH-SEC-003]`/`[ARCH-SEC-004]`（容器与原子落盘）、§7 `[ARCH-UI-004]`、`[ARCH-RT-002]`、`[ARCH-TOP-002]`
  - `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md` §12.2 `[UI-TEST-001]`、
    §12.3 `[UI-MCP-001]`（三级权限，含 Administrative 三件事）、§12.5 `[UI-MCP-002]`
  - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `ROAD-M2-007`/`ROAD-M2-008`、`MUST-GATE-015`
  - `docs/adr/ADR-0001`：**D18**（无头/测试 API 以上游为准）、**D19**（引擎 feature 与 cpal 边界）、
    **D22**（debug info 构建期打开）、**D28**（投影层零 Slint + 唯一注入点）、**D29**（方法名与 scope）、
    **D30**（`.yeban` 容器、原子落盘归属 `yeban-mcp`）
- **上游接缝**：`docs/ledger/engine-meters-notes.md`（**电平生产侧**，§7 MN5 把 UI 消费指给了本线）、
  `docs/ledger/app-binding-notes.md` §2/§8（投影字段映射表 + 未实现项）、
  `docs/ledger/app-completion-notes.md`（tick / 色标 / `.yeban` 打开）、
  `docs/ledger/live-port-notes.md`（`live_surface.rs` 接法与 D28 的唯一注入点）、
  `docs/ledger/ui-mcp-notes.md`（方法注册表 / 六个 scope / 管理动作当时为何只转发）

> 本文件回答六个问题：**改了什么对应哪条规范**、**谁持有谁（含线程边界）**、
> **电平到底有没有被界面消费（哪个属性 → 哪个数值）**、**三个管理动作真的做了什么**、
> **每条判据怎么变红（含 7 条注入实测）**、**还剩什么没做、需要谁裁决什么**。

---

## 0. 一句话

改之前：`mixer_console.slint` 是 `for track_index in 6` + 内联的 `levels`/`db-labels` 演示数组
（通道条数被刻死在 6，而且"推子位置"与"电平柱高"是**同一个数**）；`ui/switch_main_view` /
`ui/force_save` / `ui/reload_engine` 在真实执行面上如实返回 `-32005`。

改之后：

1. **通道条由工程驱动**：规模 = `root.track-names.length`（演示工程 6 条、`filled_project()` 3 条），
   名字 / 音量 / 声相 / 静音 / 独奏 / 色标全部来自 `YebanProjectV1` 的投影；
2. **推子 ≠ 电平**：推子位置来自 `TrackV3::volume_db`（`bridge::volume_fraction`），
   电平柱高与 dBFS 文本来自引擎发布的 `MeterFrame`（`meters::peak_fraction` / `display_dbfs`）；
3. **电平真的被消费**：`MeterCollector::drain_latest` → `MeterBoard::ingest`（`supersedes`）→
   `host::apply_meters` → `.slint`；`track-{i}-meter` 的 `accessible-label` 携带
   `"峰值 <x> RMS <y> dBFS"`，因此"UI 消费了电平"是**控件树可读**的事实；
4. **三个管理动作真接线**：切视图（真改 `arrangement-view` 并回读）、强制保存
   （`[ARCH-SEC-004]` 的临时文件 → `sync_all` → 原子重命名，写出可被读回的 `.yeban`）、
   重载引擎（新 `EngineSnapshot` + 新 SPSC + 真推 N 个量子，并把**新**消费端交还 UI）；
5. **如实报告结果**：三个动作的执行面回执经 `UiSurface::take_admin_report` 进
   `result.report`（`generation` / `quanta` / `meterFrames` / `bytes` / `arrangementView` …），
   失败**不吞**（没有主总线的工程重建引擎 ⇒ 明确报错）。

---

## 1. 落地清单（文件 ↔ 规范 ID）

| 文件 | 规范 ID | 说明 |
| :--- | :--- | :--- |
| `crates/yeban-app/src/meters.rs`（**新建**，约 480 行） | `ARCH-UI-002` `ARCH-TOP-002` `ROAD-M2-008` `MODEL-AST-002` | 电平**消费侧**：`MeterRuntime`（60Hz 抽帧腿：`drain_latest` → `MeterBoard`）→ `MeterSnapshot`（每轨 dBFS 文本 + 0–1 柱高）；dBFS/NaN 口径与显示下限的纯函数；**零 Slint**，本机 `rustc --test` 真跑 9 条判据 |
| `crates/yeban-app/src/engine_host.rs`（**新建**，约 340 行） | `ARCH-RT-002` `ROAD-M2-002` `ARCH-UI-002` `ARCH-TOP-002` ADR-0001 D19 | `ui/reload_engine` 的落地：`EngineSnapshot::from_project` → 新 `SnapshotSlot`/退役队列/事件通道/**电平队列** → `EngineRuntime` 真推 N 个量子 → 交还 `MeterCollector`；报告 `quanta`/`meterBulkPublishes`/`meterFrames`；**零 `cpal::*`** |
| `crates/yeban-app/src/save.rs`（**新建**，约 300 行） | `ARCH-SEC-003` `ARCH-SEC-004` `MODEL-AST-002` | `ui/force_save` 的落地：`write_project_container`（**不重写**容器规则）→ 同目录 `.tmp-{ulid}` → `sync_all` → 原子 `rename`（+ Unix 目录刷盘）；零 Slint，本机 5 条判据 |
| `crates/yeban-app/src/live_surface.rs`（改写，290 → 约 560 行） | `ARCH-UI-002` `ARCH-UI-004` `UI-MCP-001` `UI-MCP-002` `UI-TEST-001` `MUST-GATE-015` `ARCH-SEC-004` ADR-0001 D19/D28 | app 侧**唯一**接线点：新增 `LiveAdminSurface`（三个管理动作 + 电平消费 + 换工程）、`build_live_ui_with(project, &LiveWiringOptions)`（控制台 Tab / 保存路径 / 量子数）、`LiveUi::{tree_snapshot, capture, adopt_meter_collector, pump_meters, apply_project}` |
| `crates/yeban-app/ui/console/mixer_console.slint`（重写，221 → 约 420 行） | `ARCH-UI-002` `UI-TEST-001` `UI-MCP-002` `MODEL-AST-002` | `for track_name[i] in root.track-names`；通道条 6 个字段 + 电平（dBFS 文本 + 柱高）全部注入；`track-{i}-meter` 的 `accessible-label` 带 dBFS；主控通道条同源 |
| `crates/yeban-app/ui/app.slint` / `ui/console/console_tabs.slint` | `MODEL-AST-002` `UI-TEST-001` | 新增 22 个注入属性（`track-meter-*` / `master-*` / `track-pans` / `track-volume-fractions`）并两级转发到 `MixerConsole` |
| `crates/yeban-app/src/host.rs` | `ARCH-UI-002` `MODEL-AST-002` ADR-0001 D28 | `apply_view` 补投影字段 + **把电平重置成"与当前工程等长的静音"**；新增 `apply_meters`（60Hz 写入面）；`build_main_window_with_console_tab`（混音台可见的构造形态，**仍是唯一注入实现**） |
| `crates/yeban-app/src/bridge.rs` | `MODEL-AST-001` `ARCH-DET-001` `UI-A11Y-004` | 新增 `TrackView::pan_display` / `volume_fraction`、`ViewState::{track_pans, track_volume_fractions}`、纯函数 `pan_display` / `volume_fraction`（`FADER_MIN_DB`/`FADER_MAX_DB`）；+1 条判据 |
| `crates/yeban-app/src/elements.rs` | `UI-TEST-001` `UI-MCP-002` | 调音台新增 3×N+3 条注册表条目（静音 / 独奏 / 色标，含主控）；`MODEL_DRIVEN_FAMILIES` 8 → 9（新增 `mixer-`）；+3 条**文本层**判据（`.slint` 属性转发对账、host setter 对账、混音台驱动契约） |
| `crates/yeban-app/src/test_port_adapter.rs` | `UI-TEST-001` `MUST-GATE-015` | 色标族计数**收窄**到 arrangement（排除 `-mixer-`）—— 调音台现在也有一份色标，不收窄会假红 |
| `crates/yeban-ui-mcp/src/surface.rs` | `MUST-GATE-015` `UI-MCP-001` | 新增 `AdminReport` / `ReportValue` 与 `UiSurface::take_admin_report`（**默认 `None`** ⇒ `PortAdapter` 与既有假面一行都不用改） |
| `crates/yeban-ui-mcp/src/service.rs` | `UI-MCP-001` `ARCH-SEC-002` | 三个管理动作的结果挂上 `result.report`（唯一挂载点 `attach_admin_report`）；+2 条判据 |
| `crates/yeban-ui-mcp/src/live.rs` | `UI-MCP-001` | 新增 `ControlPlane::administrative_for_tests`（作用域集合走 `scopes_for_permission` 唯一映射表） |
| `crates/yeban-ui-mcp/src/methods.rs` | `UI-TEST-001` D29 | `ui/switch_main_view` 的 `view` 变成**白名单参数** `["arrangement", "session"]`（非法值 ⇒ `-32602`，不再漏到执行面） |
| `crates/yeban-ui-mcp/src/testing.rs` | — | 假执行面新增"预置回执"能力（`Fixture::report`），让"回执挂载"这条路径在本机有判据 |
| `crates/yeban-app/tests/live_ui_mcp.rs` | `ARCH-SEC-002` `ARCH-SEC-004` `ARCH-UI-002` `UI-MCP-001` `UI-TEST-001` `MUST-GATE-015` | **新增 8 条端到端判据**（混音台 3 + 管理动作 4 + 失败路径 1），与既有 4 条同住一个测试目标 |
| `crates/yeban-app/Cargo.toml` | ADR-0001 D19/D21 | 新增 `yeban-engine = { workspace = true }`（**默认 feature**；app 里不出现任何 `cpal::*`） |
| `Cargo.lock` + `docs/ledger/dependency-licenses.md` | 门禁 `license_inventory.py --check` | lock 多一条普通边（`yeban-app → yeban-engine`）；清单只有 `Cargo.lock` 摘要哈希一行变化（`43b1899b59117994` → `f32c4ee22d451f35`）。外部包数仍是 **618** |

**没有新增任何外部依赖**：`yeban-engine` 是同工作区 crate（`yeban-app` 只是第一次直接依赖它），
因此 `cargo deny` / 许可白名单 / 供应商清单都不受影响。

**没有改**：根 `Cargo.toml`、`.github/**`、`scripts/**`、`deny.toml`、`schemas/**`、
`docs/DEVELOPMENT_LEDGER.md`、`docs/adr/**`、`docs/YEBAN_*.md`、其它 `crates/**`、
`spikes/**`、法务文件、`crates/yeban-app/src/main.rs`（事件循环一行未动，红线 6 + D28）。

---

## 2. 接线图与线程 / 所有权边界

```text
                    YebanProjectV1 （唯一事实源）
                          │
        bridge::from_project ──> ViewState ──> elements::ElementRegistry
             │                        │                  │
             │                        │                  └─ registry_tree ──> ControlTree（静态注册表）
             │                        └─ scene::from_view ──> DemoScene（视口 1920×1080 + 会话运行态占位）
             ▼
   host::apply_view / apply_meters （**唯一**注入实现，D28）
             │
             ▼
   ┌─────────────────────── LiveAdminSurface ────────────────────────┐
   │ inner: PortAdapter<LivePort<MainWindow>, fn(..)>                │  ← 零 Slint 的 UiSurface
   │ window: MainWindow（clone_strong，Rc 语义的**同一个**窗口）      │
   │ registry: ControlTree（重抓树时重新注入动态区标记）              │
   │ project + view（换工程时一起换；投影是纯函数，两份必然逐字节相同）│
   │ save_path / save_epoch                                          │
   │ meters: MeterRuntime ── owns ──> MeterCollector + MeterBoard     │  ← **UI 线程**
   │ engine: EngineHost ─── owns ──> SnapshotSlot + EngineRuntime     │  ← 引擎侧（今天由控制面驱动）
   │ report: Option<AdminReport>                                     │
   └──────────────────────────────────────────────────────────────────┘
             ▲
             │ Box<dyn UiSurface>
   LiveControlPlane ──owns──> ControlPlane ──owns──> UiService（token + ScopeSet + RunMode）
             └──owns──> Rgb8Image（装配时直接抓的一帧，用于"发出去的图 == 窗口的图"）

   线程边界（[ARCH-TOP-002] / [ARCH-UI-002]）：

     引擎侧（今天：控制面/测试线程显式驱动；明天：cpal 回调）
        EngineRuntime::process_quantum ──每量子一次──> MeterPublisher
                                                          │  rtrb SPSC（meter_channel 建的**唯一**队列）
                                                          ▼
     UI 线程（60Hz 腿）                          MeterCollector
        MeterRuntime::poll ── drain_latest（抽干 + 每节点留最新）──> MeterBoard（supersedes）
        Host::apply_meters ── 写 Slint 属性（O(轨道数) 拷贝）
```

**边界纪律（三条，都是"不许做"）**：

1. **不另造队列**：app 侧没有 `VecDeque` / 第二个缓存 / `Mutex`。"取最新"是引擎
   `MeterCollector::drain_latest` + `MeterBoard::ingest`（`level::supersedes`）的能力
   （`docs/ledger/engine-meters-notes.md` §3）。
2. **不复制窗口状态**：为了"能跨线程"去复制一份 `MainWindow` 就会造出**两份事实源**，
   `ui/tree` 与 `ui/screenshot` 可能来自不同的帧。`Send` 边界就是这条链的边界
   （与 `live-port-notes.md` §2.1 同口径）。
3. **不改 `main.rs` 的事件循环**：本线只给"可调用的入口 / 接口"（`live_surface.rs`），
   发行路径一行未动。要把控制面装进发行版，需要非默认 feature + CI 步骤（集成者独占）。

### 2.1 引擎的"量子"到底是什么（**实测踩到的坑，值得记住**）

`EngineRuntime::process_quantum(output, channels)` 会把**任意长度**的输出缓冲按
`DEFAULT_BLOCK_FRAMES`（= **128** 帧，`[ARCH-DET-001]`）切片，每片一个量子、每片一次批量发布。
而快照里 `ProjectAudioConfig::block_size` 是**模型层的声明值**（演示工程 = `Frames256`）。
第一版按"快照声明的块长"分配输出缓冲 ⇒ 一次调用推进了 **2** 个量子
（实测 `meter_bulk_publishes = 2 × quanta`，本机探针当场抓到）。现在的写法是
`vec![0.0; DEFAULT_BLOCK_FRAMES * channels]`，一次调用 = 一个量子。
详见 §6 needs-1（`rt.rs` 的弹道折算用的是**快照声明值**，两者的差异属 engine 线裁决）。

---

## 3. 字段映射表（`YebanProjectV1` / `MeterFrame` → 投影 → `.slint` → 控件树）

| 来源 | 投影字段 | `.slint` 属性 | 控件树落点（可断言） |
| :--- | :--- | :--- | :--- |
| `tracks`（排除主总线） | `ViewState::tracks` | `MainWindow.track-names` → `MixerConsole.track-names`（`for track_name[i] in …`） | 通道条数 = `track-{i}-channel-strip` 族规模；`accessible-label == "通道条 {name}"` |
| `tracks[*].name` | `TrackView::name` | 同上 | 同上 |
| `tracks[*].volume_db` | `volume_display`（`{:.1}`） | `track-volumes[i]` | `track-{i}-fader` 的 `accessible-label == "轨道 {name} 推子"`；`accessible-value` 字符串 = `"{db} dB"` |
| `tracks[*].volume_db` | `volume_fraction`（0–1，`FADER_MIN_DB..FADER_MAX_DB`） | `track-volume-fractions[i]` | 推子帽的 `y`（几何；与电平柱高**无关**） |
| `tracks[*].pan` | `pan_millis` + `pan_display`（`C/L50/R30`） | `track-pans[i]` | `MixerConsole` 里的 `PAN …` 文本（非语义 ID，见 §7 未实现项） |
| `tracks[*].mute` / `solo` | `mute` / `solo` | `track-mutes[i]` / `track-solos[i]` | `track-{i}-mixer-mute-button` / `-solo-button` 的 `accessible-checked`（运行时树**不投影** checked，见 §7） |
| `tracks[*].color` | `color_rgb`（已在投影层解析 + 回退） | `track-colors[i]`（`[color]`） | `track-{i}-mixer-color-swatch` 的 `accessible-label == "轨道色标 {#RRGGBB}"` |
| `tracks[*].tune_offset_cents` | （无混音台投影：不进 `TrackView`，无对应控件） | — | —；写通路只有 MCP `setTrackTune`／`Op::SetTrackTune`，引擎快照取 `unwrap_or(0.0)`（`snapshot.rs:257`），专题见 `docs/ledger/track-tune-notes.md` |
| `master_bus_track_id` 指向的那条 | `ViewState::master` | `master-name` / `master-volume-display` / `master-volume-fraction` / `master-pan` / `master-mute` / `master-solo` / `master-color` / `master-color-label` | `mixer-master-strip` / `mixer-master-fader` / `mixer-master-mute-button` / `mixer-master-solo-button` / `mixer-master-color-swatch` |
| **`MeterFrame::peak`**（引擎，线性幅度） | `ChannelMeter::peak_dbfs`（`dbfs_clamped(SILENCE_FLOOR_DBFS)`）→ `peak_label`（`{:.1}`） | `track-meter-peaks[i]` | `track-{i}-meter` 的 `accessible-label` 里 `"峰值 {label} "`；`accessible-value == "{label} dBFS"` |
| **`MeterFrame::rms_smoothed`** | `ChannelMeter::rms_dbfs` → `rms_label` | `track-meter-rmss[i]` | 同一个 `accessible-label` 里的 `"RMS {label} dBFS"` |
| **`MeterFrame::peak`** | `ChannelMeter::level`（`peak_fraction`，0–1） | `track-meter-levels[i]`（`[float]`） | 电平柱的 `y` / `height`（几何，**遮罩区** `dynamic_region = true`） |
| 母线帧（`MeterFrame.node == master`） | `MeterSnapshot::master*` | `master-meter-peak` / `-rms` / `-level` | `mixer-master-meter` 的 `accessible-label` / `accessible-value` |

**"没有电平"与"电平是静音"是同一种形态**：两者都写成有限值 `-120.0`（`METER_FLOOR_DBFS`，
re-export 自引擎的 `SILENCE_FLOOR_DBFS`）。这是刻意的 —— 界面上不存在"空字符串 / `NaN` /
上一帧残留"这三种第三形态（`ChannelMeter::silent` 是唯一的构造点）。

---

## 4. 三个管理动作：真的做了什么 + 副作用怎么观测

| 动作 | scope | 真的做了什么（代码落点） | 副作用证据（判据里的断言） |
| :--- | :--- | :--- | :--- |
| `ui/switch_main_view` | `app:admin` | `apply_main_view`：`MainWindow.arrangement-view = (view == "arrangement")` → **回读** → `refresh_tree` | ① 回执 `report.arrangementView` 是**回读值**（不是回显入参）；② 重抓树之后 `workspace-session-canvas` 与 `workspace-arrangement-canvas` 互换（`ui/tree` 与 `ui/node` 两条路都看到）；③ 非法视图名 ⇒ `-32602` 且视图不变 |
| `ui/force_save` | `app:save` | `save_now` → `save::save_project_file`：`write_project_container` → 同目录 `.tmp-{ulid}` → `write_all` → `sync_all` → `rename`（+ Unix 目录刷盘） | ① 磁盘上真的出现文件，大小 == 回执 `report.bytes`；② `open_project_file(path)` 读回的工程与写出的**逐字段相同**；③ `report.saveEpoch` 第二次调用 +1；④ 目录里不留临时文件；⑤ 未配置路径 / 生产模式 ⇒ **不写任何文件** |
| `ui/reload_engine` | `app:reload-engine` | `reload_engine_now` → `EngineHost::reload`：`EngineSnapshot::from_project` → 新 `SnapshotSlot`/退役队列/事件通道/**电平队列** → `EngineRuntime` 推 N 个量子 → 新 `MeterCollector` 交给 `MeterRuntime::adopt` | ① 回执 `report.generation` 1 → 2（每次换代 +1）、`quanta`/`meterBulkPublishes`/`meterFrames` 是引擎 `stats()` 原值（`publishes == quanta`、`frames == quanta × (非母线轨 + 1)`）；② **界面侧**：`track-0-meter` 的标签从注入的 `0.0` 变回下限 `-120.0`（旧读数作废 == 真的换了队列）；③ 没有主总线的工程 ⇒ 明确报错且代数不推进、旧引擎保留 |

**为什么"回执"是必须的**（`UiSurface::take_admin_report`）：§12.3 的三个动作在**执行面**上
做了什么，只有执行面知道；服务层合成一个 `{"accepted": true}` 既证明不了副作用，也让"失败被吞"
与"成功"长得一样。默认实现返回 `None`，因此 `PortAdapter` 与既有假执行面的载荷**逐字节不变**
（判据 `admin_reports_are_attached_and_absent_when_the_surface_has_none` 两个方向都钉住）。

**诚实边界**：`PortError` 没有"动作已接线但失败"这一档，因此管理动作的**失败**仍映射到
`-32005`（`kind = "not-implemented"`），消息里带**精确**原因。这是已知的映射收窄，见 §6 needs-2。

---

## 5. 本机真跑 vs 交给 CI（严格区分）

### 5.1 本机**真的跑过**的（仓库之外的探针，被验证的是仓库原件）

harness 在 `/Users/crow/work/music/.app-mixer-harness/`（**仓库之外**，不入库），
用 `#[path]` 指向仓库原件 —— **不是复制品**：

| 步骤 | 命令 | 结果 |
| :--- | :--- | :--- |
| app 零 Slint 半边（bridge/scene/elements/meters/engine_host/save/open） | `bash .app-mixer-harness/run.sh` | ✅ **69 passed; 0 failed**（`rustc --edition 2024 --test -D warnings -D missing_docs`） |
| app 零 Slint 半边的 clippy | `bash .app-mixer-harness/clippy.sh` | ✅ **零告警**（`clippy-driver -D clippy::all -D warnings`） |
| `yeban-ui-mcp` 零 Slint 半边（含 `transport/http`） | `bash .app-mixer-harness/run-uimcp.sh` | ✅ **68 passed; 0 failed**（含 `--cfg feature="ui-mcp-http"`） |
| `yeban-ui-mcp` 的 clippy（lib OFF / lib ON / 单元判据 三步） | `bash .app-mixer-harness/clippy-uimcp.sh` | ✅ **三步零告警** |
| 门禁 | `bash scripts/gates/run-gates.sh light` | ✅ **门禁通过 (mode=light)** |
| 注入 → 变红 → 还原 | 见 §5.3 | ✅ **7 条，全部字节级还原**（`cmp` 逐文件 identical；`grep -rn INJECT crates/` 零命中） |

> `missing_docs` 与 `clippy::all` 都按**真实 crate 的 lint 级别**在本机跑了：前者一开始就被
> 探针用来审我的三个新模块（补了探针的 `#![deny(missing_docs)]`），后者用 `clippy-driver`
> 直接驱动。**这一步立刻抓到一个只有非测试库目标才会暴露的真错误**：
> `service.rs` 的 `use crate::surface::{… ReportValue …}` 在 `--test` 下没问题，
> 但在 lib 目标里是 `unused import` ⇒ CI 的 `clippy -D warnings` 必红（见 §5.3 的说明）。

### 5.2 本机**没有**验证的（**只有 CI 能判**，逐条说清）

- `.slint` 的**语法与类型**（`for name[i] in model`、`[color]` / `[float]` 数组默认值 `[]`、
  22 个属性的两级转发、`100px * root.track-meter-levels[i]` 的 `length` 运算）；
- `host.rs` / `live_surface.rs` / `main.rs` / `test_port_adapter.rs` 的**编译正确性**（含 Slint）；
- 运行时控件树的**真实内容**（`track-{i}-meter` 的标签是不是那个 dBFS、混音台可见时
  `unknownAtRuntime` 是不是 0、切视图之后树是不是真的换了）；
- Tier-1 的真实像素（非黑占比 / 颜色数 / PNG 字节 / 指纹）；
- `clippy -p yeban-app --all-targets`（含 Slint 目标）与 `yeban-ui-mcp --features ui-mcp-http` 的组合。

**本机为"不能编译的那一半"补的三条文本层判据**（都真跑，都能变红）：

1. `elements::forwarded_mixer_properties_exist_in_the_target_components`：
   `app.slint → ConsoleTabs → MixerConsole` 的 22 个注入属性**双向**逐一对应
   （少一个 = 某一级转发断了；多一个 = 死属性）。注入 4 的同族会让它红。
2. `elements::host_setters_match_the_declared_slint_properties`：
   `host.rs` 里每一个 `ui.set_x_y(...)` 都能在 `MainWindow` 找到 `x-y`，
   且 `track-*`/`master-*` 每个声明都被某个 setter 写过。
3. `elements::mixer_console_is_driven_by_the_projection_and_the_meter_arrays`：
   混音台必须包含 `for track_name[track_index] in root.track-names` 与 8 处投影/电平下标，
   且**非注释行**里不许再出现 `for track_index in 6` / `db-labels` / `FADER_LEVELS` / `0.72`。

### 5.3 注入 → 变红 → 还原（**7 条，全部真做过**）

方法：把源文件备份到 `/tmp/app-mixer-backup/`，注入后用本机探针重跑，记录**红掉的判据名**，
再从备份还原并 `cmp` 逐文件确认 identical（§5.1 最后一行）。

| # | 注入（任务建议的形态） | 改法 | 实测红点 |
| :-- | :--- | :--- | :--- |
| 1 | **电平显示硬编码常量** | `meters::display_dbfs` 无条件返回 `"0.0"` | `meters::{the_display_floor_is_the_engine_floor, nan_frames_never_render_as_nan, snapshot_joins_frames_by_identity_not_by_index, strip_count_and_names_follow_the_projected_project, adopt_resets_the_board_so_a_new_engine_starts_silent}`（**5 红**，64 passed / 5 failed） |
| 2 | **"取最新"改成队列顺序取** | `MeterRuntime::poll` 用 `collector.tick` + 只喂前 1 条 | `meters::{poll_uses_the_drain_latest_semantics_not_the_fifo_one, a_small_scratch_still_drains_the_backlog, snapshot_joins_frames_by_identity_not_by_index}`（**3 红**） |
| 3 | **按队列顺序取第一条**（不按身份对齐） | `snapshot` 里的 `find` 恒返回 `held.first()` | `meters::snapshot_joins_frames_by_identity_not_by_index`（**1 红**） |
| 4 | **界面不再消费电平数组** | `mixer_console.slint` 的电平柱改成 `100px * 0.5` | `elements::mixer_console_is_driven_by_the_projection_and_the_meter_arrays`（**1 红**） |
| 5 | **注册表漏登记**（双向契约破裂） | 删掉 `track-{i}-mixer-mute-button` 的注册表条目 | `elements::{slint_accessible_ids_and_registry_cover_each_other, model_driven_families_scope_is_exact}`（**2 红**） |
| 6 | **管理动作不再如实报告** | `service::attach_admin_report` 把回执丢掉 | `service::admin_reports_are_attached_and_absent_when_the_surface_has_none`（**1 红**） |
| 7 | **`view` 白名单被撤掉** | `methods::VIEW.allowed = None` | `service::switch_main_view_rejects_a_view_name_outside_the_whitelist`（**1 红**） |

**注入 6/7 的附加价值（"只有非测试库目标才会暴露"的第二次战果）**：为了跑 clippy 的
lib 目标，我把探针扩成 lib(OFF)/lib(ON)/单元判据三步 —— 第一步立刻抓到
`ReportValue` 的 `unused import`（本机 `--test` 形态看不见）。这与 `ui-mcp-notes.md` §7.1
第 1 轮 CI 的红点是**同一个族**：修法是把测试专用导入挪进 `mod tests`，而不是加 `#[allow]`。

---

## 6. needs（需要人类 / 其它线裁决）

1. **【engine 线 / 人类裁决】快照声明的 `block_size` 与运行时量子长度是两个概念**：
   `EngineRuntime::process_quantum` 固定按 `DEFAULT_BLOCK_FRAMES`（128）切片，而
   `render_block` 折算电平弹道系数时用的是**快照声明的** `current.block_frames()`
   （演示工程 = 256）⇒ `quanta_per_second` 会差 2×，峰值保持/平滑 RMS 的时间常数随之偏。
   本线**不改其它 crate**，只把两侧的差异写成判据（`engine_host::the_runtime_quantum_is_the_det_block_not_the_declared_block_size`）
   并在此登记。需要 engine 线决定"以谁为准"。
2. **【人类裁决】管理动作的失败码**：`PortError` 的五个变体里没有"动作已接线但失败"这一档，
   因此 Admin 上下文统一把 `Rejected` 映射到 `-32005 NOT_IMPLEMENTED`（消息精确、`kind` 误导）。
   要不要按 D29 的家族扩张新增 `-32010 ACTION_FAILED`（或让执行面能区分"未接线"与"执行失败"），
   属错误码家族的扩张，本线不自造。
3. **【app 侧 / 集成者】`force_save` 的落点**：本线用 `LiveWiringOptions::save_path` 显式注入
   （测试用临时目录）。真实的"当前工程路径"属于会话运行态（`MODEL-ISO-001` 第二层），
   需要 `yeban-services` / 会话层给一个权威来源；在那之前 `save_path = None` ⇒ 如实报错。
4. **【集成者】`docs/ledger/dependency-licenses.md` 再次被重新生成**（只有 lock 摘要一行）。
   多线并行时这是冲突热点。
5. **【集成者】`docs/ledger/engine-meters-notes.md` §7 MN5 / §8 MN5**："UI 消费切片"已由本线
   完成（`crates/yeban-app/src/meters.rs`），可以在那份 notes 里标为**已完成**。
6. **【集成者】`docs/ledger/gate-status.md`**：`MUST-GATE-015` 的证据行可以补上
   "混音台通道条（`track-{i}-meter` 的 dBFS 标签）也进入了运行时控件树断言"；
   `ARCH-UI-002` 的 UI 半边现在有真实消费者（本文件 §4/§5）。
7. **【人类裁决】`ui/switch_main_view` 的 scope 仍是 `app:admin`**（D29 已登记的待裁决项）：
   本线**没有**改动它，只把 `view` 参数收成白名单。六级 scope 里仍没有"界面状态写"这一级。

---

## 7. 未实现项（如实登记，**不是**静默降级）

| # | 未实现 | 现状 | 归属 / 阻塞 |
| :-- | :--- | :--- | :--- |
| 1 | **引擎不发声** ⇒ ⚠ **已更正（2026-10-08）：引擎真的在合成** | 原文（**当时那一刻的真话**，按 dated record 纪律**保留不改**）：「轨道渲染是占位静音 ⇒ 引擎实际发布的电平恒为下限；本线的"真实电平"是指**计量与接线**是真的（口径、SPSC、每量子一次批量发布），判据用**注入的已知帧**证明消费链路」。**【后续更正（本次切片，2026-10-08）】**：上半句**已不成立** —— `line/engine-sound` 已把 `render_block` 从占位静音换成真实合成，`docs/ledger/engine-meters-notes.md` 的「追加（集成者代记，第 7 轮）」明文记下"引擎渲染仍是占位静音 ⇒ 端到端电平恒为静音"这句边界陈述**已失效**。**今天的实测读数**（真引擎、**未注入任何帧**；出处 = 本机 `cargo test -p yeban-app --test production_meter_leg production_loop_start -- --nocapture` 的 `[meter-leg] tick #0‥#7` 行，2026-10-08，macOS 参考机）：8 跳的量子序号 = `1‥8`；轨 0 峰值 dBFS 逐跳 = `-17.3 / -7.1 / -6.8 / -7.3 / -7.6 / -7.9 / -8.3 / -8.5`；主控峰值 dBFS = `-20.4 / -13.1 / -9.8 / -10.0 / -10.6 / -10.9 / -11.1 / -11.5` ⇒ 读数**逐跳变化**，不是下限（显示下限 = `-120.0` dBFS）。判据面：`crates/yeban-app/tests/production_meter_leg.rs` 的 `production_loop_start_adopts_the_engine_meter_consumer` 现断言"至少一条轨的读数必须离开显示下限"。**仍成立的那半句**："判据用**注入的已知帧**证明消费链路"（那条判据仍在），但它**不再是唯一**证据 | **归属更正**：`yeban-sfz` / `yeban-dsp` 的声部合成切片**不再是电平腿的阻塞**（PolySynth 已发声）；SFZ 素材入库（`HD-31`）与声部池仍是它们各自的缺口 |
| 2 | **声相 / 静音 / 独奏的"数值"在控件树里读不到** | 运行时 `ControlNode` 只有 `id/role/label/bounds/dynamic_region/parent`，**没有** `accessible-checked` / `accessible-value`；`ui/property` 的清单里也没有它们。因此静音/独奏的证据是**标签 + 像素**，声相的证据是标签（`PAN L50`）。**【后续更正（`b37f6ad`，2026-10-07）】**：`ControlNode` 已加 `value` / `checked`（活组件路径），`ui/property` 的清单已含这两个名字 ⇒ **静音 / 独奏的勾选态与推子的 dB 值现在读得到**；**声相仍未解决** —— `mixer_console.slint` 只把 `pan` 写进标签文本 `PAN L50`，没有 `accessible-value` ⇒ 无从读起。本行上半句是**当时那一刻的真话**，按 dated record 纪律**保留不改**。**【后续更正（本次切片，2026-10-08）】**：**声相已可读** —— `mixer_console.slint` 的 `PAN …` 读出元素现在带 `accessible-id` `track-{i}-pan` / `accessible-role: slider` / `accessible-value`（文本就是 `root.track-pans[i]`），`elements.rs` 的注册表同期加了这一族；端到端读数见 `crates/yeban-app/tests/live_ui_mcp.rs` 的 `the_mixer_strip_writes_volume_pan_mute_and_solo_back_into_the_project`（`ui/property {elementId:"track-1-pan", name:"value"}` ⇒ `"R50"`） | `yeban-ui-test-port` 的 `ControlNode` 扩展（不是本地盘）；本线**不编造** checked 字段 —— **该扩展已由 `b37f6ad` 完成**；声相的那一格由本次切片补齐 |
| 3 | **推子 / 声相的拖动** | **已实现（本次切片）**：`mixer_console.slint` 有 4 个 `TouchArea`（推子竖直拖 / 声相水平拖 / 静音 / 独奏），接线在 `crates/yeban-app/src/host.rs` 的 `wire_mixer_edit`（`main.rs` 与 `live_surface.rs` 都调它）；**一次拖动 = 一次 `commit_ops`**（拖动期只写视图态，松手才提交）。`Op` 覆盖：音量 / 声相走既有 `Op::SetParam`（`AutomationTarget::TrackVolume` / `TrackPan`），静音 / 独奏走新增的 `Op::SetTrackMute` / `Op::SetTrackSolo`（`Op` 全集 29 → 31，`schemas/ops.schema.json` 的 `op.oneOf` 同期 31 分支）。端到端判据 = `crates/yeban-app/tests/live_ui_mcp.rs` 的 `the_mixer_strip_writes_volume_pan_mute_and_solo_back_into_the_project`（四项能力各用**自己的**元素 + **自己的**轨道下标）。**仍未实现**：① **主控通道条**（`mixer-master-*`）的推子 / 声相 / 静音 / 独奏仍不可操作（本切片的回调按**下标**寻址，主总线不在 `track-names` 里）；② `Escape` 取消手势未接（`track-height-*` 有，混音台没有）；③ ⚠ **编辑不会进入引擎快照** —— 全仓没有任何代码在工程改动后重新发布 `EngineSnapshot`（唯一发布点是 `crates/yeban-app/src/engine_host.rs:224` 的 `reload`），因此改音量 / 声相 / 静音 / 独奏之后**播放侧不会变**。**【后续更正（本次切片，2026-10-08）】**：**③ 已落地** —— 生产窗口的 16 ms 心跳（`crates/yeban-app/src/main.rs` 的 `run_gui`）按 `UndoPort::display` 的标记调 `EngineHost::publish_project`，因此改音量 / 声相 / 静音 / 独奏之后**播放侧会在下一个块边界变**；本行上半句是**当时那一刻的真话**，按 dated record 纪律**保留不改**。**【后续更正（本次切片，2026-10-30）—— 本行的 ① 与 ② 都已不成立，逐条给读数】**：**① 已落地** —— 主控通道条的推子 / 声相 / 静音 / 独奏**都可操作**：`mixer_console.slint` 的主控块有自己的 `TouchArea`（现读第 1102 与 1123 行：推子竖直拖 / 声相水平拖）与静音 / 独奏两块（第 983 / 1019 行），宿主侧 `grep -c "on_mixer_master_fader_drag\|on_mixer_master_pan_drag" crates/yeban-app/src/host.rs` = **2**；本行的"回调按下标寻址 ⇒ 主总线不在 `track-names` 里"这半句被 `MixerTarget::Track{index,track_id}` / `MixerTarget::Master{track_id}` 这个**目标枚举**取代（下标只用于视图，写工程一律走 `track_id`）。**② 已落地** —— `Escape` 取消混音手势：`crates/yeban-app/src/host.rs:1421` 的 `cancel_mixer_gesture`（`Action::Cancel` → `mixer-cancel-gesture` 的落点， dispatch 在第 2159 行），端到端判据 = `crates/yeban-app/tests/live_ui_mcp.rs:1736` 的 `escape_cancels_the_mixer_fader_and_pan_drag_without_committing`。**本次切片新落的那一格（原表三列里从未登记）**：**双击复位** —— 推子面回 `0 dB`、声相面回 `0.0`（中央），轨与主控各两块共 **4 条** `double-clicked` 臂；中性值只有**一处**定义（`commit_mixer_reset` 的 `new_val: 0.0`），每条臂**先**过唯一清零点 `end_mixer_gesture` 再提交，权威值已是位中性（`-0.0` 不算）则**不提交** ⇒ 不产生空操作的一步，且与拖动共用同一条 `Op::SetParam` / 同一个 undo 栈。判据 = `crates/yeban-app/tests/live_ui_mcp.rs` 的 `a_double_click_reset_moves_the_fader_and_pan_to_neutral` 与 `a_double_click_reset_leaves_no_sticky_gesture`，静态层 = `crates/yeban-app/tests/mixer_fader_double_click.rs`。**本行仍未实现的那半句**：双击是**鼠标**手势 —— 屏读器与键盘拿不到它（那四条滑轨至今只有 `accessible-value` 可读、没有写入口），属另一票。**本行上半句是当时那一刻的真话，按 dated record 纪律保留不改** | ① / ② 属 `crates/yeban-app/**`，本线可继续；③ 属"编辑 ⇒ 新快照发布 ＋ 退役回收心跳"独立一票（`SnapshotSlot::publish_arc` 是既有写者路径；`prune` 的心跳归属要先定；负责人已裁决开票） |
| 4 | **设备链 / 自动化 / 宏** | `device_rack.slint` 仍用演示常量；`TrackV3::devices` / `automation_lanes` / `macros` 未进视图 | `[UI-NOTE-004]`；设备机架应由 `devices` 驱动 |
| 5 | **指针/键盘注入之后不自动重抓树** | 注入走的是 `LivePort` 的窗口事件；若一次点击会改变可见分支（例如点 `tab-mixer-button`），运行时树要等下一次 `pump_meters` / 管理动作 / 换工程才更新。**没有**自动刷新是刻意的：`ui/tree` 的字节稳定性判据依赖"没有别的写入者" | 需要一次裁决：注入后是否强制 `refresh_tree`（代价：每次注入一次全树内省） |
| 6 | **多声道独立电平 / 真峰值 / LUFS** | 母线是立体声联动、轨道是声相前单声道；过期沿 `engine-meters-notes.md` §7 的 2/3 | engine 线 |
| 7 | **`.yeban` 的 `history.dag` 内容** | `force_save` 写出**空字节**的 `history.dag`（容器布局要求该条目存在）；提交图谱的权威内容属 `yeban-model::commit` | `yeban-model` / 提交图谱切片 |
| 8 | **没有开声卡** | `EngineHost` 不调用 `yeban_engine::device`；`process_quantum` 由控制面/测试线程显式驱动（它是 cpal 回调会调的**同一个函数**，但"由回调驱动"未接线） | 红线 6 + D19 的设备裁决；需要非默认 feature 与集成者的 CI 步骤 |
| 9 | **控制面不进发行路径** | `main.rs` 事件循环一行未动（`live-port-notes.md` §7.2 的边界沿用） | 集成者（`.github/**` 独占） |
| 10 | **键盘微调混音的三处边界**（`line/mixer-keyboard-nudge`，2026-10-30） | **先说性质**：`[UI-NOTE-005]` §3.5 的四条项**只点名音符**（实测该文档 213-217 行无"音量 / 声相 / 推子"），⇒ 本切片是**界面决定**（补"调音台只能靠鼠标拖"的缺口），⛔ 不是规范条文的落地。**已实现的那半**：`Cmd/Ctrl+Alt+↑/↓` = 选中轨音量 ±1.0 dB、`Cmd/Ctrl+Alt+←/→` = 选中轨声相 ±0.1（一格 = 一个显示格，`host::mixer_nudge_delta_for` 是唯一换算点）；走的 `Op` 与第 3 行的鼠标拖动**完全相同**（`Op::SetParam { TrackVolume \| TrackPan }`）⇒ 撤销栈里两种入口没有两种形状。**仍未实现**：① **主控通道条**（`mixer-master-*`）碰不到 —— 主总线**不在**注入给界面的 `track-ids` 里 ⇒ 没有任何点击源能写 `selected-track-id`，所以"当前选中轨"今天永远不可能是主总线。要补得先裁决"主控怎样被选中"（一个新的可见状态 ＋ 一个点击源）；② **静音 / 独奏没有键盘入口** —— 布尔开关没有"一格"可言，键盘入口应是**拨动**而不是微调，与微调族不同型（屏读器落点 `track-{i}-mute-button` / `track-{i}-solo-button` / `track-{i}-mixer-*-button` 今天已存在）；③ **`Alt+↑/↓` 与 `Cmd/Ctrl+←/→` 仍是放行** —— 那是 `[UI-NOTE-005]` §3.5 之外的组合，规范没点名 ⇒ 判据 `arrow_keys_resolve_to_the_four_spec_nudge_steps` 把它们钉成 `PassThrough`，本切片**没有**去占用（不覆盖既有键语义）。**【后续更正（本次切片，2026-10-31，`line/mixer-keyboard-switch`）—— ② 已落地】**：**裸 `M` / `S` = 拨动选中轨的静音 / 独奏**（`Action::ToggleTrackMute` / `ToggleTrackSolo`）。与鼠标开关走**同一条** `Op`（`Op::SetTrackMute` / `SetTrackSolo`）与**同一条**撤销标签（`host::mixer_switch_commit_message`，调音台 / 编曲视图 / 键盘三个入口共用）⇒ 撤销树里没有"点出来的"与"按出来的"两种形状。键位选择：裸 `m` 此前落到 `resolve_logical` 的 `_ => PassThrough`（`Cmd/Ctrl+Alt+M` 是控制台最大化，另一格），裸 `s` 一处未占 ⇒ 不覆盖任何既有绑定。没有选中轨 / 身份不在工程里 ⇒ 两键**不消费**（`commit_count` 不动，不猜第一条轨）。判据 = `crates/yeban-app/tests/mixer_keyboard_switch.rs`（A 层纯函数 + B 层活窗口两端），标签诚实性 = `tests/mixer_toggle_labels.rs`（新增"键盘臂也经共用定义点取标签"的结构断言）。**① 与 ③ 仍不成立（未实现）** | ① 需要先有"主总线可被选中"的界面决定（属界面裁决，不是引擎）；② 已于 2026-10-31 落地（`line/mixer-keyboard-switch`，走 `SetTrackMute` / `SetTrackSolo`）；③ 属规范缺口，若人类裁决要给这两个组合分配语义，走 `docs/adr/` |

---

## 8. pending（未证实的、已知的债）

1. **本线的 CI 判决**：**已读到** —— 第 3 轮 `9aa31ca` / run 37239806512 = **success**
   （`rust (yeban-app)` 3m54s，91 + 12 条判据全绿）。见 §9；第 1/2 轮的两个红点与两次被取消的
   run 都如实记在那里（"没有判决"≠"判决是绿的"）。**仍 pending 的**是 §9.2 那三条覆盖面。
2. **含 Slint 的编译从未在本机发生过** ⇒ `.slint` 的语法/类型、`host.rs` / `live_surface.rs`
   的编译正确性**只由 CI 判**（§5.2 列了逐条）。
3. **`.slint` 的 `accessible-value` 类型**：本线沿用既有写法（一律**字符串**），
   因为仓库里 21 处既有用法都是字符串且 CI 绿。数值本身通过 `accessible-label` 暴露
   （`"… 峰值 -6.0 RMS -6.0 dBFS"`），因此不依赖 `accessible-value` 的类型。
4. **`--test-threads=1` 下的平台约束**：新增的 8 条判据与既有 4 条各装一次 Tier-1 平台
   （libtest 默认一测一线程）。若有人用 `--test-threads=1`，第 2 条起会拿到 `PlatformUnavailable`
   （既有债务，`app-binding-notes.md` §8.10 已登记）。
5. **本机没有覆盖的编译面**：`live_surface.rs` 与 `tests/live_ui_mcp.rs` 的 clippy 只能由 CI 判
   （它们含 Slint）。本机的 clippy 只覆盖零 Slint 半边。

---

## 9. CI 判决（读到什么写什么，**只有 CI 的判决算数**）

读取方式：`bash scripts/dev/ci-verdict.sh line/app-mixer`（**只有 CI 的判决算数**）。

| 轮 | commit | run id | 结论 | 关键读数 |
| :-- | :--- | :--- | :--- | :--- |
| 0a | `34e12f6` | [37239031615](https://github.com/gradetwo/yeban/actions/runs/37239031615) | **cancelled**（被下一次推送取代） | 这一轮 `plan` 选了**全量腿**（`Cargo.lock` 命中 ROOT_TRIGGERS）—— 下一次推送进来时被 `concurrency.cancel-in-progress` 取消。**没有判决**（与「判决是绿的」完全不同，L23/L26 同族） |
| 0b | `bd9fbb6` | [37239146417](https://github.com/gradetwo/yeban/actions/runs/37239146417) | **cancelled** | 同上（1m20s 时被取代） |
| 1 | `c1e6067` | [37239212929](https://github.com/gradetwo/yeban/actions/runs/37239212929) | **failure**：`rust (yeban-app)` exit 101 | `checks` / `lockfile` / `deny` / `plan` 绿；`plan` 这次选**窄腿**（`rust (yeban-app)`），`rust (workspace 全量)` 按设计跳过。红点**全在 clippy 的类型检查阶段**（测试没跑到）：10 处 `E0308`（把 `ui/tree` 的 `UiTree` 传给了只接受执行面 `ControlTree` 的助手）、2 处 `E0599`（`UiTree` 没有 `len()`）、1 处 `E0382`（`into_control_plane` 把执行面移进 `Box` 之后才借 `registry`）。**全部是"只有含 Slint 的那一半能判"的类型错** —— 与 §5.2 的清单逐条吻合 |
| 2 | `72af95b` | [37239546917](https://github.com/gradetwo/yeban/actions/runs/37239546917) | **failure**：只剩 1 条 clippy | `-D unused-variables`：`mixer_meter_labels_match_the_injected_frames` 里一个没用到的 `let view = …`（残留，与"视图真的切了"无关 —— 那条断言在判据 8 里）。**这一轮同时证明了**：`.slint` 全部编译通过、`host.rs` / `live_surface.rs` / `test_port_adapter.rs` / 全部测试目标都过了类型检查（第 1 轮的 13 处全修对了） |
| 3 | `9aa31ca` | [37239806512](https://github.com/gradetwo/yeban/actions/runs/37239806512) | ✅ **success（本线的净判决）** | `plan` / `checks` / `lockfile` / `deny` 全绿；**`rust (yeban-app)` = success（3m54s）**：`clippy -p yeban-app --all-targets --locked -- -D warnings` 零告警，随后 `cargo test -p yeban-app --all-targets --locked` 三个目标 = **`91 passed`**（单元：`bridge`/`scene`/`elements`/`input`/`meters`/`engine_host`/`save` 等）、**`0 passed`**（bin）、**`12 passed`**（Tier-1 端到端判据 —— 既有 4 条 + 本线新增 8 条）。`rust (workspace 全量)` 被 `plan` **跳过**（受影响集合只有 `yeban-app`） |
| 4 | `b55bccb` | [37240190698](https://github.com/gradetwo/yeban/actions/runs/37240190698) | ✅ **success（docs-only，设计如此）** | 只改本文件 ⇒ `plan` 判"受影响集合为空"，`rust (yeban-app)` 与 `rust (workspace 全量)` 都**跳过**（0s）；`checks` / `lockfile` / `deny` 绿。**这一轮没有代码读数** —— 代码结论的锚点因此是第 3 轮 `9aa31ca` / run 37239806512，不是这个 docs 提交（`app-binding-notes.md` §6.3 的同款纪律） |
| 手动档 | `b55bccb` | [37240233176](https://github.com/gradetwo/yeban/actions/runs/37240233176) | ✅ **success** | `gates-manual.yml` 的 `all-features`（`crate=yeban-ui-mcp`）：`cargo clippy -p yeban-ui-mcp --all-features --all-targets --locked -- -D warnings` 零告警（44.43s 编译 —— 这一块以前**只有本机探针**跑过）。见 §9.2 的边界说明 |

### 9.1 第 3 轮（净判决）的**原始读数**（从 job 日志抓取）

```text
running 91 tests   -> test result: ok. 91 passed; 0 failed
running 0 tests    -> test result: ok. 0 passed
running 12 tests   -> test result: ok. 12 passed; 0 failed     # tests/live_ui_mcp.rs（含 8 条新增）

[app-mixer] 注入电平: track-0-meter="轨道 鼓 电平表 峰值 0.0 RMS 0.0 dBFS"
                      track-1-meter="轨道 贝斯 电平表 峰值 -6.0 RMS -12.0 dBFS"
                      track-2-meter="轨道 铺底 电平表 峰值 -120.0 RMS -120.0 dBFS"
[app-mixer] 换工程: 通道条 6 -> 3, 像素指纹 e0c9f4e1761fb1b5 -> 9fcb57f0c0e4b184
[app-mixer] ui/coverage(混音台可见): 注册表 147 / 运行时 87 / 未登记 0 / 缺失 60
[app-mixer] ui/force_save: 6149 字节 -> …/live-admin.yeban（可被 open_project_file 读回）
[app-mixer] ui/reload_engine: gen=1 rev=1 tracks=7 quanta=4 publishes=4 frames=28 visibleQuantum=4
[app-mixer] 生产模式拒绝 `ui/switch_main_view`: 需要 app:admin, 当前 ui:read,ui:screenshot
[app-mixer] 生产模式拒绝 `ui/force_save`: 需要 app:save, 当前 ui:read,ui:screenshot
[app-mixer] 生产模式拒绝 `ui/reload_engine`: 需要 app:reload-engine, 当前 ui:read,ui:screenshot
[live-port] surface=tier1-live-port 树 82 节点 (source=runtime) 查 `track-0-header` -> role=list-item label="轨道 Lead"
[live-port] ui/screenshot: 1920x1080 maskDynamic=true regions=6 maskEffective=true 非黑 2054848/2073600 (99.1%)
            颜色 2648 种 PNG 6222418 字节 指纹 7ab5c46212b9f827 IHDR 1920x1080
[live-port] ui/coverage: 注册表 147 / 运行时 82 / 注册表有而运行时无 65 / 运行时有而注册表无 0
```

**"电平真的被消费"的机械链条（CI 实测，逐环可复核）**：

| 环 | 事实 | 出处 |
| :-- | :--- | :--- |
| 注入 | `MeterFrame::new(ids[1], 5, 0.5, 0.25)`（线性幅度） | `tests/live_ui_mcp.rs` 判据 6 |
| 换算 | `20·log10(0.5) = −6.0206` dBFS（峰值）、`20·log10(0.25) = −12.0412` dBFS（RMS） | `crates/yeban-app/src/meters.rs` |
| 属性 | `track-1-meter` 的 **`accessible-label`** = `"轨道 贝斯 电平表 峰值 -6.0 RMS -12.0 dBFS"`（`accessible-value` 同时是 `"-6.0 dBFS"`） | 上面那行 `[app-mixer] 注入电平…` |
| 几何 | 同一个 `Rectangle` 的柱高 = `100px × track-meter-levels[1]`（峰值 0.5 ⇒ 柱高 ≈ 0.95） | `ui/console/mixer_console.slint` |
| 截图区域 | 混音台（控制台 Tab 1）的通道条 1 的 VU 柱 —— 该矩形登记为**动态区**（`track-{i}-meter` 的 `dynamic_region = true`），因此在 `ui/screenshot`（`maskDynamic` 默认 true）里被置黑；**6 个动态区全部置黑成功**（`regions=6 maskEffective=true`）。要人眼看那根柱子就取 `maskDynamic: false` 的原始帧 | `[live-port] ui/screenshot: …` |

> ⚠ **诚实边界**：`maskDynamic` 默认 true ⇒ 上面那张 1920×1080 截图里 VU 柱是**黑的**（这是
> `[UI-MCP-002]` 的 MUST）。所以"电平真的被消费"的**文字证据**是 `accessible-label`，
> **像素证据**是柱高几何 + 动态区遮罩生效；要看那根柱子本身需要一次 `maskDynamic: false` 的调用
> （本线的判据 6 就是这么取节点的）。

### 9.2 这一轮**没有**覆盖到的（下一轮/集成者）

1. **`rust (workspace 全量)` 被 `plan` 跳过**（受影响集合 = `yeban-app`）⇒ `yeban-ui-mcp` 的
   **单元判据**（68 条）在 CI 上这一轮**没有执行**；它只是作为 `yeban-app` 的 dev-dependency 被
   **编译**（日志里有 `Checking yeban-ui-mcp v0.0.1`）。本机真跑的证据在 §5.1。
   作为补偿，本线**手动触发了既有的手动档**（不改 `.github/**`）：

   ```text
   gh workflow run gates-manual.yml --ref line/app-mixer -f gate=all-features -f crate=yeban-ui-mcp
   -> run 37240233176 = success（all-features (yeban-ui-mcp) 1m16s）
      `cargo clippy -p yeban-ui-mcp --all-features --all-targets --locked -- -D warnings` 零告警
   ```

   它覆盖了 **编译 + clippy**（含 `--all-targets`：`src/testing.rs` / `service.rs` 的判据、
   `tests/contract.rs`、`examples/export_ui_samples.rs` 与 `ui-mcp-http` 那条 cfg 分支），
   但**不等于**跑了那 68 条判据（手动档是 clippy 档）。"ui-mcp 的单元判据在 CI 上执行过"
   这件事仍需一次触碰 `crates/yeban-ui-mcp/**` 的自动档推送或全量腿 —— 如实记在这里。
2. **两次被 `concurrency` 取消的 run**（§9 第 0a/0b 行）：那两轮里有一次选的是**全量腿**，
   但判决**不存在** —— 记在这里而不是写成"绿"（L23/L26）。
3. **`main` 与集成**:本线只保证 `line/app-mixer` 的判决；合并之后的全量腿读数归集成者。

---

## 10. TODO(hoist)

1. **hoist → ADR-0001 D28 一族**：执行面**回执**（`AdminReport`）是"唯一注入点"的补集 ——
   界面数据"只进不出"，但控制面的管理动作必须能**如实报告副作用**。这条形状（默认 `None`
   的可选 trait 方法 + 服务层唯一挂载点）值得提升为一条裁决：*"控制面方法的副作用必须由执行面
   交出结构化回执，而不是由服务层合成 `accepted`"*。
2. **hoist → `docs/DEV_WORKFLOW.md`**：本机验证"含 Slint 的 crate"的**第四条**手法 ——
   把**探针的 lint 级别对齐真实 crate**（`#![deny(missing_docs)]` + `clippy-driver -D clippy::all`
   + lib 目标的 feature OFF/ON 两侧）。前三条已由 `ui-test-port` / `app-binding` / `live-port`
   登记；本条的价值是实测到的（§5.1 的红字）。
3. **hoist → `docs/DEV_WORKFLOW.md`**：`EngineRuntime::process_quantum` 的"一次调用 = `output.len()/channels/128` 个量子"
   这条 API 语义值得写进"给引擎加消费者"的注意事项（本线第一版就踩了，见 §2.1）。
4. **hoist → `docs/ledger/engine-meters-notes.md`**：`SILENCE_FLOOR_DBFS` 现在有了第二个
   真消费者（`crates/yeban-app/src/meters.rs` 的 `METER_FLOOR_DBFS` re-export）。
   "显示下限与钳位下限必须是同一个常量"这条纪律值得在那里记一笔。

---

## 11. 修改文件绝对路径清单

```text
新增:
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/meters.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/engine_host.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/save.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/docs/ledger/app-mixer-notes.md   （本文件）

修改:
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/Cargo.toml
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/lib.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/bridge.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/elements.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/host.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/live_surface.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/src/test_port_adapter.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/tests/live_ui_mcp.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/ui/app.slint
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/ui/console/console_tabs.slint
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-app/ui/console/mixer_console.slint
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-ui-mcp/src/lib.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-ui-mcp/src/live.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-ui-mcp/src/methods.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-ui-mcp/src/service.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-ui-mcp/src/surface.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/crates/yeban-ui-mcp/src/testing.rs
  /Users/crow/work/music/yeban/.worktrees/app-mixer/Cargo.lock                            （+1 条普通依赖边）
  /Users/crow/work/music/yeban/.worktrees/app-mixer/docs/ledger/dependency-licenses.md    （机器再生成，1 行）

仓库之外（过程产物 / 探针，**不入库**）:
  /Users/crow/work/music/.app-mixer-harness/{lib.rs,uimcp_stub.rs,run.sh,run-uimcp.sh,clippy.sh,clippy-uimcp.sh,run,uimcp_tests,backup/}
  /tmp/app-mixer-backup/            （注入实验的字节级备份）
  /Users/crow/work/music/yeban/.worktrees/app-mixer/target/    （截图 / 控件树 JSON / 编译产物）
```
