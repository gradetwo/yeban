# 自动化包络绘制与编辑面盘点

> 只读审计，不改代码。基线为核查时 origin/main 活尖端（见下方 RECEIPT 块）。
> 审计范围：自动化包络（音量 / 声像 / 效果参数）的绘制、节点编辑与显示切换。
> 方法：文本搜索 + 静态阅读 + 只读命令；未编译、未跑测试套件（核查日志见交付 bundle 内的
> evidence-audit-20261130.log）。
>
> ⚠ 历史注记（T-FIX-2019729，2026-12-15）：本文是 dated 审计件，正文所有
> `文件:行号` 均为审计时点（2026-11-30，基线见下方 RECEIPT 块）的读数，
> 此后代码漂移使多处行号已失效——例如 §1 记 `CurveType` 在
> `crates/yeban-model/src/music.rs:106-116`、§3 记循环切换在
> `crates/yeban-app/src/bridge.rs:8496-8560`，现行位置均已不在该处。
> 定位一律以符号名为准（`CurveType`、`cycle_automation_curve_ops` 等），
> 不要按本文行号找代码，也不要追逐漂移改写历史行号。

```
RECEIPT
base: 7284085640440e97912d97f05a31aeeeed30c010
branch: main
commit: 60830bd172381276be3c069be304304387b7b6c5
box: local
fmt: not-run (read-only audit; no code changes)
clippy: not-run (read-only audit; no code changes)
tests: not-run (read-only audit; no code changes)
logs: evidence-audit-20261130.log
flags: read-only
```

## 0. 结论总览

自动化包络在模型层是完整的第一等概念，在 GUI 里绘制与节点编辑也基本完整，
但**显示切换面只有一把全局开关**，且存在两处 GUI 入口缺失（F1、F3），
其中 F1 是一条 GUI 内走不通的死路：没有任何 GUI 入口能为一条轨道建出第一条泳道，
也打不开录制写模式。

计数汇总（目标 × 面；✓ 已实现 / ◐ 部分 / ✗ 未实现）：

| 目标 | 绘制 | 节点编辑 | 显示切换 |
| --- | --- | --- | --- |
| 音量 TrackVolume | ✓ | ✓ | ◐ 仅全局开关 |
| 声像 TrackPan | ✓ | ✓ | ◐ 仅全局开关 |
| 效果参数 DeviceParam | ✓（取值域自适应） | ✓ | ◐ 仅全局开关 |
| 发送增益 SendGain | ✓ | ✓ | ◐ 仅全局开关 |
| 宏 Macro | ✓ | ✓ | ◐ 仅全局开关 |
| MIDI CC MidiCc | ✓ | ✓ | ◐ 仅全局开关 |

说明：简报点名的三类（音量 / 声像 / 效果参数）之外，模型另有 SendGain、Macro、
MidiCc 三种目标（见 §1），绘制 / 编辑 / 切换三面与前三类共用同一套实现，
故一并盘点。六类目标在三个面上共 18 格：已实现 12 格、部分实现 6 格、未实现 0 格
（“部分”全部落在显示切换面：只有全局开关，见 §4）。

另有 8 条发现（§5）：F1、F2、F3 为真实缺口（写成可直接立 issue 的条目）；
F4、F8 为体验缺口；F5、F7 为已登记的已知风险（引用，不重复立项）；
F6 为小瑕疵。

## 1. 模型面：六种目标、四种曲线、单一求值入口

- 目标枚举共六个变体，全部挂在轨道上（`crates/yeban-model/src/automation.rs:74-77`，
  `track_id()` 的 match 列出 `TrackVolume | TrackPan | SendGain | DeviceParam | Macro | MidiCc`）。
  泳道存于 `TrackV3::automation_lanes`（`crates/yeban-model/src/project.rs:929-953`，
  `AutomationLane` 字段：`target`、`points: BTreeMap<EntityId, AutomationPoint>`、
  `read_enabled: bool`、`write_mode: AutomationWriteMode`、`domain: Option<AutomationValueDomain>`）。
