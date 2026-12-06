# app-binding 工作线备注 —— 界面不再渲染演示数据，而是由 `YebanProjectV1` 驱动

- **工作线**: `line/app-binding`（worktree `.worktrees/app-binding`，基线 main `80d3022`）
- **日期**: 2026-10-05
- **目标（原始口径）**: 让 `crates/yeban-app` 的界面不再渲染"演示数据"，而是真的由
  `YebanProjectV1` 经一个**纯函数投影层**驱动 —— 从"骨架好看"变成"能装工程"。
- **授权的文件**: `crates/yeban-app/**`（含 `src/*.rs`、`ui/*.slint`、`Cargo.toml`、`tests/**`）+ 本文件。
  `Cargo.lock` 与 `docs/ledger/dependency-licenses.md` 因**依赖图变化**按纪律重生成。
- **本机纪律**: 全程 `scripts/dev/cargo-local.sh`；**没有**在本机编译 Slint
  （`run-gates.sh crate yeban-app` 会按设计自动 SKIP）。纯计算那一半（`bridge` / `scene` /
  `elements`）在本机用 `rustc --edition 2024 --test -D warnings` **真跑**（§4）。

---

## 1. 交付物 ↔ 规范 ID

| 交付物 | 规范 ID | 本线做了什么 |
| :--- | :--- | :--- |
| `crates/yeban-app/src/bridge.rs`（**新建**） | `MODEL-AST-001` `MODEL-AST-002` `MODEL-AST-005` `MODEL-ISO-001` `ARCH-DET-001` `UI-GRID-001` `UI-GRID-002` `UI-TEST-001` | **纯函数** `YebanProjectV1 → ViewState` 投影层，零 Slint 依赖；960 PPQ **整数**位置换算（`tick/px` 双向 + `checked_*`）；演示工程夹具 `demo_project()`；9 条本机可跑判据 |
| `crates/yeban-app/src/host.rs`（**新建**） | `MODEL-AST-002` `UI-GRID-001` `UI-TEST-001` `ARCH-TOP-002` | **唯一**的 Slint 注入实现（`apply_view` / `build_main_window`）；`main.rs` 与全部 UI 判据共用它 |
| `crates/yeban-app/src/scene.rs` | `UI-GRID-002` `MODEL-AST-001` `MODEL-ISO-001` | 演示常量**降级为判据锚点**；`demo()` = `from_view(&ViewState::demo())`；新增 `from_project(&YebanProjectV1) -> Result`；走带时间码 / 分支名显式登记为**会话运行态**占位 |
| `crates/yeban-app/src/elements.rs` | `UI-TEST-001` `UI-MCP-001` `UI-MCP-002` | 语义注册表改由投影构造（`ElementRegistry::from_view`）；**条目数仍是 184 / 动态区仍是 14**（2026-10-05 实测，与 app-introspect 一致）；新增判据 `registry_follows_the_projected_project` |
| `ui/app.slint` `ui/workspace/arrangement_view.slint` `ui/workspace/session_view.slint` `ui/console/console_tabs.slint` `ui/console/piano_roll.slint` | `UI-GRID-001` `UI-GRID-002` `UI-TEST-001` `UI-MCP-002` | 数组属性默认值改**空**；`for x in <字面整数>` → `for name[i] in root.<数组>`；`accessible-item-count` 用 `.length`；arrangement / session 的演示内联数据**全部删除** |
| `crates/yeban-app/src/main.rs` | `ARCH-UI-003` `UI-TEST-003` | 三条路径（GUI / `--headless` / `--dump-elements`）共用同一条投影数据流；新增 `--project-sample <default\|filled>` |
| `crates/yeban-app/src/test_port_adapter.rs` | `MODEL-AST-002` `UI-TEST-001` `MUST-GATE-015` `UI-MCP-001/002/003` | 新增**本线最核心判据** `project_projection_reaches_the_control_tree_and_the_pixels`；原 8 条判据改为由投影构造窗口/注册表 |
| `crates/yeban-app/Cargo.toml` + `Cargo.lock` | ADR-0001 **D21**（成员间 path 依赖的 `*` 豁免） | `yeban-app → yeban-model = { workspace = true }`（不写 version）；`Cargo.lock` 只多一行 `yeban-model` |
| `docs/ledger/dependency-licenses.md` | 门禁 `license_inventory.py --check` | 只改了 `Cargo.lock` 的 SHA-256 前 16 位（外部包仍是 **618** 个 ⇒ 依赖许可集合未变） |

**本线没有碰**：`ui/console/mixer_console.slint`、`ui/console/device_rack.slint`、
`ui/dialogs/**`、`ui/sidebar.slint`、`ui/status_bar.slint`、`ui/transport.slint`（见 §6 未实现项）。

---

## 2. 投影字段映射表（模型 → 视图 → `.slint` → 被判据断言的语义 ID）

> 「投影层字段」是 `bridge::ViewState` 的字段；「`.slint`」是注入落点；
> 「控件树 ID」是 `[UI-TEST-001]` 语义寻址的入口。**每一行的值都来自工程**，没有一行来自界面常量。