- 固有取值域（`crates/yeban-model/src/automation.rs:101-116`，`nominal_domain`）：
  音量 / 发送增益 −60..+12 dB；声像 −1..+1；宏 0..1；MIDI CC 0..127；
  **效果参数 DeviceParam 返回 None（“取域不可知”）**，界面用曲线自身最值自适应或用泳道显式
  `domain` 覆盖。原文摘录：`Self::DeviceParam { .. } => return None,`。
- 曲线形状共四种（`crates/yeban-model/src/music.rs:106-116`，`CurveType`）：
  `Linear`（默认）、`Exponential`、`Logarithmic`、`SCurve`。求值口径：
  区间外保持、不外推；段内 `a.value + (b.value − a.value)·u`，`u = a.curve.ease(t)`
  （`crates/yeban-model/src/automation.rs:22-48`）。
- 求值唯一入口 `YebanProjectV1::automation_value_at` / `AutomationLane::value_at`
  （`crates/yeban-model/src/automation.rs:1-16`）；遮蔽语义：有自动化值时静态值被遮蔽，
  无值时退回静态值；Macro 泳道是偏移而非遮蔽。
- 写模式四种（`crates/yeban-model/src/project.rs:890-900`）：
  `Off`（默认，不录制）、`Write`、`Touch`（仅触碰时写）、`Latch`（一直写到显式停止）。
- 目标对账入口 `AutomationTarget::validate_against`
  （`crates/yeban-model/src/automation.rs:126-194`）：音轨不存在、路由边不存在、
  设备槽位 / 参数下标越界、宏下标越界均给具体错误。

## 2. 绘制面：每条泳道一条折线，描边 1.5px，无填充、无点标记

投影入口 `project_lanes` / `project_lanes_with_rows`
（`crates/yeban-app/src/automation.rs:862-960`）：投影**全部**非主总线轨道上的**全部**泳道，
轨道按 `display_track_ids` 顺序、轨道内按 `AutomationTarget::Ord` 顺序；无泳道的轨道直接跳过。

### 2.1 带几何：多条泳道平分固定行高

- 带高 = `(行 stride − 2 × 2px) / 泳道数`
  （`crates/yeban-app/src/automation.rs:933-936`；`AUTOMATION_BAND_INSET_PX = 2.0`，
  同文件 `:111`）。行高本身不随泳道数增长：`track_rows` 用每轨布局高度，
  默认 56px，下界 44px、上界 320px
  （`crates/yeban-app/src/bridge.rs:1322-1352`，`DEFAULT_TRACK_HEIGHT_PX = 56`、
  `MIN_TRACK_HEIGHT_PX = 44`、`MAX_TRACK_HEIGHT_PX = 320`）。
  算例：默认行高 56px 时 1 条泳道带高 52px；3 条 ≈ 17.3px；12 条 ≈ 4.3px。
- 折线顶点：首点之前画保持平线（从 tick 0 起）、采样点本身、相邻两点之间每段 8 个缓动细采样
  （`AUTOMATION_EASE_SAMPLES_PER_SEGMENT = 8`，同文件 `:120`；`sample_vertices`，`:641-712`）。
  细采样值走模型求值入口，不另写插值。
- 折线 → Slint `Path` 命令：`M x y L x y …`，坐标 `{:.2}` 定点格式
  （`path_commands`，`crates/yeban-app/src/automation.rs:716-732`）。

### 2.2 Slint 渲染：描边、无填充、无圆点

- 每条泳道一个 `Rectangle` + 一个 `Path`
  （`crates/yeban-app/ui/arrangement.slint:2226-2266`）：
  `stroke: read-enabled ? Tokens.gold-bright : Tokens.ink-2`（读关的泳道变灰）、
  `stroke-width: 1.5px`、`fill: transparent`（无填充）。
  另有独立标签层（同文件 `:2702-2740`）：轴标签（单位 + 量程，自适应时带“自适应”）、
  角标（读关显示“读关”；写模式非 Off 时显示“● 触碰/写入/…”）。
- **采样点没有视觉标记**：Slint 树里没有任何圆点 / 菱形 / 方块画采样点
  （证据：`crates/yeban-app/ui/` 内与 automation 相关的元素只有上述 `Path` 与
  `TouchArea`；`AutomationLaneView.points`（`point_vertices` 的产物）在生产路径只被
  判据与命中检测消费，未进任何 Slint 绑定）。点只能从折线拐角推断位置。见 F2。
- 标签跟随播放头：泳道标签带单位与播放头处当前值
  （`crates/yeban-app/src/automation.rs:356-381`，`label_at_cursor` /
  `labels_at_cursor`；判据 `crates/yeban-app/tests/automation_labels_follow_playhead.rs`）。
- 缩放：横向缩放即 `ticks_per_pixel`（夹在 1..960，`crates/yeban-app/src/bridge.rs:202-224`），
  折线随缩放重投影；`Path` 用 `viewbox-x: scroll-x` 做滑窗口
  （`crates/yeban-app/ui/arrangement.slint:2246-2253`）。
- 层叠：泳道画在片段**之下**（T-FIX-968），片段本体点击优先于泳道手势
  （`crates/yeban-app/ui/arrangement.slint:2220-2226` 注释；T-FIX-714 命中裁决）。

### 2.3 各目标绘制差异

| 目标 | 轴标签 / 域 | 名称来源 |
| --- | --- | --- |
| 音量 | dB，−60..+12 | 固定“音量” |
| 声像 | 双极，−1..+1 | 固定“声相” |
| 效果参数 | Native，自适应（域未知时） | 设备参数名；查不到时回退“设备 N 参数 M” |
| 发送增益 | dB，−60..+12 | “发送 {edge_id}” |
| 宏 | 归一化 0..1 | 宏名；查不到时回退“宏 N” |
| MIDI CC | Native，0..127 | “CC {编号}” |

名称口径唯一实现 `target_label`（`crates/yeban-app/src/automation.rs:734-774`）；
域口径见 §1（`lane_domain`，同文件 `:541-606`）。

## 3. 节点编辑面：单击增改、拖动移点、Alt 删、Ctrl 切曲线

宿主接线四条（`crates/yeban-app/src/host.rs:2460-2760`，
`wire_automation_lane_click` / `wire_automation_lane_drag` /
`wire_automation_lane_cycle_curve` / `wire_automation_lane_delete`，
注册于 `:39373-39376`）。手势分发表（`crates/yeban-app/ui/arrangement.slint:2375-2392`）：

| 手势 | 行为 | 落点 Op | 证据 |
| --- | --- | --- | --- |
| 单击（无修饰键） | 8px 容差内命中既有点 → 原位改值；否则新建点（曲线 Linear） | `Op::SetAutomationPoint`（自带撤销） | `crates/yeban-app/src/bridge.rs:8418-8496`，`automation_lane_click_ops` |
| 拖动既有点 | 横向改 tick、纵向改值，松手提交恰好一条 `SetAutomationPoint`，拖动期间不改工程 | 同上（`point_id` 不变，`curve` 不变） | `crates/yeban-app/src/bridge.rs:8316-8376`，`automation_lane_drag_ops`（T-FIX-1437） |
| Alt + 单击 | 删除该 tick 的点（只按 tick 命中，不读 click_y） | `Op::RemoveAutomationPoint`（自带 `previous_point`） | `crates/yeban-app/src/bridge.rs:8377-8418`，`delete_automation_point_ops`（T-FIX-1436） |
| Ctrl + 单击 | 只切既有点曲线：Linear → Exponential → Logarithmic → SCurve → Linear；tick / value / id 不变；未命中响亮拒绝 | `Op::SetAutomationPoint`（仅 `curve` 变） | `crates/yeban-app/src/bridge.rs:8496-8560`，`cycle_automation_curve_ops`（T-FIX-715） |

补充口径（逐项核实）：

- 命中容差：8 像素换算成 tick，容差内取最近点，平局按 `EntityId` 决胜
  （`crates/yeban-app/src/bridge.rs:8256-8280`，`nearest_point_in_tolerance`；
  拖动命中另要求 y 方向 8px 内，`automation_lane_drag_hit`，`:8281-8316`）。