| `YebanProjectV1` 字段 | 投影层字段 | `.slint` 属性 | 控件树 ID / 断言 |
| :--- | :--- | :--- | :--- |
| `title` | `ViewState::title` | `MainWindow.window-title` → `Window.title` | `port.ui().get_window_title()` |
| `bpm` | `bpm` / `bpm_display`(`{:.2}`) / `bpm_millis` | `MainWindow.bpm-display` → `Transport.bpm-display` | `transport-bpm-field` 的 `accessible-value`；`get_bpm_display()` |
| `time_signature` | `time_signature_(numerator/denominator/display)` + `bar_length_ticks` | `MainWindow.bar-positions`（小节线 x） | `arrangement-ruler` 的子元素几何 |
| `id` | `project_id` | —（只进判据与 `--headless` 输出） | `canonical_lines()` 的 `project id=` 行 |
| `tracks`（**排除** `master_bus_track_id`） | `tracks: Vec<TrackView>` | `MainWindow.track-names` / `track-volumes` / `track-mutes` / `track-solos` | `track-{i}-header` / `-mute-button` / `-solo-button`（角色 / 标签 / `accessible-checked`） |
| `tracks[*].name` | `TrackView::name` | `track-names[i]` | `track-{i}-header.label == "轨道 {name}"` |
| `tracks[*].volume_db` | `volume_db` / `volume_display`(`{:.1}`) | `track-volumes[i]`（`UiMonoText`） | 与 `scene::FADER_DB_LABELS` 逐字对账 |
| `tracks[*].mute` / `solo` | `mute` / `solo` | `track-mutes[i]` / `track-solos[i]` | `track-{i}-mute-button` / `-solo-button` 的 `accessible-checked` |
| `tracks[*].kind` | `kind`（`midi`/`audio`/`aux-return`/`master`） | —（待接图标位） | `canonical_lines()` 的 `kind=` |
| `tracks[*].color` | `color: Option<String>` | —（见 §6 未实现项） | `canonical_lines()` 的 `color=` |
| `tracks[*].pan` | `pan_millis`（`i32`） | —（推子/声相未接） | `canonical_lines()` 的 `pan_millis=` |
| `tracks[*].clips[*]`（`ClipPlacement`） | `clips: Vec<ClipView>` | `clip-ulids` / `clip-labels` / `clip-positions` / `clip-widths` / `clip-lanes`（**S0 `ee7fad5` 更正**：`clip-lanes` 注入已删除，剪辑行几何现由投影注入的 `clip-ys` / `clip-heights` 供） | `clip-{placement_id}-header`（**ID 段 = 工程的摆放身份**） |
| `ClipPlacement::start_tick` / `duration_ticks` | `start_tick` / `end_tick`(`checked_add`) / `duration_ticks` / `x` / `width` | `clip-positions[i]` / `clip-widths[i]` | 几何断言 + `x == tick_to_px(start)` |
| `ClipPlacement::clip_id` → `ClipPoolEntry.name` | `clip_id` / `clip_name` / `label`（`"{轨道} · {片段}"`） | `clip-labels[i]` | `clip-{ulid}-header.label` |
| `ClipContent`（Midi/Audio） | `content`（`"midi"`/`"audio"`） | —（波形占位块） | `canonical_lines()` 的 `content=`（经 `clip_id` 归并） |
| `sections`（`SectionV3`） | `sections: Vec<SectionView>` | `section-names` / `section-positions` / `section-widths` | `section-{i}-card`（ID 序 = `BTreeMap` 键序） |
| `SectionV3::name` / `start_tick` / `end_tick` | `name` / `start_tick` / `end_tick` / `x` / `width` | `section-names[i]` 等 | `section-{i}-card.label == "章节 {name}"` |
| `scenes`（`SceneV3`） | `scenes: Vec<SceneView>` | `scene-names` | `scene-launch-{i}-button` / `slot-{t}-{s}-cell` / `session-track-{t}-header` |
| ⭐ `current_scene`（⭐ `#283`） | ⭐ **会话运行态**：`ViewState::current_scene: Option<CurrentScene>` ⇒ ⭐ ⚠ ⭐ ⭐ **`from_project*` 一律写 `None`**（⭐ `#283` 逐字：⭐ "⭐ 不是投影产物"）★ ⭐ **唯一写者** ⭐ `host::wire_scene_launch`（⭐ 点击时写入、⭐ ⛔ **不是**量化点生效时）⇒ ⭐ 完整重投影（⭐ 换工程/⭐ 打开）会**清回 `None`** ⇒ ⭐ 它 ⛔ 不进 `.yeban`、⛔ 不进 `projectDigest`、⛔ 不进撤销栈（⭐ `MODEL-ISO-001` 中间层） | `current-scene-index`（⭐ `-1` ＝ ⭐ 无）／⭐ `current-scene-name`（⭐ 空串 ＝ ⭐ 无） | ⭐ ⚠ **与 `launch_quantization` 的区别**：⭐ 后者 ⭐ **是**投影产物**（⭐ `project.transport.launch_quantization` ⇒ ⭐ `ViewState::launch_quantization`） |
| `SceneV3::tempo` | `tempo: Option<f64>` | —（Session 量化未接） | `canonical_lines()` 的 `tempo=` |
| `clip_pool[*].content.notes[*].id`（`BTreeMap` 键序） | `note_ulids: Vec<String>` | `MainWindow.note-ulids` → `ConsoleTabs` → `PianoRoll.note-ulids` | `note-{ulid}-rect`（**ID 段 = 工程的 `MidiNote::id`**） |
| `MidiNote::velocity`（0–127） | `note_velocities: Vec<f32>`（÷127） | `note-velocities` → `PianoRoll.velocities` | `velocity-{i}-bar` 的柱高 |
| `TimeSignature`（分子/分母） | `bar_length_ticks` = `960×分子×4÷分母` | `bar-positions` | 标尺小节线等距 |
| —（`[MODEL-ISO-001]` 会话运行态） | — | `timecode` / `branch-name` = `SESSION_TIMECODE` / `SESSION_BRANCH_NAME` | **占位**，有常量与文档标注 |

### 位置的整数口径（`[MODEL-AST-001]` / `ARCH-DET-001`）

`tick_to_px(tick) = tick / ticks_per_pixel`（**整数除法**，向下取整），
`px_to_tick(px) = px.checked_mul(ticks_per_pixel)`。默认 `ticks_per_pixel = 30`
（4/4 一小节 = 3840 tick = 128px）。**30 不是 2 的幂**：`1.0/30.0` 在二进制浮点里不精确，
所以任何"浮点算位置"的实现都会在 `tick_to_px(30, 30)` 上算出 0 而不是 1 ——
§4 的变异 A 正是靠这一点变红。投影里**没有一处**做位置累加。

---

## 3. `.slint` 的改动清单（哪些是**必须**的，哪些是顺带的一致性修复）

| 文件 | 改动 | 为什么必须 |
| :--- | :--- | :--- |
| `app.slint` | 新增 17 个 `in property`（`window-title` / `track-names` / `track-volumes` / `track-mutes` / `track-solos` / `scene-names` / `section-names` / `section-positions` / `section-widths` / `clip-ulids` / `clip-labels` / `clip-positions` / `clip-widths` / `clip-lanes`（**S0 `ee7fad5` 更正**：该注入已删除，行几何现由投影注入的 `track-ys` / `track-heights` / `clip-ys` / `clip-heights` 供） / `bar-positions` / `note-ulids` / `note-velocities`）并转发给 `SessionView` / `ArrangementView` / `ConsoleTabs`；`title: root.window-title` | 数组必须由 Rust 侧 `ModelRc` 注入，否则界面只能读内联常量；`window-title` 让标题也来自工程 |
| `workspace/arrangement_view.slint` | 三个数组默认值 → `[]`；`for x in 6/3/4` → `for name[i] in root.<数组>`；`accessible-item-count` → `.length`；x/width → 注入的 `[length]`；静音/独奏 `accessible-checked` → 工程的 `mute`/`solo`；音量文本 → 注入 | **核心**：轨道名/轨道数/剪辑块/段落标记从此由工程决定 |
| `workspace/session_view.slint` | `tracks`/`scenes` 默认值 → `[]`；循环规模用数组长度；Scene Launch 列与 Back-to-Arrangement 的 x 由 `root.tracks.length` 算出（上一版**写死** `128px * 6`，轨道数一变就错位） | 同上；顺带修掉一个真实的错位缺陷 |
| `console/console_tabs.slint` | 新增 `note-ulids` / `note-velocities` 两个**透传**属性并转发给 `PianoRoll` | 默认可见的控制台页（卷帘）此前渲染内联演示 ULID |
| `console/piano_roll.slint` | `note-ulids` / `velocities` 默认值 → `[]`；两个循环改为遍历 `root.note-ulids` | `note-{ulid}-rect` 的 `{ulid}` 段必须来自工程（`[UI-TEST-001]`） |

**未改**（如实登记）：`mixer_console.slint`（`for track_index in 6` 仍是字面量，通道条未接）、
`device_rack.slint`、`dialogs/**`、`sidebar.slint`、`status_bar.slint`、`transport.slint`
（后四者本来就是规范级常量或静态部件）。

**双向契约没有被削弱**：`elements.rs` 的
`slint_accessible_ids_and_registry_cover_each_other`（注册表 ↔ `.slint` 的 `accessible-id`
模板互相覆盖）在本机 harness 里**仍然绿**（§4）。

---

## 4. 本机**真跑过**的判据（vs 交给 CI 的）
> 以下数字为 **2026-10-05** 本机实测的历史记录（不随活尖端更新）；数值本身保留不动。

本机不编译 Slint，但投影层那一半可以像 `ui-test-port` / `render` 两条线那样单独编译执行。
harness 在 **`/Users/crow/work/music/.app-binding-harness/`（仓库之外）**，
被验证的对象**不是复制品**：`lib.rs` 用 `#[path]` 指向仓库原件
`crates/yeban-app/src/{bridge,scene,elements}.rs`。

```bash
WT=/Users/crow/work/music/yeban/.worktrees/app-binding
H=/Users/crow/work/music/.app-binding-harness
source "$WT/scripts/dev/local-env.sh"
# 1) 先让 yeban-model 可用（无重依赖 crate，本机允许）
bash "$WT/scripts/dev/cargo-local.sh" build -p yeban-model --locked
# 2) 用 rustc 直接编译仓库原件（零 Slint 编译，秒级）
DEPS="$WT/target/debug/deps"
CARGO_MANIFEST_DIR="$WT/crates/yeban-app" rustc --edition 2024 --test -D warnings \
  --crate-name yeban_app_local -L dependency="$DEPS" \
  --extern yeban_model="$DEPS/libyeban_model-610f97ad4a2723a8.rlib" "$H/lib.rs" -o "$H/run"
"$H/run"          # 31 passed
```

### 4.1 本机实测数字（`$H/run`，31 条判据全绿）

| 判据 | 类别 | 实测 |
| :--- | :--- | :--- |
| `two_projections_of_the_same_project_are_byte_identical` | 确定性 | demo/filled/empty 三个工程各投影两次，`canonical_bytes()` **逐字节相同**；指纹 `27fbb4701a135db0` / `c4cf9c2a3015b26b` / `0b4a22b4be528f95`（两次运行完全一致） |
| `tick_to_pixel_round_trips_in_both_directions` | 时钟 | `tpp ∈ {1,5,30,32,60,120,960}` × `px ∈ {0,1,2,29,30,31,1000,65535}` 双向往返全部等值；`tick_to_px(30,30) == 1` |
| `empty_project_projects_to_an_empty_view` | 空工程 | `YebanProjectV1::default()` → 0 轨道 / 0 剪辑 / 0 段落 / 0 场景 / 0 音符；标尺仍 16 条；与 `ViewState::empty()` 字节相同 |
| `absurd_tick_ranges_error_instead_of_overflowing` | 溢出 | `start=u64::MAX-1, dur=u64::MAX` → `Err(TickOverflow)`（不 wrap 不 panic）；`px_to_tick(u32::MAX,u64::MAX)` → `Err`；`tick_to_px(u64::MAX,1)` → `Err`；`tpp=0` → `Err`；分母 0 → `Err` |
| `demo_projection_reproduces_the_scene_constants` | 夹具 | 演示工程 `validate()==Ok`；投影**逐字**复现 `TRACK_NAMES` / `NOTE_ULIDS` / `CLIP_ULIDS` / `SECTION_NAMES` / `SCENE_NAMES` / `FADER_DB_LABELS` 与四个计数 |
| `filled_project_maps_every_model_field_the_view_consumes` | 字段映射 | `title`/`bpm`/`time_signature`/主总线分离/每轨 8 个字段/剪辑起止与车道/段落/场景/4 个音符身份/力度=100÷127 |
| `positions_are_integer_derived_and_bars_are_equidistant` | 位置 | 每个剪辑/段落的 x == `tick_to_px(start)`；小节线相邻差恒 = 128px；段落 x == 前面宽度之和 |
| `note_ulids_come_from_the_clip_pool_in_a_deterministic_order` | 顺序 | 音符身份按键序、无重复；音频片段不贡献音符 |
| `tempo_and_time_signature_projection_covers_the_boundaries` | 边界 | `999.00` / `20.00` / `7/8`（`bar_length_ticks=3360`）/ `NaN` → `bpm_millis=0` |
| `elements::registry_follows_the_projected_project` | **模型→注册表** | 演示工程 6 轨 ⇒ 有 `track-5-header`；`filled_project` 3 轨 ⇒ 无 `track-3-header`；`track-0-header.label` 含 `Lead`；**全表无一个标签含 `鼓`**；演示音符 ULID 全部不在 filled 注册表里 |
| `elements::slint_accessible_ids_and_registry_cover_each_other` | 双向契约 | 13 个 `.slint` 的 `accessible-id` 模板 ↔ 184 条注册表互相覆盖（**改完 .slint 仍然绿**） |
| `elements::model_driven_families_scope_is_exact` | **负向断言的收窄口径** | 8 个投影驱动族全部判为"模型驱动"；9 个仍是静态的部件（侧栏 / 混音台 / 设备机架 / 对话框 / 状态栏 / 走带 / 卷帘容器）全部**不**被判为模型驱动 |
| 其余 19 条 | — | scene / elements 的既有判据（断点表、ULID 形状、排序稳定性、动态区覆盖、`.slint` 清单 = ADR-0001 D2 …）全部保持绿 |

**注册表规模未变**：`ElementRegistry::from_view(&ViewState::demo())` = **184 条 / 14 个动态区**
（与 `docs/ledger/app-introspect-notes.md` §6.1 的实测一致），因此那套 Tier-1 判据的分母不变。

### 4.2 变异测试：**4 处注入 → 4 处变红 → 全部还原**

变异只作用在 harness 里的**副本**（`$H/mut/<name>/`），仓库文件全程未被改动；
每次变异后都重新跑仓库原件确认恢复为绿。