- **无网格吸附**：单击与拖动都用 `px_to_tick` 直接换算，不调 `snap_tick`
  （`crates/yeban-app/src/bridge.rs:8418-8496` 与 `:8316-8376` 全文无 snap 调用；
  `snap_tick` 只在 `ViewState::snapped_tick_at` 供其它面使用，同文件 `:1025-1043`）。见 F4。
- **无键盘 / 数值输入改值入口**：`crates/yeban-app/src/input.rs` 内 automation 相关键位
  只有 `ToggleAutomation`（Ctrl+Shift+A，见 §4）；无逐点微调、无双击输值框
  （`crates/yeban-app/ui/arrangement.slint` 内泳道区无 `double-clicked` 接点编辑）。
- 新点自动建泳道：`SetAutomationPoint` 在目标上无泳道时自动建一条默认泳道
  （`crates/yeban-model/src/ops.rs:1424-1427` 注释；apply 见 `:2787-2829`），
  删空最后一点时泳道自动收回（`:2829-2843`）。
- 录制写模式：推子 / 声像 / 设备参数拖动时会调 `record_automation_touch_ops`
  （`crates/yeban-app/src/host.rs:3599` 音量、`:3927` 声像、`:6782` 设备参数），
  但该函数要求泳道已存在**且**写模式非 Off，否则返回空
  （`crates/yeban-app/src/bridge.rs:8606-8632`）。写模式能否在 GUI 打开见 F1。
- 非 GUI 编辑入口（完整性）：MCP `yeban_edit_automation`（写：一个点 = 一条
  `Op::SetAutomationPoint`，`crates/yeban-mcp/src/domain/automation.rs:24`、`:871`）；
  TUI `add_automation_point_at_cursor`（`crates/yeban-tui/src/app.rs:4048-4054`）。
- 判据覆盖（app 侧 12 个 automation 相关测试文件）：
  `automation_lane_wiring.rs`、`automation_point_delete.rs`、`automation_point_drag.rs`、
  `automation_recording_and_controls.rs`、`automation_unapplied.rs`、
  `automation_write_modes_off_touch.rs`、`automation_labels_follow_playhead.rs`、
  `device_param_automation_export.rs`、`pan_automation_export.rs`、
  `pan_automation_monitor.rs`、`send_gain_automation_export.rs`、
  `volume_automation_export.rs`；模型侧 `crates/yeban-model/tests/automation.rs`、
  `automation_point_boundaries.rs`。
  渲染落地点：离线导出对音量 / 声像 / 设备参数 / 发送增益各有 export 判据
  （上列 `*_export.rs`）。

## 4. 显示切换面：只有一把全局开关

- 唯一开关：`automation-visible`，入口二选一 —— 快捷键 Ctrl+Shift+A
  （`crates/yeban-app/src/input.rs:1408`，`(Key::Character('a'), true, false)`）
  与菜单「视图 → 显示 / 隐藏自动化泳道 (A)」
  （`crates/yeban-app/ui/app.slint:1545`），落点同一条 `Action::ToggleAutomation`
  （`crates/yeban-app/src/host.rs:26109`、`:38965-38967`）。
  隐藏时泳道 `visible: false` 不接指针（`crates/yeban-app/ui/arrangement.slint:2227-2228`）。
- **无按目标切换**：没有任何 UI（菜单 / 下拉 / 轨头按钮 / 右键）能单独开关某条目标的泳道
  （证据：`crates/yeban-app/ui/` 与 `crates/yeban-app/src/host.rs` 内 automation 相关
  回调只有 §3 的四条手势回调与全局开关；`automation-lane-target-keys` 等 9 个投影属性
  全部由 `host::apply_view` 单向注入，`crates/yeban-app/ui/arrangement.slint:173-186`）。
  泳道出现与否只取决于工程里有没有这条泳道（`project_lanes` 投影全部既有泳道，见 §2）。
- **无多轨 / 多包络叠加切换**：同一轨道的多条泳道永远同时显示、纵向平分行高（§2.1）；
  没有“只看音量”“叠加显示”之类的切换；也没有折叠单条泳道。