| # | 注入（任务建议的形态） | 变红的判据 |
| :-- | :--- | :--- |
| A | `tick_to_px` 改成**浮点累加**（`acc += 1.0/tpp` 逐 tick） | `tick_to_pixel_round_trips_in_both_directions`、`positions_are_integer_derived_and_bars_are_equidistant`（**2 红**） |
| B | 投影**忽略传入的工程**、改读 `demo_project()`（= "界面读 demo() 而不是工程"） | `filled_project_maps…`、`empty_project_projects…`、`note_ulids_come_from…`、`absurd_tick_ranges…`、`tempo_and_time_signature…`、`scene::from_project_propagates_projection_errors`、`scene::demo_scene_is_projected…`、`elements::registry_follows_the_projected_project`（**8 红**） |
| C | 轨道名**截断成首字符**（字段映射漂移） | `filled_project_maps…`、`demo_projection_reproduces_the_scene_constants`、`elements::registry_follows_the_projected_project`（**3 红**） |
| D | 规范字节里混进易变数据（调用序号） | `two_projections_of_the_same_project_are_byte_identical`、`empty_project_projects_to_an_empty_view`（**2 红**） |

> 变异 B/C 在 `elements::registry_follows_the_projected_project` 上变红，是 CI 侧核心判据
> （`project_projection_reaches_the_control_tree_and_the_pixels`）在**纯 Rust 侧的对应物**：
> 它断言的是"注册表/标签携带工程数据、且不含演示名"，与控件树判据同源。
>
> **额外证据（不是注入，是真红）**：核心判据自己在第 2 轮 CI 上真的红过一次 ——
> 因为它最后一处断言写反了（把"演示树里不该有 `track-3-header`"当断言，而演示工程有 6 条轨道）。
> `run 37229239490` 如实报 `test result: FAILED. 8 passed; 1 failed`。
> 这比任何注入都更能说明它**不是注释**：它抓到了作者自己的错。

### 4.3 本机**没有**验证的（交给 CI，逐条说清）

- `host.rs` / `main.rs` / `test_port_adapter.rs` 的**编译正确性**（含 Slint ⇒ 本机禁止编译）；
- `.slint` 的语法与语义（`for name[i] in model` / `.length` / `[length]` 数组属性的**编译**）；
- Tier-1 光栅化的真实像素（尺寸 / 非黑占比 / 颜色数 / PNG 字节 / 两次截图是否逐字节相同）；
- 运行时控件树里到底有哪些 ID、`track-{i}-header` 的 `label` 是不是工程名；
- `clippy --all-targets -D warnings`（含 `clippy::all` 里 rustc 抓不到的族）。

### 4.4 本机为**不能编译的那一半**补的两个静态证据

1. **`.slint` 属性/回调名静态对账**（`$H/slint_propcheck.py`）：对 13 个 `.slint` 的
   **73 个实例化点赋值**逐一核对"目标组件是否声明了该属性"（内建属性白名单外）。
   结果：**全部通过**。该脚本自身做过变异（把 `bar-positions` 写成 `bar-position`）⇒ 立刻报红。
2. **Rust setter ↔ `.slint` 属性名对账**：`host.rs` 里 22 个 `ui.set_*` 调用
   全部能在 `MainWindow` 找到同名 kebab-case 属性（无多无缺）；`ui/` 下**已无内联演示 ULID**
   （`grep 01J8Z5Q0R7K3M9X2V4B6N8P` 无命中）。
3. **命令行纯函数对账**（`$H/cli_check.rs`）：把 `main.rs` 里的 `parse_sample` 与
   `first_unknown_arg` **逐字**切出来编译执行，10 条判据全过。它抓到过一个真实的手滑：
   最初的"未知参数"扫描写成"任何不以 `--` 开头的参数"，于是 `yeban-app filled`
   （漏了 `--project-sample`）会被静默忽略并按默认样本启动 GUI。
   变异对照（把实现换回朴素版）⇒ 判据立刻红。
4. **`for` 形式对账**（`$H/slint_propcheck.py` 的追加检查，**第 1 轮 CI 变红之后补的**）：
   统计 `plain` / `item_and_index` / `index_only` 三种形态，并把 `index_only`
   （只有索引的 `for [i] in model`）判为**编译不过**。实测：`plain=17`、
   `item_and_index=11`、`index_only=0`。该检查能**复现**第 1 轮的失败
   （把 `for _[bar_index]` 改回 `for [bar_index]` ⇒ 立刻报红）。

---

## 5. 模型数据到达像素的证据（字段 → 控件树 ID → 截图区域）
> 以下数字为 **2026-10-05** CI 实测的历史记录（run 37229239490 / 37229660272，不随活尖端更新）；数值本身保留不动。

> **下面全部是在 CI 上真跑出来的**（run 37229239490 的 `rust (yeban-app)` 腿；
> 判据把实测值 `observe()` 到 CI 日志与 `target/ui-test-port/app-introspect-observations.txt`，
> 截图落进 artifact `ui-screenshots-yeban-app`）。
>
> 那一轮 `project_projection_reaches_the_control_tree_and_the_pixels` 在本节**全部断言上都是绿的**
> —— 它唯一失败的是最后一处**我自己写反的**断言（见 §6 第 2 轮），本节数字因此是可信的实测。

### 5.1 实测数字（run 37229239490）

```text
[model-binding] filled_project 投影: 轨道 3 条 / 段落 2 条 / 场景 1 条 / 剪辑 2 条 / 音符 4 个 / bpm 128.00 / 拍号 4/4
[model-binding] 运行时控件树 79 条; track-*-header=3, section-*-card=2, clip-*-header=2
[model-binding] 工程字段 TrackV3::name[0]="Lead"       -> 控件树 track-0-header.label="轨道 Lead"
[model-binding] 工程字段 TrackV3::name[1]="Bass"       -> 控件树 track-1-header.label="轨道 Bass"
[model-binding] 工程字段 TrackV3::name[2]="Aux Reverb" -> 控件树 track-2-header.label="轨道 Aux Reverb"
[model-binding] 状态 A (由 filled_project 驱动 / Arrangement):
                Tier-1 Golden: 1920x1080 (2073600 px), 非黑 2073600 (100%), 颜色 2825 种,
                PNG 6222418 字节, 指纹 a360802d81461bee
[model-binding] 状态 B (由 demo_project 驱动 / Arrangement, **同一个活窗口**):
                Tier-1 Golden: 1920x1080 (2073600 px), 非黑 2073600 (100%), 颜色 3074 种,
                PNG 6222418 字节, 指纹 ef5972f3ac60466f
（既有判据的）状态 A (Arrangement / 全展开 1920x1080): 颜色 3074 种, 指纹 ef5972f3ac60466f
状态 A 两次截图逐字节相同: true
控件树计数: 注册表 184 条 / 运行时 95 条 / 运行时有而注册表无 0 条 / 注册表有而运行时无 89 条
关键单例覆盖率: 39/39 = 100%（硬下限 90%）
重复族: track-*-header=6, note-*-rect=7, clip-*-header=3, velocity-*-bar=6,
        section-*-card=4, tab-*-button=3, sidebar-item-*=8, piano-roll-tool-*-button=5
[D24] 声学诊断卡(12 汉字) 648 px; 对照 status-bar-chord 213 px; 下限 150 px
[UI-MCP-003] 抖动未遮罩 0.991519 / 遮罩后 1.000000; 静态回归 1400x583 未遮罩 0.636304 / 遮罩后 0.636331
```

### 5.2 这些数字各自证明了什么

| 证据 | 数字 | 它排除了什么 |
| :--- | :--- | :--- |
| **族计数跟着工程走** | `filled_project` 窗口里 `track-*-header=**3**`（演示是 6）、`section-*-card=**2**`（演示是 4）、`clip-*-header=**2**`（演示是 3） | 排除了"界面里还写着 `for … in 6/4/3`" —— 规模现在由 `root.<数组>.length` 决定 |
| **标签里是工程数据** | `track-0-header.label == "轨道 Lead"`（Bass / Aux Reverb 同） | 排除了"标签仍来自内联演示常量" |
| **换工程 ⇒ 换像素** | `a360802d81461bee`(filled) ≠ `ef5972f3ac60466f`(demo)，同一进程/同一后端/同一字体 | 排除了"树变了但像素没变"（即没真接线到 `.slint`） |
| **投影复现了原演示渲染** | 同一窗口切回演示后指纹 `ef5972f3ac60466f` **等于**既有判据里那张演示截图的指纹 | 这是**最强的回归证据**：改成投影驱动之后，演示画面与改之前**逐字节相同**（既没有丢东西，也没有多东西） |
| **既有契约没被破坏** | 注册表 **184** / 运行时 **95** / 未登记 **0** / 单例覆盖 **39/39 = 100%** / 重复族 6/7/3/6/4/3/8/5 | 与 `app-introspect` 的实测**完全一致**：这次改造没有改变任何语义 ID 的集合 |
| **可重复** | 同一状态连续两次截图**逐字节相同**（`true`） | 光栅化仍是确定的 |
| **字体判据** | D24 汉字墨迹 648 px ≥ 150 | 界面上的汉字仍被真正栅格化 |

### 5.3 第 3 轮（净判决）复现了同一批数字

`run 37229660272` 的 `rust (yeban-app)` 腿（**success**）给出与第 2 轮**逐字相同**的观察值：

```text
running 53 tests  →  test result: ok. 53 passed; 0 failed
running 0 tests   →  test result: ok. 0 passed
running 9 tests   →  test result: ok. 9 passed; 0 failed      # Tier-1 判据（含本线核心判据）
[model-binding] 运行时控件树 79 条; track-*-header=3, section-*-card=2, clip-*-header=2
[model-binding] 状态 A (filled_project): 1920x1080, 非黑 2073600 (100%), 颜色 2825 种, PNG 6222418 字节, 指纹 a360802d81461bee
[model-binding] 状态 B (demo_project):    1920x1080, 非黑 2073600 (100%), 颜色 3074 种, PNG 6222418 字节, 指纹 ef5972f3ac60466f
[model-binding] 切换后运行时控件树 95 条; 工程驱动的树 79 条 —— 两者必须不同
控件树计数: 注册表 184 / 运行时 95 / 未登记 0 / 缺失 89;  关键单例覆盖率 39/39 = 100%
[D24] 汉字墨迹 648 px (下限 150);  状态 A 两次截图逐字节相同: true
```

⇒ 两个工程把同一棵界面渲染成**不同**的树（79 vs 95 条）与**不同**的像素指纹；
而"演示工程驱动的树+像素"与改造前的那张截图**完全一致**。
这正是本线的验收形态：**换 `YebanProjectV1` ⇒ 换像素，中间没有演示数据分支。**

### 5.4 artifact（人眼复核用）

`ui-screenshots-yeban-app`（CI 上传 30 天），本线新增两张：

- `app-model-driven-filled-project-1920x1080.png` —— 由 `yeban_model::samples::filled_project()` 驱动
- `app-model-driven-demo-project-1920x1080.png` —— 同一活窗口切回演示工程的结果
  （与既有的 `app-main-window-arrangement-full-1920x1080.png` 逐字节相同）

| 工程字段（`filled_project()`） | 控件树 ID | 断言 | 截图证据 |
| :--- | :--- | :--- | :--- |
| `tracks[0].name == "Lead"` | `track-0-header` | `label` 含 `Lead`，`role == list-item` | 状态 A（§6 数字）里轨道包头列第 1 行 |
| `tracks[1].name == "Bass"` | `track-1-header` | `label` 含 `Bass` | 同上第 2 行 |
| `tracks[2].name == "Aux Reverb"` | `track-2-header` | `label` 含 `Aux Reverb` | 同上第 3 行 |
| `sections["Intro"].name` | `section-0-card` | `label` 含 `Intro` | 画布顶部 20px 章节条左端 |
| `sections["Drop"].name` | `section-1-card` | `label` 含 `Drop` | 同一条的右半 |
| 摆放身份 `01J8ZQ…0050` / `…0051` | `clip-{placement_id}-header` | ID **由工程身份拼出**、可在树里寻址 | 车道 0 / 1 上的剪辑块包头 |
| `MidiNote::id`（4 个） | `note-{ulid}-rect` | 每个工程音符身份都能寻址 | 卷帘网格内的金色方块 |
| `MidiNote::velocity/127` | `velocity-{i}-bar` | 4 根柱与音符逐个对齐 | 卷帘底部力度泳道 |
| `bpm == 128.0` | （`transport-bpm-field` 的 `accessible-value`） | `get_bpm_display() == "128.00"` | 顶栏 BPM 字段 |
| `title == "Yeban Model Core Sample"` | — | `get_window_title()` 等于它 | 窗口标题 |
| **反证**：`scene::TRACK_NAMES`（`鼓`/`贝斯`…） | 由投影驱动的族（`track-*` / `section-*` / `clip-*` / `note-*` / `velocity-*` / `session-track-*` / `scene-launch-*` / `slot-*`） | **这些族的标签里一个演示名都不许出现** | 整张截图 |
| **反证**：`scene::NOTE_ULIDS` | `note-{演示ULID}-rect` | **不得出现** | 卷帘 |

> 负向断言**按族收窄**（`is_model_driven_id`）：侧栏资源库的静态条目里有
> `Sub Bass 低频` / `Night Pad 夜色铺底`，混音台通道条仍用演示名 —— 对整棵树做全局负向断言会
> **假红**。这一点在写判据时踩到过一次，已收窄并写进判据注释（§6 的未实现项同时登记了原因）。

「同一活窗口上换回演示工程 ⇒ 截图逐字节不同 + `track-5-header` 出现 / `Lead` 消失」
是同一判据里的第二条独立证据（同一进程、同一后端、同一字体 ⇒ 排除了环境差异）。

---

## 6. CI 判决

> 未读到的判决一律记 `pending`。