- 读开关显示：`read_enabled=false` 的泳道折线变灰（ink-2）、角标写“读关”
  （§2.2），但 GUI 内没有开关它的控件（见 F3 的一部分：`SetAutomationLane` op 存在，
  `crates/yeban-model/src/ops.rs:1427-1436`，但无生产调用方接 GUI；`cycle_automation_write_mode_ops`
  同样零生产调用，见 F1）。

## 5. 发现

### F1 —— GUI 内建不出第一条泳道，也打不开录制写模式（真实缺口）

证据链：

1. 写模式循环函数 `cycle_automation_write_mode_ops`（Off → Touch，Touch/Latch/Write → Off）
   存在于 `crates/yeban-app/src/bridge.rs:8212-8246`，但**零生产调用方**
   （全仓 grep 仅命中定义本身与两个测试文件
   `crates/yeban-app/tests/automation_recording_and_controls.rs:3,10`、
   `crates/yeban-app/tests/automation_write_modes_off_touch.rs:5,73`）。
   Slint 内无 Touch / Latch / Write 字样（`crates/yeban-app/ui/` 全文 grep 为空）。
2. 录制入口 `record_automation_touch_ops` 要求泳道已存在且写模式非 Off
   （`crates/yeban-app/src/bridge.rs:8606-8632`），否则静默返回空。
3. GUI 新建泳道的唯一手势是单击泳道带（`automation_lane_click_ops`），而带只为既有泳道投影
   （`project_lanes` 跳过无泳道轨道，`crates/yeban-app/src/automation.rs:915-920`）；
   GUI 命令表里也没有新建泳道命令（`crates/yeban-app/src/host.rs` /
   `crates/yeban-app/src/cli.rs` / `crates/yeban-app/src/input.rs` 内 `automation-` 前缀命令
   只有 `toggle-automation`）。

结论：纯 GUI 操作下，一条零泳道轨道永远得不到第一条泳道，
推子拖动录制也永远写不进去（写模式恒为 Off）。首条泳道目前只能经 MCP
`yeban_edit_automation`、TUI `add_automation_point_at_cursor` 或直接改工程文件得到。

建议立 issue 标题：「GUI 无法为轨道新建第一条自动化泳道，也无法打开录制写模式」。

### F2 —— 采样点没有视觉标记，拖动命中目标不可见（真实缺口）

证据：§2.2 —— 折线之外 Slint 不画任何点标记；`AutomationLaneView.points`
未进任何 Slint 绑定。用户只能从折线拐角猜点位，而拖动命中要求 8px 内容差
（`crates/yeban-app/src/bridge.rs:8281-8316`），点密时难以点中。
建议立 issue 标题：「自动化泳道采样点无视觉标记，拖动命中目标不可见」。

### F3 —— 曲线形状与读开关在界面上改不了、曲线形状也看不见（真实缺口）

证据：

- 曲线形状：Ctrl + 单击可切（§3），但界面 nowhere 显示当前段是什么曲线
  （角标只写读关 / 写模式；Slint 内无 curve 字样，见 §3 末尾 grep）。
  用户切完只能凭曲线弯曲程度反推。
- 读开关：`read_enabled` 只有 `SetAutomationLane` op 能改
  （`crates/yeban-model/src/ops.rs:1427-1436`），GUI 无调用方、无开关控件；
  写模式循环函数同样零生产调用（F1 第 1 条）。
  角标能显示“读关”，却没有办法在界面上把它打开。

建议立 issue 标题：「自动化泳道曲线形状无显示、读开关与写模式无 GUI 入口」。

### F4 —— 点编辑无网格吸附（体验缺口）

证据：§3 —— 单击与拖动均用原始像素换算 tick，不调 `snap_tick`；
而同工程的其它编辑面有 `ViewState::snapped_tick_at`
（`crates/yeban-app/src/bridge.rs:1025-1043`）。在小节线上落点需要手稳，
放大到 1 tick/px 才精确。

建议立 issue 标题：「自动化点单击 / 拖动不跟随网格吸附」。

### F5 —— 一条轨道超过 52 条泳道时带高小于 1px（已知风险，不重复立项）