| 轮 | commit | run | 结论 | 说明 |
| :-- | :--- | :--- | :--- | :--- |
| 4（docs-only） | `5484edd` | [37230046648](https://github.com/gradetwo/yeban/actions/runs/37230046648) | **success** | 只改本文件 ⇒ `plan` 判"受影响集合为空"，`rust (workspace 全量)` 与 `rust (矩阵腿)` 都按设计**跳过**；`checks` / `lockfile` / `deny` 绿。这一轮**没有**代码读数（设计如此，见 §6.3）。 |
| 3 | `5a89b60` | [37229660272](https://github.com/gradetwo/yeban/actions/runs/37229660272) | **success（本线的净判决）** | `checks` / `lockfile` / `plan` / `deny` 全绿；**`rust (yeban-app)` = success（3m33s）**：`cargo clippy -p yeban-app --all-targets --locked -- -D warnings` **零告警**，随后 `cargo test -p yeban-app --all-targets --locked` 三个目标分别是 **`53 passed`**（单元：`bridge`/`scene`/`elements`/`input` 的 31 条 + 既有 22 条）、**`0 passed`**（bin，无测试）、**`9 passed`**（Tier-1 判据，含本线新增的核心判据与既有的 8 条）。`rust (workspace 全量)` 被 `plan` **跳过**（受影响集合只有 `yeban-app`）—— 因此"全量腿也绿"这一条**不**由本线这一轮证明，如实登记在 §9 needs。 |
| 2 | `b97202c` | [37229239490](https://github.com/gradetwo/yeban/actions/runs/37229239490) | **failure（`rust (yeban-app)`：8 判据绿 / 1 判据红，红的是我自己写反的断言）** | **`.slint` 全部编译通过**（第 1 轮的 3 处语法错误已修），`clippy -p yeban-app --all-targets -D warnings` **绿**；`cargo test -p yeban-app --all-targets` 里 **27 条本机判据 + 8 条 Tier-1 判据全绿**，只有本线新增的核心判据在**最后一处**断言上 panic：`filled_project 只有 3 条轨道 ⇒ 切回演示前后都不该有第 4 条` —— 该断言写反了（演示工程有 **6** 条轨道，切回演示后 `track-3-header` **本来就应该存在**）。§5.1 的全部数字与 §5.2 的全部结论都来自这一轮（它们在该判据里位于该断言**之前**，全都通过）。修复见第 3 轮：把"工程树不该有 `track-3-header`"与"演示树必须有 `track-3-header`"分开写，并加一对**逐族计数 == 工程规模**的断言（3/2/2 与 6/4/3）。 |
| 1 | `1fd3f23` | [37228953370](https://github.com/gradetwo/yeban/actions/runs/37228953370) | **failure（唯一的红点是我的，已定位并修掉）** | `checks` / `plan` / `lockfile` / `deny` 全绿；`rust (workspace 全量)` 的 `clippy --workspace -D warnings` 死在 **`build.rs` 的 Slint 编译**：`session_view.slint:62` / `arrangement_view.slint:94` / `piano_roll.slint:191` 三处 `for [idx] in <model>`（**只有索引**的循环）→ `Parse error` + `Syntax error: expected ';'`（同一文件后面的 "expected a top-level item" 是级联）。`rust (${{ matrix.crate }})` 被 plan 判为"受影响 crate 集合为空"而跳过（`.github/workflows/ci.yml` 的矩阵腿在 `rust (workspace 全量)` 变红时不会给出独立读数）。 |

### 6.1 第 1 轮暴露的上游事实（**新发现，值得写进 ADR-0001 D18 一族**）

**Slint 1.18.1 不接受"只有索引"的 `for [idx] in <model>`。**

- **症状**（可复现）：`for [bar_index] in root.bar-positions : Rectangle {` →
  `ui/workspace/arrangement_view.slint:94: Parse error` 与
  `94:59: Syntax error: expected ';'`；解析器随后把后续元素当成顶层项，于是同一个文件里
  出现第二条"expected a top-level item such as a component, a struct, or a global"（**级联，不是第二个错**）。
- **为什么之前会写错**：`i-slint-compiler-1.18.1/parser/element.rs:307-312` 的
  `parser_test` doc 注释里**明文列了** `for [idx] in mm: Elem { }` 这一形态。
  但那只是解析器的语法糖注释，**真实语法要求先有声明标识符**：
  `parse_repeated_element` 里 `DeclaredIdentifier` 与 `RepeatedIndex` 虽然都是可选的
  （`object_tree.rs:2941-2952` 用 `unwrap_or_default()`），但发布版的行为是
  "只有索引" 直接语法错误。
- **上游的正向证据**（写代码前应当先查它）：`tests/syntax/basic/for.slint:20` 用的是
  `for xx[idx] in zz: Hello {`；`tests/syntax/layout/grid_layout_properties.slint:121/146/164`
  用的是 `for _[idx] in 5: Text {` —— 也就是说**声明标识符可以是 `_`**。
  整个 `tests/syntax/` 里**没有**任何 `for [idx] in ...` 的用例。
- **本线的修法**：四处 `for [x] in model` → `for _[x] in model`（语义完全不变：
  `_[idx]` 里的 `idx` 就是索引，0 起）。
- **教训（与方法论有关）**：parser 的 `parser_test` doc 注释**不是**语法契约；
  要判断一个写法能不能编译，应当去读 `tests/syntax/**` 的**可编译夹具**，
  或者用发布版编译器真跑。本机不编译 Slint，所以本线把这条降级成一条**文本层静态检查**
  （§4.4 第 3 条），它能复现第 1 轮的失败。

### 6.2 第 2 轮关闭掉的"未知项"（第 1 轮被解析错误盖住的东西）

第 2 轮的读数把这批一次性关掉（**全部为绿**）：

- `.slint` 的语义与类型检查：`[length]` 数组属性、`root.<数组>.length`（**不带括号** ——
  上游 `tests/syntax/basic/expected_type.slint:53` 明文写着 `length` 是属性不是方法，
  `arr.length()` 是 `error{The expression is not a function}`）、数组属性转发
  （`tracks: root.track-names`）、`168px + <length>`、`56px * root.clip-lanes[i]`（**S0 `ee7fad5` 更正**：该注入已删除，行几何现由投影注入的 `clip-ys` / `clip-heights` 供）、
  `128px * root.tracks.length` —— **全部编译通过**；
- `host.rs` / `main.rs` / `test_port_adapter.rs` 的编译与 `clippy -D warnings` —— **绿**；
- 运行时控件树的内容与 Tier-1 像素 —— 见 §5.1/§5.2。

---

### 6.3 本线自己的读数纪律

- 第 1 轮的红点是 **`.slint` 解析**（`for [i] in model` 不合法）——
  本机无法编译 Slint，这一条只能由 CI 判；本线据此补了一条**能复现它**的文本层检查（§4.4 第 4 条）。
- 第 2 轮的红点是**我自己写反的断言** —— CI 一读就定位到行号与消息，第 3 轮一次修完。
- 第 3 轮 = `success`，且数字与第 2 轮**逐字相同**（说明第 2 轮的观察值不是巧合）。
- **本文件本身的提交（docs-only）没有单独的代码判决**：按 `scripts/dev/changed-crates.py` 的推导，
  只改 `docs/` 的提交不会触发 `rust` 矩阵腿。因此本线的**代码判决锚定在 `5a89b60` /
  run 37229660272**，而不是某个只改 notes 的后续提交。

## 7. 边界（本线**不做**什么）

1. **不做 UI→模型的写入**：本线只做单向投影 + 注入。任何反方向的编辑都必须经过
   `yeban-model` 的 `Op` 与 `yeban-engine` 的调度，本线不提供"读回 UI 状态"的入口。
2. **不给位置做浮点**：包括"为了好看"的居中、动画插值 —— 那属于渲染层，不属于投影层。
3. **不发明 `[MODEL-AST-006]`**：规范里该编号缺号（`AGENTS.md` §4.1），本线不使用。
4. **不改根级共享文件**：`Cargo.toml` / `.github/**` / `scripts/**` / `deny.toml` /
   `docs/DEVELOPMENT_LEDGER.md` / `docs/adr/**` / `schemas/**` 全部未动；
   `Cargo.lock` 与 `docs/ledger/dependency-licenses.md` 因依赖图变化按纪律重生成（§1）。
5. **不改其它 crate**：`yeban-model` 只读；`yeban-ui-test-port` 只作为 dev-dependency 使用。
6. **不声称"界面好看"**：本线证明的是"数据真的从模型流到了像素"，不是视觉质量。

> **追加（集成者代记，第 7 轮）**：本线 §10 里"没有打开文件路径 / 不引入 `serde_json`"那条**前半句已过时** ——
> `line/app-cli` 已落地打开文件路径（`crates/yeban-app/src/open.rs` 的 `open_project_document_file`
> 与 CLI 的 `--open <path>`，容器拒绝原因原样上报、**不会**退化成空工程）。
> **后半句仍然成立且被刻意保持**：裸 JSON 的支持**没有**引入 `serde_json`，
> 手法是"在内存里包一层容器再交给权威读取器 `read_project_container`"。
> 另：`--save-as` 走的是 `ARCH-SEC-004` 原子落盘，与本线"不做 UI→模型写入"的边界不冲突
> （它是**文件**操作，不是界面回写）。

---

## 8. 未实现项（历史记录 + 已关闭登记，如实登记，**不是**静默降级）

| # | 未实现 | 现状 | 归属 / 阻塞 |
| :-- | :--- | :--- | :--- |
| 1 | **MIDI 音符的 tick 位置渲染** | 已关闭（2026-12-07 活尖端复核）：音符位置已由投影从 `start_tick`/`pitch` 整数推导 —— `piano_roll.slint` 消费注入数组 `note-positions[i] = tick_to_px(start_tick)` 与 `note-ys[i] = PITCH_LANE_HEIGHT_PX × pitch_lane(pitch) + NOTE_INSET_Y_PX`（`host.rs` 注入，`bridge::note_positions()`）；旧的按序号排布的索引布局已不存在 | 已关闭；视口裁剪与当前编辑片段作用域见 §8 第 2 项（仍未实现） |
| 2 | **卷帘的作用域** | 注入的是**片段池的全部 MIDI 音符**，不是"当前编辑片段" | 需要会话运行态里的"当前片段"（`MODEL-ISO-001`），本线不发明 |
| 3 | **混音台通道条** | 已关闭（2026-12-07 活尖端复核）：`mixer_console.slint` 已按 `track-names` 驱动 —— `for track_name[track_index] in root.track-names`（`host.rs` 注入），`for track_index in 6` 与内联 `FADER_LEVELS` 已不存在 | 已关闭（通道条规模与名称驱动部分）；电平来源见 `[ARCH-UI-002]` |
| 4 | **轨道色标** | 已关闭（2026-12-07 活尖端复核）：`app.slint` 已消费 `track-colors` —— 声明 `in-out property <[color]> track-colors` 并转发，`host.rs` 经 `write_colors_if_changed` / `set_track_colors` 注入投影的 `view.track_colors()` | 已关闭 |
| 5 | **自动化曲线 / 宏 / 设备链** | 已关闭（2026-12-07 活尖端复核）：自动化曲线此前已进视图；宏已投影（`ViewState::macros` 逐条投影 `TrackV3::macros`）；设备机架已由 `ViewState::devices` 驱动（`device_rack.slint` 按注入的 `device-names` 渲染，`host.rs` 注入，`scene::DEVICE_NAMES` 常量已不再使用）。原“全部未进视图”表述已过时 | 已关闭 |
| 6 | **走带位置 / 当前分支** | 已关闭（2026-12-07 活尖端复核）：走带时间码已由 `view.timecode_at` 计算（`bridge::timecode_at` 按 tick 整数换算小节/拍/拍内 tick，`host.rs` 经投影的 `TransportMeterMap` 取值）；分支名已由宿主注入（`host::apply_branch_name` / 撤销显示）；`SESSION_TIMECODE` / `SESSION_BRANCH_NAME` 占位常量已不存在 | 已关闭 |
| 7 | **拖拽 / 吸附 / 循环选区编辑** | 剪辑拖拽已落（吸附复用 `ROLL_SNAP_GRID_TICKS`）；循环选区**未实现**：模型没有走带循环字段（`LoopConfig` 只住 `ClipPlacement`），`Op` 也无对应变体，固定 2–6 小节的标尺骨架已作为假读数删除（2026-10-30） | `[UI-NOTE-003]` 工具矩阵 + 指针捕获状态机（规范 §6.1）；循环选区另需模型字段 + `Op` + ADR |
| 8 | **`.yeban` 容器加载** | 已关闭（2026-12-07 活尖端复核）：`--open <path>` 文档打开路径已实现（`crates/yeban-app/src/open.rs`，`line/app-cli` 落地；打开真实 `.yeban` 容器并驱动界面，容器拒绝原因原样上报，不退化成空工程）；`--project-sample` 仍为未给 `--open` 时的内置工程选择 | 已关闭；裸 JSON 不引入 `serde_json` 的纪律不变（见 §7 追加） |
| 9 | **预览 `.slint` 不再自足** | 数组默认值改成 `[]` 之后，单独预览 `app.slint` 会看到空轨道/空卷帘 | 这是"只有一个事实源"的**代价**，与 `docs/ledger/ui-shell-notes.md` pending 4 的原计划一致（"改成 Rust 侧 ModelRc 单向注入, `.slint` 里只留空数组"） |
| 10 | **`slint::platform::set_platform` 每线程仅一次** | 三条 Tier-1 判据各自新建 `LivePort`；libtest 默认一测一线程（CI 实测通过）。若有人用 `--test-threads=1` 跑，第 2 条起会拿到 `PlatformUnavailable` | 既有约束（本线之前就有 2 条）；已在此登记 |

---

## 9. needs（需要别人做 / 需要人类裁决）

1. **`mixer_console.slint` 的轨道驱动**：把 `for track_index in 6` 换成投影注入后，
   `FADER_LEVELS` 必须换成 `[ARCH-UI-002]` 的 SPSC 电平；这是**另一条线**（engine + mixer UI）。
   本线只登记，不动它。
2. **`TrackV3::color` 的消费方式**：`[color]` 数组 + Rust 侧十六进制解析，还是 Slint 侧解析？
   需要一次 ADR 级的取舍（建议 Rust 侧，理由：解析失败必须可判据化）。
3. **当前编辑片段的作用域**（§8.2）：`YebanProjectV1` 里没有"选中片段"，
   需要 `SessionRuntimeState`（`MODEL-ISO-001` 的第二层）—— 属模型/引擎线。
4. **`docs/ledger/ui-shell-notes.md` 的 pending 4/5 可以关掉**：
   "数组属性未从 Rust 注入"与"演示 ULID / 轨道名在两处重复"**已由本线解决**
   （`ui/` 下已无内联演示 ULID；arrangement/session/piano-roll 的规模由工程决定）。
   建议集成者在合并时更新那两条。
5. **`docs/DEVELOPMENT_LEDGER.md`**：建议把"UI 完全无模型绑定"的条目改成
   "默认视图已由 `YebanProjectV1` 驱动；混音台与设备链待接"。
6. **"全量腿"这一轮没有读数**：`rust (workspace 全量)` 被 `plan` 按受影响集合跳过
   （本线只动 `crates/yeban-app/**` + `Cargo.lock` + 许可清单）。
   本线的绿是**矩阵腿**（`rust (yeban-app)`）的绿。若要一次"全量腿也真跑"的读数，
   需要集成者用 `gates-manual.yml` 的 `force_full`（手动档）或在下一次根级文件变更时顺带覆盖。
   在此之前不把"全量绿"写成已证事实。

## 10. TODO(hoist)

1. **hoist → ADR-0001**：本线的"投影层必须零 Slint 依赖 + 整数位置 + `Result` 溢出语义"
   是一条可复用的架构约束（任何 UI 线都会遇到），建议提升为一条 D 编号裁决。
   要点：① 位置一律整数 tick 派生；② 投影返回 `Result` 而不是饱和；
   ③ 注入实现只能有一份（`host.rs`），`main.rs` 与判据共用。
2. **hoist → `docs/DEV_WORKFLOW.md`**：本机验证"含 Slint 的 crate"的正确姿势 ——
   把**纯计算模块**切出来，用 `rustc --edition 2024 --test -D warnings` + `#[path]` 指向仓库原件；
   外加两个**文本层**静态对账（`.slint` 属性名、Rust setter ↔ `.slint` 属性）。
   这已经是第 3 条线（`ui-test-port` / `render-master` / 本线）用同一手法，值得写成方法。
3. **hoist → `docs/ledger/app-introspect-notes.md` §6.1 的数字**：注册表仍是 **184 条 / 14 动态区**，
   但它的**构造方式**已从"硬编码常量"变成"投影构造"。数字没变，语义变了 —— 建议在那份 notes 里注明。

---

## 11. 关闭登记：`tracks[*].kind` → 图标位（2026-11-08，`[PATCH UI-TRACK-KINDS-01]`）

> 本仓纪律：**带日期的记录只追加、不改写**。上表第 49 行的
> `| tracks[*].kind | … | —（待接图标位） | … |` 是当时的历史结论，原文保留不动；
> 这一节把它**关闭**，不涂抹它。

**结论**：`tracks[*].kind` 现在**已接到界面**。补的是「底层已有、只差注入」的一条线 ——
`bridge::ViewState::track_kinds()` 早就把每轨类型（`midi` / `audio` / `aux-return`）投影成
`Vec<&'static str>`，`ViewState::TrackView.kind` 也一直在 `canonical_lines()` 的 `kind=` 里；
缺的只是**没有任何一条属性把这份读数送进 Slint**。

| 环节 | 落点 | 性质 |
| :--- | :--- | :--- |
| 唯一真相源 | `bridge::ViewState::track_kinds()`（`TrackView.kind` 的投影） | 既有，未改 |
| 唯一写者 | `host::apply_view` → `ui.set_track_kinds(static_strings(&view.track_kinds()))` | 新增 1 行 setter |
| 窄转换 | `host::static_strings(&[&str])`（`strings(&[String])` 的签名一位未动） | 新增 1 个私有 helper |
| 根声明 / 转发 | `app.slint` 的 `in property <[string]> track-kinds` → `ArrangementView.track-kinds` | 新增 2 行 |
| 子组件声明 | `arrangement_view.slint` 的 `in property <[string]> track-kinds` | 新增 1 行 |
| 消费点 | 包头左沿 3px 类型色带 / 2px 顶边 / 36×18 类型徽标（`MIDI` / `AUD` / `AUX`） | 3 个**纯视觉**节点 |

**边界（如实登记，⛔ 不夸大）**：

1. 三个消费节点**全部纯视觉**：无 `accessible-id`（不进 `ui/tree` 控件树）、无 `TouchArea` /
   `clicked` / `callback`（不改命中测试与活文档计数）、不动包头的
   `accessible-label: "轨道 " + track_name`、不把 `selected-track-id` 引入可见样式、
   不用全界面唯一强调色令牌。⇒ `pane_no_overlap` / `elements` 注册表 / `track_selection` /
   `theme_selection` 的既有判据口径一位未动。
2. `track-kinds` **只**转发给 `ArrangementView`，⛔ 不进 `ConsoleTabs → MixerConsole` 的
   两级注入集合（那两级的「集合逐条对齐」判据不认它，混进去会红）。
3. `visible` 用「下标 + 非空」双守卫：`track-kinds` 未注入或与 `tracks` 不等长时整组不画
   ⇒ 单独预览 `.slint`（空数组）不会伪造任何类型读数。
4. **未接的部分**：`session_view.slint` 的列头、混音台通道条、剪辑片段块仍不区分轨道类型
   （本轮 ROI 只改编曲包头这一处「每个轨道的视图」；session 列头有
   `fabricated_state_honesty` 的逐字底色判据，改动面更大，留待独立切片）。
5. **像素**：注入工程的默认帧里这 3 个节点可见且未被遮罩 ⇒ 4 张 arrangement / model-driven
   Linux golden 确定性过期，`session-full` 逐字节不变。本机按 `AGENTS.md` §5.2 **未重录**，
   待重录声明见 `crates/yeban-app/tests/golden/linux/MANIFEST.txt` 末尾（2026-11-08）。
6. 判据：`tests/track_kinds_wiring.rs`（3 条：运行时逐字对账 / 声明面闭环 / 纯视觉边界）、
   `tests/perf_draw_budget.rs` 的 `APPLY_VIEW_WRITE_SITE_BUDGET` 102 → 103 与
   `array_instance_addrs` 清单补 `track-kinds`（`PER_FRAME_ARRAY_REWRITE_BUDGET` 仍 58，
   实测 55 ≤ 58）。