证据：`docs/ledger/app-automation-ui-notes.md:466` 登记；`docs/adr/ADR-0004-track-height-timeline-zoom-and-folding.md:196`
复述；`crates/yeban-app/src/bridge.rs:1333-1336` 注释承认“任何行高下界都消不掉它，
需要泳道折叠 / 滚动”。本审计复核：带高公式（§2.1）在默认行高 56px 时 52 条泳道带高
≈ 1px，属实。已有登记与 ADR 引用，不另立 issue。

### F6 —— 效果参数泳道取值域未知，标签查不到参数时回退为编号（小瑕疵）

证据：`nominal_domain` 对 DeviceParam 返回 None（§1）；
`target_label` 查不到设备参数时显示“设备 N 参数 M”
（`crates/yeban-app/src/automation.rs:744-758`）。域自适应本身有实现
（`lane_domain`，同文件 `:541-606`），仅在设备被删 / 参数下标越界后
标签失去可读名。影响小，建议随 F1/F3 一并处理，不单独立项亦可。

### F7 —— SendGain 泳道画得出、MCP 写得进，但实时监听不执行（已知问题，不重复立项）

证据：`crates/yeban-app/tests/automation_unapplied.rs:1-12` —— 任务单 #259：
实时引擎没有发送量槽位，监听时 SendGain 泳道一条都不执行，
而离线导出 / MCP 渲染会执行它；现况是 `EngineHost::publish_automation` 每跳计数
未落地的泳道，`--headless` 打印 `automation-engine:` 行。属于已知未修问题，
本审计仅复核其陈述与代码现状一致。

### F8 —— 多泳道永远同时显示，带高被平分且无下限保护（体验缺口）

证据：§2.1、§4 —— 3 条泳道时每条 ≈ 17px，12 条时 ≈ 4px；
行高不随泳道数增长，无单条泳道折叠 / 隐藏。6 种目标全开的轨道上曲线与标签会挤在一起。
与 F5 同源但未到 1px 失效线，故单列为体验缺口。

建议立 issue 标题：「自动化多泳道共占固定行高、无单条折叠或隐藏」。

## 6. 覆盖与未覆盖

- 已覆盖：模型目标 / 域 / 曲线 / 求值（§1）；GUI 绘制全链路（投影 → Slint Path → 标签层）
  （§2）；四条手势与落点 Op、命中容差、吸附、键盘入口（§3）；显示开关全量搜索（§4）；
  MCP 与 TUI 的编辑入口（§3 末尾）；判据文件清单（§3 末尾）。
- 未覆盖：实际运行 GUI 逐项点按（本机无显示器；结论来自静态代码与判据文本）；
  未跑任何测试套件（只读审计约定）；未核查导出音频中曲线形状的逐采样正确性
  （export 判据存在，但未执行）；未核查 `yeban-tui` 自动化视图的全部键位
  （只核查了加点入口与目标构造）。
- 零结果附搜索证据：Slint 内 Touch / Latch / Write 全文 grep 为空
  （`crates/yeban-app/ui/`）；`cycle_automation_write_mode_ops` 全仓 grep 仅定义 + 两测试；
  GUI 命令表 `automation-` 前缀仅 `toggle-automation` 一条；
  `AutomationLaneView.points` 未进 Slint 绑定（§2.2 grep）。

## 7. 证据命令摘要

```text
git ls-remote https://github.com/gradetwo/yeban main
  -> 7284085640440e97912d97f05a31aeeeed30c010
grep -ril -E 'envelope|automation' crates/          # 233 个文件命中（宽口径，含测试与引擎）
grep -n "pub enum\|pub struct\|pub fn" crates/yeban-model/src/automation.rs
grep -rn "wire_automation_lane" crates/yeban-app/src/host.rs
grep -rn "cycle_automation_write_mode_ops" crates/  # 仅定义 + 2 个测试文件
grep -rn "Touch\|Latch\|Write" crates/yeban-app/ui/   # 无命中（排除 TouchArea）
grep -rn "automation-" crates/yeban-app/src/host.rs crates/yeban-app/src/cli.rs crates/yeban-app/src/input.rs
```
