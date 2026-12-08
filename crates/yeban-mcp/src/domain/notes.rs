//! `yeban_edit_notes` 的 `NoteOp` → [`Op`] 编译 [MCP-TOOL-006]。
//!
//! ## 逆操作**不在这里**
//!
//! 本模块只负责把 JSON 编译成 `yeban-model` 的 `Op` 变体。逆操作一律由
//! [`Op::invert`] 提供 —— 在 MCP 层再写一套 `invert` 就会有两份会漂移的真相
//! （判据 `note_ops_are_reversible_through_the_model_inverse` 直接复用模型侧的判据思路：
//! `apply` 之后 `invert` 回去，序列化字节必须回到原样）。
//!
//! ## 规范缺口（`NoteOp` 的形状没有契约）
//!
//! `schemas/mcp-tools.schema.json` 把 `ops` 声明为无约束数组，
//! `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §7.2 只写 `ops: Vec<NoteOp>`。
//! 本模块因此**定义了**四种 `kind`（`add` / `delete` / `move` / `velocity`）作为
//! 本地决策，并把它登记为待裁决项（见 `docs/ledger/tools-domain-notes.md`）。
//!
//! ## `add.note.probability`：让概率触发从工具面**可达**
//!
//! `MidiNote::probability` 是模型既有字段，但改动之前**没有任何工具**能设置它
//! （`parse_note` 不读它）⇒ 模型的概率触发能力在 MCP 工具面上不可达。本模块新增
//! 一个**可选**字段 [`PROBABILITY_FIELD`]（缺省 = 不写 = 必然触发 = 逐字节等于旧行为），
//! 把字面值搬进 `MidiNote`；"这一遍响不响"的裁决**不在本层**，而在
//! `MidiNote::triggers(rng_seed)`（`MODEL-AST-005`，实时引擎与离线母带共用）。
//!
//! 取值的权威判定也在模型层（[`MidiNote::validate`]）：越界 → `ProbabilityOutOfRange`
//! → 契约码 `OUT_OF_RANGE`。本层只额外拦下"不是数字"这类 JSON 形状错误。
//!
//! ## `add.note.ratchet` / `add.note.microTimingTicks`：让**已实现**的渲染能力可达
//!
//! 同一类缺口的第二个实例。离线母带渲染器**已经**按模型语义消费这两个字段
//! （`crate::domain::render` 的连击一节用 `step = (duration_ticks / ratchet).max(1)`
//! 逐脉冲排程；微时序经 `crate::domain::render_math::note_frame_span` 并入起点），
//! 但在这个字段接线之前，17 个工具的**任何一个**都写不了它们 ⇒ 能力已实现、工具面
//! 不可达，而且把 `ratchet` 写进 `ops[].note` 会被**静默丢弃**（`parse_note` 不读它）。
//!
//! 现在：可选字段（缺省 = `None` = 等价于 1 / 无偏移 = 逐字节等于接线之前的行为），
//! 字面值搬进 [`MidiNote`]，区间由模型层把关（`1..=16` / `-240..=240`）。
//!
//! ## `note` 的未知键：响亮拒绝，不静默丢弃
//!
//! 顶层实参已经是这个口径 —— `ToolCall::from_params` 对不在参数表里的键返回
//! `UnknownParam`（"拼错的参数必须被拒绝, 不能静默忽略"）。这条纪律此前**只守了顶层**：
//! `note` 对象是自由形状，多写的键被原样吞掉。现在 [`reject_unknown_note_fields`] 把
//! 同一口径下沉一层，`data.supportedNoteFields` 逐条列出支持集合。
//!
//! **登记边界（绝不静默）**：模型里曾有两个表现力字段没有工具面通路 ——
//! `syllable` / `phonemes`（没有歌声合成）。工具面会**响亮拒绝**这两个键
//! （`data.unsupportedNoteFields`），不再吞掉；两者后来都接上了通路（见下）。
//!
//! ⚠ ⭐ **`#311b` 之后渲染器不再登记 `noteSlide` / `notePitchBend`**：这两个字段
//! 已经由引擎**真的求值**（滑音末频落在目标音高、弯音曲线按音符局部 64 样本网格
//! 重算 `phase_inc`）⇒ 母带里听得到。仍然为真的只有 `noteLyrics`（没有歌声合成）。
//!
//! ⭐ **`#311c` 把写入通路接上了**：`add.note` 的 [`PITCH_BEND_CURVE_FIELD`] /
//! [`SLIDE_FIELD`] 现在真的进 [`MidiNote`]，`data.supportedNoteFields` 从 8 条变 10 条。
//! 此后 [`SYLLABLE_FIELD`] 与 [`PHONEMES_FIELD`] 也逐一接上 ⇒ 模型的表现力字段
//! **全部**有工具面通路，`data.unsupportedNoteFields` 现为空集（再说某个键
//! "没有通路"就是假话，[`reject_unknown_note_fields`] 同口径）。
//!
//! ## 材料创建形态（`arguments.create: true`）—— 关闭 needs-8 的 MIDI 那一半
//!
//! 台账 `docs/ledger/tools-domain-notes.md:283` 的 **needs-8** 记的事实是：
//! `yeban_propose_section` 要求 `clip_pool` 里至少有一条"MIDI 且至少一个音符"的材料
//! （`section_build.rs` 的 `usable_materials`，缺了报 `CLIP_NOT_FOUND`），
//! 而"没有任何 MCP 工具能让 Agent 把片段放进池子"⇒ 空池工程做不了配器。
//!
//! 那一半缺口由 [`compile_create`] 关闭：`create: true` 时 `clipId` 是**将要新建的**
//! 片段身份（§7.2 的参数表因此**一字不动** —— `clipId` 仍然是必填的"目标片段"），
//! `ops` 里的 `add` 折成一条 `Op::AddClip` 的**初始内容**。
//!
//! 为什么是"扩 `yeban_edit_notes` 的参数"而不是新增工具：
//! `ADR-0001` **D46** 的扩张原则是"先扩既有工具的参数，只有确实不合适才新增工具"，
//! 而新增工具必须同步 `schemas/mcp-tools.schema.json` 的
//! `properties.name.enum` + `ExtensionToolArguments.$defs` + `allOf` 三处
//!（本线禁改 `schemas/**`）。已有的先例是同一条原则下的
//! `yeban_open_project` 的 `create`/`seed`（`domain/project_create.rs`）。
//!
//! 三条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | `create: true` 且池里**已有** `clipId` | `CONFLICT`（`reason = clipAlreadyExists`）—— 与 `yeban_open_project` 的 `create` 同款：绝不覆盖 |
//! | `create: true` 且 `ops` 里有 `add`/`addNotes`/`addChord`、纯音轨元数据 (`setTrackName`/`setTrackColor`)、音轨级 `setParam` (`TrackVolume`/`TrackPan`) 之外的形态（`delete` / `move` / `velocity` / `transposeClip` / 设备级 / 自动化级 / `removeClip`…） | `INVALID_PARAMETER_RANGE`（`reason = createRequiresAddOps`）—— 新片段里还没有音符/设备/自动化可以被它们指向；放行的三类不依赖新片段内容，与 `AddClip` 同批原子施加 |
//! | `create: true` 且两个 `add` 抢同一个音符身份 | `INVALID_PARAMETER_RANGE`（`reason = duplicateNoteId`）—— 不静默去重 |
//!
//! 创建出来的片段**只在池子里**（本工具不摆放；摆放是 `Op::AddClipPlacement` 的事，
//! 而"配器"只要求池里有材料）。这一点如实写在 [`compile_create`] 的文档与响应里。
//!
//! ## 摆放形态（`arguments.placement`）—— 关闭 needs-6 的"放置/引用片段"那一半
//!
//! 台账 `docs/ledger/mcp-tools-expansion-notes.md` §6 的 **needs-6** 记的事实是：
//! "没有『放置/引用片段』的工具" —— `Op::AddClipPlacement` 在 MCP 侧只有三个写者
//! （`yeban_open_project` 的 `seed`、`yeban_propose_section` 自建的声部、以及
//! `yeban_import_audio` 的**音频**片段），而**已经躺在 `clip_pool` 里的片段**
//! （例如上面 `create: true` 刚建出来的 MIDI 材料）**没有任何工具**能摆到时间轴上
//! ⇒ 渲染器只遍历 `track.clips`，因此那些材料一帧都不出声。
//!
//! [`parse_placement`] 补上这一半：`placement` 在场时，除音符编辑之外再产出一条
//! [`Op::AddClipPlacement`]，把 `clipId` 摆到 `trackId` 的 `startTick` 上。
//!
//! 三条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | `create: true` 与 `placement` 同给 | **放行**（[`parse_placement_for_create`]，`ADR-0018`）：单次提案同时生成 `Op::AddClip` 与 `Op::AddClipPlacement` |
//! | `create: true` 时 `placement.kind` 不是 `add`（`move` / `remove` / 其它） | `INVALID_PARAMETER_RANGE`（`reason = "createPlacementKindMustBeAdd"`）—— 新片段没有可平移/取走的摆放 |
//! | `placement` 里的键不在 [`PLACEMENT_FIELDS`] | `INVALID_PARAMETER_RANGE`（`reason = "unknownPlacementField"`） |
//! | 片段推不出长度（非 MIDI / 空 MIDI）且没给 `durationTicks` | `INVALID_PARAMETER_RANGE`（`reason = "durationNotDerivable"`）—— 不猜一个假长度 |
//!
//! 空 `ops` 只在**摆放在场**时被接受：那时"这次调用要做什么"由 `placement` 承载，
//! 音符那一半就是"一个音符都不动"（[`parse_ops`] 自己的空数组守卫**没有**放松）。
//!
//! ## 静态混音值形态（`ops[].kind == "setParam"`）—— 关闭"工具面写不了静态混音值"
//!
//! 模型早就有 [`Op::SetParam`]（目标 [`AutomationTarget::TrackVolume`] / [`AutomationTarget::TrackPan`]，
//! `read_param` / `write_param` 直接读写 `TrackV3::volume_db` / `TrackV3::pan`），
//! 而在这个 kind 之前，**17** 个工具里**没有**任何一个能写它们：`yeban_edit_automation`
//! 写的是 [`Op::SetAutomationPoint`]（自动化**点**），读侧能报 `staticValue` 却没有写侧；
//! `yeban_import_audio` 的 `gainDb` 是**片段**增益，不是音轨静态值。
//!
//! 为什么落在本工具的 `ops[]` 上（而不是新增工具、也不改 `yeban_edit_automation` 的实参）：
//!
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §7.2 给本工具的行是
//!   `ops: Vec<NoteOp>` —— `NoteOp` 的 JSON 形状**没有契约**
//!   （`schemas/mcp-tools.schema.json` 只把本工具列在 `name.enum` 里，
//!   实参由 `crate::tools::ToolSpec::input_schema` 逐条派生），
//!   因此**加一个 kind** 不改 `schemas/**` 一个字节；
//! - 本工具是**扩展工具**名单之外的那十个之一，而扩展工具（含 `yeban_edit_automation`）
//!   的实参集合被 `schemas/mcp-tools.schema.json` 的
//!   `definitions.ExtensionToolArguments.$defs` 逐字段钉住
//!   （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`）
//!   ⇒ 往它们身上加实参会**必须**同步 `schemas/**`（本线禁改）；
//! - `ADR-0001` **D46** 的扩张原则是"先扩既有工具的参数，只有确实不合适才新增工具"。
//!
//! 语义与模型**同源**，本层不另立第二份：
//!
//! - 目标名用 `yeban_edit_automation` 的同一份词汇表（[`LaneKind`]），只放行
//!   [`StaticLane::NAMES`] 这三个"有静态值"的目标（音轨音量 / 声相 / 设备参数）；
//!   `SendGain`（走 `setRoutingGain`）与 `Macro`（仍没有通路）是**响亮失败**；
//! - `old_val`（撤销载荷）从**当前文档**读，走 [`AutomationTarget::static_value`]
//!   （与 `yeban_edit_automation` 的 `staticValue` 读数**同一个**入口），
//!   因此撤销是模型自己的 [`Op::invert`]，本层不写逆操作；
//! - 值域判定（声相 `-1.0..=1.0`、非有限值）**不在本层**：`Op::SetParam` 的
//!   `apply` 会调模型自己的 `validate_param_value`，本层只拦"不是数字"这类 JSON 形状错误。
//!
//! 落地路径与本工具既有的音符编辑**完全相同**：先提案、再 `yeban_merge_proposal`。
//!
//! ## 音轨开关形态（`ops[].kind == "setTrackMute"` / `"setTrackSolo"` /
//! `"setTrackPolarity"`）
//! —— 关闭"工具面写不了静音 / 独奏 / 极性反转"这一半
//!
//! 上一票让 `setParam` 能写音轨的**静态**音量与声相，但同一排通道条上另外两个开关
//! 仍然够不着：模型有 [`Op::SetTrackMute`] / [`Op::SetTrackSolo`]（载荷是 `bool`，
//! 各自带自包含的 `old_mute` / `old_solo` 撤销载荷），母带渲染器**真的**读它们
//! （`super::render` 的 `audible` 判定），而这两个变体在整个 `crates/yeban-mcp` 里
//! **一次都没有被构造过** ⇒ 也就是"渲染器会静音"这件已实现的能力在 17 个工具的
//! 面上**不可达**（与 `setParam` 之前那一票同型的缺口）。
//!
//! 手动相位对齐第一层把这条线再往前推一步：第三个开关是极性反转
//! （`setTrackPolarity` → [`Op::SetTrackPolarity`]，`TrackV3::invert_polarity`，
//! 渲染器在 PDC 之后、求和之前把信号 × −1）；同族还多了轨延时
//! （`setTrackDelay` → [`Op::SetTrackDelay`]，`delaySamples` / `delayMs` 二选一）
//! 与摆放偏移（`setClipPlacementOffset` → [`Op::SetClipPlacementOffset`]）。
//! 三者与静音 / 独奏走同一条提案路径，撤销载荷一律从当前文档读。
//!
//! 为什么**不能**把它们塞进 `setParam` 的两个目标：`AutomationTarget` 没有静音 /
//! 独奏变体，而 `SetParam` 的两个载荷都是 `f32`（`TrackV3::mute` / `solo` 是 `bool`）
//! ⇒ 布尔开关在 `SetParam` 里**不可表达**。因此本文件加两个 `kind`，名字是模型 `Op`
//! 变体名的小驼峰（与 [`SET_PARAM_KIND`] 同一条命名规则）。
//!
//! 两条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | `value` 不是 JSON 布尔（`1` / `"true"` / 缺字段） | `INVALID_PARAMETER_RANGE`（`reason = "valueMustBeBoolean"`）—— 不做真假值强转 |
//! | 开关对象里 `kind` / `value` / `trackId` 之外的键（各 `kind` 另允许自己的读回键别名 `mute` / `solo` / `invert_polarity`） | `INVALID_PARAMETER_RANGE`（`reason = "unknownFlagField"`）—— 错误点名 `ops[i]` 的索引与多余键名；`trackId` **可选**：省略时目标音轨是**顶层** `trackId`，给了则逐条点名另一条音轨（见 [`TRACK_FLAG_TRACK_FIELD`]） |
//!
//! `old_mute` / `old_solo` 从**当前文档**读（不是调用方的声明），因此模型的
//! `OpStateMismatch` 前置条件天然成立，撤销仍是模型自己的 [`Op::invert`]。
//!
//! ## 自动化泳道形态（`ops[].kind == "setAutomationLane"`）
//! —— 关闭"工具面写不了泳道属性"这一半
//!
//! 上两票让工具面能写音轨的静态音量 / 声相 / 静音 / 独奏，但**自动化泳道自己的属性**
//! 仍然够不着。模型有 [`Op::SetAutomationLane`] / [`Op::RemoveAutomationLane`]
//! （各自带 `old_lane` / `previous_lane` 自包含撤销载荷），`AutomationLane::read_enabled`
//! 与 `write_mode` **真的**是运行期开关：
//!
//! - `YebanProjectV1::automation_value_at`（**唯一**求值入口）在 `read_enabled == false`
//!   时返回 `Ok(None)` ⇒ 走带/宿主求值退回 [`AutomationTarget::static_value`]；
//! - `yeban-app` 的自动化界面按它画读开关与录制臂，`yeban-render` 的 Live 导出把它
//!   连同 `write_mode` 一起写进"未映射"账；
//! - `yeban_edit_automation` 的**读**侧早就把 `lane.readEnabled` / `lane.writeMode` /
//!   `lane.domain` 报给 Agent 了，而**写**侧只写一个采样点 ⇒ 报得出、改不了。
//!
//! 而在本形态之前，这两个变体在整个 `crates/yeban-mcp` 里**一次都没有被构造过**
//! ⇒ "读开关真的能关掉一条自动化"这件已实现的能力在 17 个工具的面上**不可达**，
//! 且一条被关掉的泳道在工具面上**永远回不到开**（与 `setParam` / `setTrackMute`
//! 之前那两票同型的缺口）。
//!
//! 为什么**不能**把它们塞进 `setParam`：`AutomationTarget` 里没有"泳道"这个对象，
//! 而 `SetParam` 的载荷是 `f32`（`read_enabled` 是 `bool`、`write_mode` 是四值枚举、
//! `domain` 是一对端点）⇒ 三者在 `SetParam` 里**不可表达**。
//!
//! 形态：`{"kind":"setAutomationLane","lane":{…}}`。`lane` 是一个**自包含**的对象，
//! 目标与载荷都在里面（`lane` 的寻址字段与 `yeban_edit_automation` 的同名实参
//! 逐字同词、同一份 [`LaneKind`] 词表 —— `ADR-0001` D48）：
//!
//! ```json
//! {"kind":"setAutomationLane","lane":{"lane":"TrackVolume","readEnabled":false}}
//! {"kind":"setAutomationLane","lane":{"lane":"DeviceParam","slotIndex":0,
//!   "paramIndex":1,"writeMode":"Touch","domain":{"min":0.0,"max":1.0}}}
//! {"kind":"setAutomationLane","lane":{"lane":"TrackPan","remove":true}}
//! ```
//!
//! **合并语义**（不是整体替换）：`readEnabled` / `writeMode` / `domain` 三个键
//! **各自可选**，缺省 = 保留泳道现值（没有泳道时 = 模型的隐式默认
//! `true` / `Off` / 无覆盖）⇒ 只给一个键就只改那一个。`domain` 明写 `null`
//! 是"清掉显式覆盖"（回到"派生自目标"），不是"不改"。
//!
//! 三条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | `lane` 对象里有 [`SET_AUTOMATION_LANE_FIELDS`] 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownLaneField"`） |
//! | `remove: true` 与任何属性键同给 | `INVALID_PARAMETER_RANGE`（`reason = "removeTakesNoProperties"`）—— "取走"与"改成什么"是两件事 |
//! | 同一个目标在一次调用里出现两次 | `INVALID_PARAMETER_RANGE`（`reason = "duplicateLaneTarget"`）—— 批内第二条的 `old_lane` 会与文档现值不符 |
//!
//! `old_lane` / `previous_lane` **从当前文档读**（不是调用方的声明），因此模型的
//! 前置条件天然成立，撤销仍是模型自己的 [`Op::invert`]。模型自己的不变量原样生效：
//! `SetAutomationLane` 拒绝把泳道写成**隐式形状**（无点 + 读开 + `Off` + 无覆盖），
//! 因此"把一条空泳道的读开关打开"是模型的响亮失败，本层不替它决定。
//!
//! ## 自动化点取走形态（`ops[].kind == "removeAutomationPoint"`）
//! —— 关闭"工具面取不走一个自动化点"这一半
//!
//! 模型有 [`Op::RemoveAutomationPoint`]（载荷 `target` / `point_id` / `previous_point`
//! 全部自包含），而在这个形态之前，这个变体在整个 `crates/yeban-mcp/src` 里
//! **一次都没有被构造过**（实测：`git grep -c 'RemoveAutomationPoint' HEAD --
//! crates/yeban-mcp/src` 命中 **0** 个文件，`git log --all -S'RemoveAutomationPoint'
//! -- crates/yeban-mcp` 命中 **0** 次提交）。
//!
//! 缺口的样子与前几票同型：`yeban_edit_automation` 的**写**侧只能
//! [`Op::SetAutomationPoint`]（同一个 `(目标, tick)` 是**更新**），**读**侧却早就在报
//! `points[].id` ⇒ 工具面"报得出、改得动、**拿不走**"。`yeban_undo` 补不上它：
//! 撤销是操作日志的栈顶回退，**不能**只取走一个旧点而保住之后的编辑。
//!
//! 为什么落在本工具的 `ops[]` 上（而不是新增工具、也不改 `yeban_edit_automation` 的实参）：
//! 与 `setParam` / `setAutomationLane` 那两票**逐条同因** —— `NoteOp` 的 JSON 形状
//! 没有契约（§7.2 只写 `ops: Vec<NoteOp>`，`schemas/mcp-tools.schema.json` 把 `ops`
//! 声明为无约束数组），而扩展工具（含 `yeban_edit_automation`）的实参集合被
//! `definitions.ExtensionToolArguments.$defs` 逐字段钉住 ⇒ 往它们身上加实参会**必须**
//! 同步 `schemas/**`（本线禁改）；`ADR-0001` **D46** 的扩张原则是"先扩既有工具的
//! 参数，只有确实不合适才新增工具"。
//!
//! 形态（`point` 是一个**自包含**对象：泳道寻址 + 点寻址）：
//!
//! ```json
//! {"kind":"removeAutomationPoint","point":{"lane":"TrackVolume","tick":3840}}
//! {"kind":"removeAutomationPoint","point":{"lane":"Macro","macroIndex":0,
//!   "pointId":"01J8Z0000000000000000000AB"}}
//! ```
//!
//! `tick` 与 `pointId` **恰好给一个**。为什么**不**照抄写侧的"两个都给、身份赢"：
//! 写侧的 `tick` 是**载荷**（点落在哪一拍），而这里是**寻址**（取走哪一个点）；
//! 两个寻址同给会让"删的是哪个点"取决于一条隐含优先级。恰好二选一是本仓既有的口径
//! （`yeban_import_audio` 的 `assetHash` / `path` 同款）。
//!
//! 两条寻址的语义**都在文档上**判定，本层不发明第二套身份规则：
//!
//! - `pointId` = 模型自己的点身份（`yeban_edit_automation` 读侧 `lane.points[].id`
//!   报的就是它）；不存在 ⇒ `ENTITY_NOT_FOUND`；
//! - `tick` = "文档里**恰好一个**落在该 tick 上的点"：0 个 ⇒ `ENTITY_NOT_FOUND`
//!   （`automationPointNotFound`），≥2 个 ⇒ **响亮拒绝**
//!   （`INVALID_PARAMETER_RANGE`，`reason = "automationTickAmbiguous"`，
//!   `data.candidatePointIds` 列出全部候选）。模型只保证 `point.id` 唯一
//!   （`AutomationLane::validate` 查键/身份一致与取值有限），**不保证**同一泳道内
//!   tick 唯一 —— 显式 `pointId` 的写入能在同一 tick 上留下两个点，因此"取第一个"
//!   会删掉调用方**没指名**的那个点，而撤销载荷只记被删的那个。
//!
//! `previous_point` **从当前文档读**（不是调用方的声明），因此模型的
//! 前置条件天然成立，撤销仍是模型自己的 [`Op::invert`]。
//!
//! 五条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | `tick` 与 `pointId` 同给 | `INVALID_PARAMETER_RANGE`（`reason = "pointAddressIsAmbiguous"`） |
//! | 两个都不给 | `INVALID_PARAMETER_RANGE`（`reason = "pointAddressRequired"`） |
//! | 操作对象里有 `kind` / `point` 之外的键（顶层 `tick` 是最像"写对了"的错法） | `INVALID_PARAMETER_RANGE`（`reason = "unknownPointRemovalField"`） |
//! | `point` 对象里有 `readEnabled` / `writeMode` / `domain` / `remove`（**别处合法**、此形态不适用） | `INVALID_PARAMETER_RANGE`（`reason = "lanePropertiesNotApplicableToPointRemoval"`） |
//! | 同一个 tick 上有多个点（`tick` 寻址） | `INVALID_PARAMETER_RANGE`（`reason = "automationTickAmbiguous"`） |
//!
//! 泳道不存在、或泳道上没有那个身份 / 那个 tick 的点 ⇒ `ENTITY_NOT_FOUND`
//! （`reason` 分别是 `automationLaneNotFound` / `automationPointNotFound`），
//! **不**静默成功。
//!
//! ⚠ 词表登记（`ADR-0001` D48）：本形态的 `point` 键与 `yeban_edit_automation` 的
//! `point` **实参**同名，但形状不同 —— 后者是"要写入的点的**载荷**"
//! （`{tick, value, curve?}`），本形态是"要取走的点的**寻址**"
//! （`{lane, …, tick | pointId}`）。同名的理由是两者都指"那一个自动化点"，
//! 且本对象**自带**泳道寻址（工具顶层只有一个 `trackId`，音轨之外的分量无处可放）。
//!
//! ## 片段池取走形态（`ops[].kind == "removeClip"`）
//! —— 关闭"工具面取不走一个片段池条目"这一半
//!
//! 模型有 [`Op::RemoveClip`]（载荷 `clip_id` / `previous_clip` 自包含），而在这个形态
//! 之前，这个变体在整个 `crates/yeban-mcp/src` 里**一次都没有被构造过**（实测：
//! `git grep -c 'RemoveClip {' HEAD -- crates/yeban-mcp/src` 命中 **0** 个文件）。
//!
//! 缺口与材料创建（`create: true`）那一票**互为镜像**：本工具能用 `create: true`
//! 把一条 MIDI 材料放进 `clip_pool`（[`Op::AddClip`]），`placement` 能把已有材料摆上
//! 时间轴、也能把摆放取走（[`Op::RemoveClipPlacement`]），而池子里的条目**没有任何
//! 工具**能取走 —— `yeban_query_project` 的实体索引早就在报每一条
//! `{"kind":"clip","id":…}`，于是工具面"看得到、建得出、**取不走**"。`yeban_undo`
//! 补不上它：撤销是操作日志的栈顶回退，不能只取走一条旧材料而保住之后的编辑。
//!
//! 为什么落在本工具的 `ops[]` 上（而不是新增工具、也不改别的扩展工具的实参）：
//! 与 `setParam` / `setAutomationLane` / `removeAutomationPoint` 那三票**逐条同因** ——
//! `NoteOp` 的 JSON 形状没有契约（架构 §7.2 只写 `ops: Vec<NoteOp>`，
//! `schemas/mcp-tools.schema.json` 把 `ops` 声明为无约束数组），而扩展工具的实参集合被
//! `definitions.ExtensionToolArguments.$defs` 逐字段钉住 ⇒ 往它们身上加实参会**必须**
//! 同步 `schemas/**`（本线禁改）；`ADR-0001` **D46** 的扩张原则是"先扩既有工具的参数，
//! 只有确实不合适才新增工具"。
//!
//! 形态：`{"kind":"removeClip"}` —— **空载荷**。目标片段就是工具**顶层**的 `clipId`
//! （那正是本工具必填的"目标片段"），因此这个操作对象只认 `kind` 一个键：
//! 多写任何键（尤其嵌套的 `clipId`）都是**响亮失败**，不静默丢弃。
//!
//! 五条刻意设成**响亮失败**或**如实上报**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownRemoveClipField"`） |
//! | 与 `ops` 里的其它任何形态同给 | `INVALID_PARAMETER_RANGE`（`reason = "removeClipTakesNoOtherOps"`）—— 不能在同一次调用里既编辑一条片段又把它取走 |
//! | 与 `placement` 同给 | `INVALID_PARAMETER_RANGE`（`reason = "removeClipIsNotPlacement"`） |
//! | 池子里没有这条片段 | `CLIP_NOT_FOUND` |
//! | 还有**任何**摆放引用它 | `CONFLICT`（模型自己的 `ClipInUse`，带 `placement_count`）—— 先取走摆放，再取走材料 |
//!
//! `previous_clip` **从当前文档读**（不是调用方的声明），因此模型 `RemoveClip` 的
//! 前置条件天然成立，撤销仍是模型自己的 [`Op::invert`]。
//!
//! 这个形态**不要求片段是 MIDI**：它一个音符都不读，因此 `yeban_import_audio`
//! 放进池子的**音频**片段同样取得走（那是本形态唯一的池回收通路）。
//! ⚠ 如实登记的边界：取走池条目**不回收 CAS 资产字节** —— 模型 `Op` 全集里没有任何
//! 资产变体（见 `docs/ledger/mcp-tools-expansion-notes.md` §6 的 needs-2），
//! 因此"孤儿字节"仍然要等模型侧一个资产声明/回收 `Op`。
//!
//! ## 路由边增益形态（`ops[].kind == "setRoutingGain"`）
//! —— 关闭"工具面写不了发送增益"这一半
//!
//! 模型有 [`Op::SetRoutingGain`]（载荷 `old_gain_db` / `new_gain_db` 都是
//! `Option<f32>`：`None` = **单位增益**），而在这个形态之前，这个变体在整个
//! `crates/yeban-mcp/src` 里**一次都没有被构造过**。实测（可复跑）：
//! `git grep -n 'Op::SetRoutingGain' origin/main -- crates/yeban-mcp/src` 只命中
//! **2 行**，而且两行**都是文字** —— 一条在 [`StaticLane`] 的文档里，一条在
//! `setParam` 拒绝 `SendGain` 的错误消息里，两条都在说"必须走
//! `Op::SetRoutingGain`"；把口径收紧到**构造点**
//! （`git grep -hoE 'Op::SetRoutingGain \{' origin/main -- crates/yeban-mcp/src | wc -l`）
//! 读数是 **0**。工具面把这条通路**指了出来**，却没有把它接上。
//!
//! 缺口的形状是"**读得出、写不了**"，与 `setParam` 那一票**互为镜像**：
//!
//! | 事实 | 依据 |
//! | :--- | :--- |
//! | 读侧报得出静态值 | `yeban_edit_automation` 的 `lane.staticValue` 走 `AutomationTarget::static_value`，`SendGain` 那一支返回 `edge.gain_db.unwrap_or(0.0)` |
//! | 渲染器真的消费它 | 路由边的 `gain_db` 在母带混音路径上（不是装饰字段） |
//! | 模型指定唯一写者 | `read_param` / `write_param` **明文拒绝** `SendGain`（`AutomationTargetNotApplicable`），理由是 `SetParam` 的载荷是裸 `f32`、`None` 与 `Some(0.0)` 会不可区分 |
//! | 工具面却没有写者 | 17 个工具里**没有**任何一个构造过 `Op::SetRoutingGain` |
//!
//! 于是 AI Agent 读得到发送增益、听得见它、却**改不动**它 —— 与
//! "音轨静态音量 / 声相只能读不能写"（`setParam` 那一票关掉的）同一族。
//!
//! 为什么是**新形态**而不是给 `setParam` 的 `lane` 再加一个目标名：
//! `setParam` 编译成 [`Op::SetParam`]，而模型**明文拒绝**它写 `SendGain`。
//! 把 `SendGain` 塞进那个形态等于在工具面说一套、在模型层做另一套
//! （[`StaticLane`] 把 `SendGain` 与 `Macro` 都排除在外 —— 前者由本形态承载，
//! 后者在工具面仍没有通路，正是为了这件事）。
//! 本形态的名字与 [`Op::SetRoutingGain`] 同词（变体名的小驼峰），与其余 kind 同一规则。
//!
//! 形态：`{"kind":"setRoutingGain","edgeId":"<ULID>","value":<数字 | null>}` ——
//! `null` 就是模型的 `None`（单位增益），**不是** `0.0`（`Some(0.0)` 是另一件事）。
//!
//! 五条刻意设成**响亮失败**或**从文档读**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` / `edgeId` / `value` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownRoutingGainField"`） |
//! | `value` 既不是数字也不是 `null`（缺字段 / 布尔 / 字符串 / 对象） | `INVALID_PARAMETER_RANGE` |
//! | `value` 收窄到 `f32` 后不是有限数 | `INVALID_PARAMETER_RANGE`（`reason = "nonFiniteValue"`，与 `setParam` 同一口径：**先收窄再判**） |
//! | 文档里没有这条路由边 | `ENTITY_NOT_FOUND`（`reason = "routingEdgeNotFound"`） |
//! | `old_gain_db` | **从当前文档读**，不是调用方声明；且读 `RoutingGraph::edge` 的**原样** `Option<f32>` |
//!
//! ⚠ 为什么撤销载荷**不能**走 `AutomationTarget::static_value`（`setParam` 走的那个
//! 唯一静态值入口）：那个入口把 `None` **折算**成 `0.0`，而模型的 `same_gain` 是
//! **逐位**比较 —— `None` 与 `Some(0.0)` 不是同一个值。用 `static_value` 读出的
//! `0.0` 会让 [`Op::SetRoutingGain`] 的前置条件在"文档里是单位增益"的边上失败
//! （`OpStateMismatch` ⇒ `CONFLICT`），也就是**改不了**最常见的那一类边。
//!
//! 目标**不在**顶层 `trackId` 上：本形态自带寻址（`edgeId`），与
//! `setAutomationLane` 的 `lane` / `removeAutomationPoint` 的 `point` 同一纪律。
//! `SendGain` 的自动化**点**仍走 `yeban_edit_automation` 与 [`NoteOp::SetLane`]
//! （那是泳道的事）；本形态只管**静态**增益这一个字段。
//!
//! ## 路由节点取走形态（`ops[].kind == "removeRoutingNode"`）
//! —— 关闭"工具面造得出的节点取不走"这条缺口
//!
//! 模型有 [`Op::RemoveRoutingNode`]（载荷只有 `node` 一个身份，**没有撤销载荷** ——
//! 它与 `AddRoutingNode` 互为逆操作），而在这个形态之前，这个变体在整个
//! `crates/yeban-mcp/src` 里**一次都没有被构造过**。实测（可复跑，单位 = "匹配到的构造点个数"）：
//! `git grep -hoE '(^|[^A-Za-z0-9_])Op::RemoveRoutingNode \{' origin/main -- crates/yeban-mcp/src | wc -l`
//! 读数是 **0**（同一个模式对 `Op::SetRoutingGain` 读数是 **5** ⇒ 模式本身**有效**，
//! 0 不是"模式写坏了"）；`git grep -c 'Op::RemoveRoutingNode' origin/main -- crates/yeban-mcp/src`
//! 只命中 **2 行**，而且两行**都是文字** —— 一条是 [`NoteOp::DisconnectRouting`] 的文档，
//! 一条是 `yeban_edit_notes` 的工具说明，两条都在说"取走节点是 `Op::RemoveRoutingNode` 的事"。
//! 工具说明甚至**许了愿**：原文说"先断开每一条引用边, 再单独一次调用取走节点"，
//! 而那次调用**不存在**。
//!
//! 缺口的形状与 `setRoutingGain` / `disconnectRouting` 两票**逐条同因**：
//!
//! | 事实 | 依据 |
//! | :--- | :--- |
//! | 读侧报得出节点身份 | `yeban_query_project` 的 `routing_graph.nodes` 数组 |
//! | 渲染器真的消费它 | `yeban-engine` 的 `PdcPlan::compute` 以"主总线在 `nodes` 里"为前置条件（否则 `UnknownMaster`，一个块都不渲染） |
//! | 模型指定唯一写者 | 17 个工具里**没有**任何一个构造过 `Op::RemoveRoutingNode` |
//!
//! 于是 AI Agent 断得开边、看得见节点、却**取不走**它：一次声部连接回滚到最后会
//! 留下一个只能在读侧看见的孤节点。
//!
//! 为什么是**新形态**而不是给 [`DISCONNECT_ROUTING_KIND`] 加开关：取走节点是**另一个**
//! 模型变体，`Op::DisconnectRouting` 的前置条件（`previous_edge` 逐字段等于文档现值）
//! 与它无关；把它并进那个形态就是让那个形态的名字说谎
//! （与 [`SET_ROUTING_GAIN_KIND`] 单列的理由相同）。
//!
//! 形态：`{"kind":"removeRoutingNode","nodeId":"<ULID>"}` —— 载荷是**空**的（只有寻址）。
//!
//! 五条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` / `nodeId` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownRemoveRoutingNodeField"`） |
//! | `nodeId` 缺失 / 不是字符串 / 不是合法 ULID | `INVALID_PARAMETER_RANGE`（缺字段走统一的缺字段错误） |
//! | `routing_graph.nodes` 里没有这个身份 | `ENTITY_NOT_FOUND`（`reason = "routingNodeNotFound"`） |
//! | 这个身份是**主总线** | `CONFLICT`（`reason = "masterBusNodeCannotBeRemoved"`） |
//! | 还有**任何**路由边引用它 | `CONFLICT`（模型自己的 `RoutingNodeInUse`，带 `edge_count`） |
//!
//! ⚠ 为什么"主总线节点"是一条**本层**的提前拒绝：模型把它放在
//! `YebanProjectV1::validate` 里（有音轨时主总线必须在 `nodes` 里），那条校验只在
//! **提案模拟**那一步跑；它复用的错误变体是 `RoutingNodeNotFound`（模型侧注释写明了
//! 理由：不扩 `ModelError`），于是调用方会收到"节点不存在" —— 而那个节点**刚刚被
//! 自己取走**。同一个结论（响亮失败）在这里用一个说得通的契约码表达。
//!
//! ⚠ 本层**不**复制"没有任何边引用它"那条前置条件：那是 `Op::validate` 的事，
//! 它的载荷（`edge_count`）比本层能给的更具体 —— 与 `disconnectRouting` 让
//! `RoutingNodeInUse` 由模型报出同一条纪律。
//!
//! 目标**不在**顶层 `trackId` / `clipId` 上：本形态自带寻址（`nodeId`），与
//! `setRoutingGain` / `disconnectRouting` 同一纪律。
//!
//! ## 段落取走形态（`ops[].kind == "removeSection"`）
//! —— 关闭"工具面造得出的段落取不走"这条缺口
//!
//! 模型有 [`Op::RemoveSection`]（载荷 `section_id` / `previous_section`），而在这个形态
//! 之前，这个变体在整个 `crates/yeban-mcp/src` 里**一次都没有被构造过**。实测
//! （可复跑，单位 = "匹配到的构造点个数"）：
//! `git grep -hoE '(^|[^A-Za-z0-9_])Op::RemoveSection \{' origin/main -- crates/yeban-mcp/src | wc -l`
//! 读数是 **0**（同一个模式对 `Op::SetSection` 读数是 **2** ⇒ 模式本身**有效**，
//! 0 不是"模式写坏了"）；`git grep -c 'Op::RemoveSection' origin/main -- crates/yeban-mcp/src`
//! 命中 **0 行** —— 连一句文字都没有。
//!
//! 缺口形状与 `removeClip` / `removeRoutingNode` 两票**逐条同因**：
//!
//! | 事实 | 依据 |
//! | :--- | :--- |
//! | 读侧报得出段落身份 | `yeban_query_project` 的 `entities[]` 里 `kind == "section"` 的条目 |
//! | 写侧已经造得出段落 | `yeban_propose_section` 的建批写出 [`Op::SetSection`]（配器骨架） |
//! | 模型指定唯一写者 | 17 个工具里**没有**任何一个构造过 [`Op::RemoveSection`] |
//!
//! 于是 AI Agent 建得出一个曲式段落、看得见它的身份、却**取不走**它。
//! `RemoveSection` 这个变体存在的理由本身就是**不可逆性**（`docs/adr/ADR-0001` 的
//! D12）：`SetSection { old_section: None }` 表示"新建"，它的逆操作必须是删除，
//! 而 `Op` 全集里**没有**第二个变体能表达删除 ⇒ 它是"新建段落"这一步的**唯一**逆操作。
//! 工具面能走前半步、不能走后半步，正是本会话连修的那一类缺口。
//!
//! 为什么落在 [`compile`] 所在的 `yeban_edit_notes` 而不给 `yeban_propose_section`
//! 加开关：后者的语义是"在隔离分支上**建**一个配器骨架"，把"取走一个**已有**段落"
//! 塞进去就是让那个工具的名字说谎；`ADR-0001` D46 的扩张原则是"先扩既有工具的参数，
//! 只有确实不合适才新增工具"，而新增工具要同步 `schemas/mcp-tools.schema.json` 的
//! `name.enum` / `$defs` / `allOf` 三处（本线禁改 `schemas/**`）。`yeban_edit_notes`
//! 已经是本工具面的操作日志编辑器（`removeClip` / `setRoutingGain` /
//! `disconnectRouting` / `removeRoutingNode` 都住在它里面），段落取走因此落在同一处。
//!
//! 形态：`{"kind":"removeSection","sectionId":"<ULID>"}` —— 载荷是**空**的（只有寻址）；
//! 撤销载荷 `previous_section` 由 [`compile`] 从**当前文档**读（模型的前置条件要求它
//! 逐字段等于文档现值，因此本层不采信调用方声明的旧状态）。
//!
//! 三条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` / `sectionId` / `sectionName` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownRemoveSectionField"`） |
//! | `sectionId` 与 `sectionName` 并存 / 两者都缺失 / 不是字符串 / 不是合法 ULID | `INVALID_PARAMETER_RANGE`（缺字段走统一的缺字段错误） |
//! | `project.sections` 里没有这个身份 | `ENTITY_NOT_FOUND`（`reason = "sectionNotFound"`） |
//!
//! ⚠ 本层**不**把"段落存在"这条前置条件交给模型去报：`Op::validate` 报的是
//! `SectionNotFound`（契约码相同），但那条路径只在提案模拟那一步跑，消息里没有本层的
//! `reason` / `hint`；"现值等于 `previous_section`"那一条**不**复制（撤销载荷本来就是
//! 本层从文档读的，因此它自动成立 —— 与 `disconnectRouting` 同一条纪律）。
//!
//! 目标**不在**顶层 `trackId` / `clipId` 上：本形态自带寻址（`sectionId`），与三个
//! 路由级形态同一纪律。⚠ 但工具签名的 `trackId` / `clipId` 依旧是**必填**的
//! （`compile` 的入口先查音轨与片段池 —— 这是本工具既有的口径，三个路由级形态处在
//! 同一处境）；段落形态一个音符都不读，因此**不要求**片段是 MIDI。
//!
//! ## 场景取走形态（`ops[].kind == "removeScene"`）
//! —— 关闭"读侧报得出场景、工具面一个字都写不了"这条缺口
//!
//! 模型有 [`Op::RemoveScene`]（载荷 `scene_id` / `previous_scene`，语义由
//! `SetScene { old_scene: None }` 的逆定义 —— `docs/adr/ADR-0001` 的 D12 明文写着
//! "无自由度"），而在这个形态之前，`Op::SetScene` 与 `Op::RemoveScene` 在
//! `crates/yeban-mcp/src` 里的构造点**都是 0**。实测（可复跑）：
//! 作用域 = `crates/yeban-mcp/src`，ref = `origin/main`，单位 = "匹配到的个数"，
//! 两个口径 = ① `git grep -hoE '(^|[^A-Za-z0-9_])Op::<V>[[:space:]]*\{'`（构造点）
//! 与 ② `git grep -hoE '(^|[^A-Za-z0-9_])Op::<V>([^A-Za-z0-9_]|$)'`（任何提及）：
//!
//! | 变体 | ① 构造点 | ② 任何提及 | 对照读数（同一模式 / 同一作用域 / 同一 ref） |
//! | :--- | ---: | ---: | :--- |
//! | `Op::SetScene` | **0** | **0** | `Op::SetSection` 2 / 10 |
//! | `Op::RemoveScene` | **0** | **0** | `Op::SetMacro` 2 / 3 |
//! | `Op::RemoveTrack` | **0** | **0** | `Op::AddTrack` 3 / 5 |
//! | `Op::InsertDevice` | **0** | **0** | `Op::SetParam` 2 / 17 |
//! | `Op::RemoveDevice` | **0** | **0** | `Op::SetRoutingGain` 5 / 21 |
//!
//! 读法：同一份扫描模式在同一次运行里对其它成员读出**非零**（右列），因此左列的 0
//! 是"那里真的没有"，不是"模式把一切都扫成 0"。本形态落地之后，同一模式在**工作树**上
//! 对 `Op::RemoveScene` 读出 ① **3** / ② **20**（`compile` 的构造点 + 本节的变体定义
//! 与两条判据里的同名模式）—— 这正是"新写下的构造点会被这个模式看见"的正向对照。
//! ⚠ 诚实边界：本节的行文本身也会提到那几个仍然为 0 的变体名，因此在**工作树**上它们的
//! ② 不再是 0（全部来自本节）；上表的 0 一律是 **`origin/main`** 上的读数。
//! （`Op::SetScene` 那一行在**本票**之后也离开了这张表 —— 见下一节。）
//! 缺口的形状是：
//!
//! | 事实 | 依据 |
//! | :--- | :--- |
//! | 读侧报得出场景身份 | `yeban_query_project` 的 `entities[]` 里 `kind == "scene"` 的条目（`domain/view.rs` 一直在推它） |
//! | 写侧**没有**任何形态 | 17 个工具里没有任何一个构造过 `Op::SetScene` 或 `Op::RemoveScene` |
//! | 模型侧早已实现 | `Op::validate` 报 `SceneNotFound`、`Op::apply` 真的 `scenes.remove`、`Op::invert` 把它换成 `SetScene`；`domain/error.rs` 的 `code_for_model` 也早已把 `SceneNotFound` 映到 `ENTITY_NOT_FOUND` |
//!
//! 于是 AI Agent 打开一份带场景的工程、看得见每个场景的身份，却**一个都动不了**。
//! 本形态关的是其中**无自由度**的那一半：删除（D12：逆操作由 `SetScene` 定义）。
//! ⚠ 本票**不**做创建/更新那一半（`Op::SetScene`）：它要决定"`sceneId` 是可选还是
//! 必填""`name` 是否必填""`tempo` / `color` 是合并还是整体替换"，这些都是**有**自由度
//! 的设计选择，该由自己的一票（连同它的判据）来定 —— 登记在此，不冒充已完成。
//!
//! 形态：`{"kind":"removeScene","sceneId":"<ULID>"}` —— 载荷是**空**的（只有寻址）；
//! 撤销载荷 `previous_scene` 由 [`compile`] 从**当前文档**读。
//!
//! 三条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` / `sceneId` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownRemoveSceneField"`） |
//! | `sceneId` 缺失 / 不是字符串 / 不是合法 ULID | `INVALID_PARAMETER_RANGE`（缺字段走统一的缺字段错误） |
//! | `project.scenes` 里没有这个身份 | `ENTITY_NOT_FOUND`（`reason = "sceneNotFound"`） |
//!
//! ⚠ 本层**不**把"场景存在"这条前置条件交给模型去报：理由与段落形态逐条相同
//! （`Op::validate` 的 `SceneNotFound` 只在提案模拟那一步跑，消息里没有本层的
//! `reason` / `hint`）。⚠ 也**不**查"还有谁引用这个场景"：`SceneV3` 不与别的实体
//! 交叉引用（`git grep -nE '(scene_id|sceneId)' -- 'crates/**/*.rs'` 的命中只落在
//! `yeban-model` 的 `ops.rs`、`yeban-render` 的 `als.rs` 的本地导出变量与本节所在
//! 文件里），模型因此也没有给 `RemoveScene` 任何"仍被引用"型前置条件。
//!
//! 目标**不在**顶层 `trackId` / `clipId` 上：本形态自带寻址（`sceneId`），与段落级、
//! 三个路由级形态同一纪律；场景形态一个音符都不读，因此**不要求**片段是 MIDI。
//!
//! ## 场景写入形态（`ops[].kind == "setScene"`）
//! —— 关闭"读侧报得出场景、写侧只能删不能建"这条缺口
//!
//! 上一节把场景实体上**无自由度**的那一半（取走）接上了工具面，并明文登记"创建/更新那一半
//! 要决定 `sceneId` / `name` / `tempo` / `color` 的形状，留在它自己的一票"。本票就是那一票：
//! 模型 [`Op::SetScene`] 的构造点在 `crates/yeban-mcp/src` 里此前是 **0**（上一节的表在它自己
//! 标注的 ref `8474e4b^` 上读 `Op::SetScene` ① **0** / ② **0**，同表 `Op::SetSection` 读
//! 2 / 10、`Op::SetMacro` 读 2 / 3 —— 模式有效）。本形态把它接上。
//!
//! 落地之后，同一份 git-grep 模式在**本票提交的那个工作树**上的读数（单位 = "匹配到的个数"，
//! 作用域 = `crates/yeban-mcp/src`，与上一节逐字同一对模式；复跑同一对命令在这份文件上
//! 必须读出同一组数）：
//!
//! | 变体 | ① 构造点 | ② 任何提及 | 对照读数（同一模式 / 同一作用域 / 同一工作树） |
//! | :--- | ---: | ---: | :--- |
//! | `Op::SetScene` | **4** | **29** | `Op::SetSection` 2 / 17 |
//! | `Op::RemoveScene` | 3 | 23 | `Op::SetMacro` 2 / 6 |
//! | `Op::RemoveTrack` | 0 | 2 | `Op::SetSection` 2 / 17 |
//! | `Op::InsertDevice` | 0 | 2 | `Op::SetSection` 2 / 17 |
//! | `Op::RemoveDevice` | 0 | 2 | `Op::SetSection` 2 / 17 |
//!
//! 读法：正向对照（`Op::SetScene` 由 0 变成非零）证明"新写下的构造点会被这个模式看见"；
//! 右列证明模式在同一次运行里对别的成员读出非零，因此**仍然为 0 的那三个**
//! （`RemoveTrack` / `InsertDevice` / `RemoveDevice`）是"那里真的没有"，不是"模式把一切都
//! 扫成 0"。⚠ 诚实边界（两条）：① 那三个的 ② 不是 0（各 2 次），因为上一节的表与本节的行文
//! 都提到了它们的名字 —— ② 的 0 只在**未提到**它们的 ref 上成立；② ②列的读数**把本表自己的
//! 行文也算在内**（每一行都写了变体名），因此 ② 是"这份文件此刻的命中数"，不是"功能代码里的
//! 引用数"。① 列不受行文影响（模式要求变体名后跟 `{`），因此它是**只由构造点决定**的读数。
//!
//! ⚠ **就地更正（设备 CRUD 那一票之后）**：上表的 `Op::InsertDevice` / `Op::RemoveDevice`
//! 两行是**那一票之前**的读数，**不改写**（带 ref 的历史读数只标注不改写）。设备 CRUD
//! 落地之后，那两个变体各有了一个真的构造点（[`compile`] 里的两条 match 臂），
//! 因此 ① 列不再是 0；那一票的判据是
//! `device_field_names_are_pinned`／`device_kinds_match_the_model_variant_names`／
//! `insert_device_appends_or_lands_at_the_given_slot_and_is_reversible`／
//! `insert_device_refuses_an_out_of_range_slot_instead_of_clamping`／
//! `insert_device_refuses_a_duplicate_id_and_a_missing_track`／
//! `remove_device_addresses_by_identity_and_reads_the_document`／
//! `device_payload_shapes_fail_loudly`／`device_ops_do_not_need_the_envelope_ids_or_midi`
//! （模块级）与 `edit_notes_device_crud_reaches_the_engine_state_reading_and_undo_restores_it`／
//! `edit_notes_insert_device_refuses_an_out_of_range_slot`（端到端）。
//! 于是 [`OP_KINDS`] 从 17 同步到 19；`Op::RemoveTrack` 那一行**仍然**是 0（上一票之后
//! 它已由另一个形态接上，见该形态自己的小节）。
//!
//! 本票对上一节登记的**三个自由度**逐条裁决（每条都给理由，不冒充规范）：
//!
//! | 自由度 | 本票的决定 | 理由 |
//! | :--- | :--- | :--- |
//! | `sceneId` 可选还是必填 | **必填**（新建与更新都要） | `sceneId` 仍由调用方给出（`removeScene` 的 `sceneId` 同样必填）；`clipId`（`create:true` 省略时）与 `deviceId`（`insertDevice` 省略时）可由服务端派生，派生值分别经 `willCreate.clipPoolEntries[].id` 与 `insertedDeviceIds` 回传。场景身份没有这种派生回传通道，确定性派生又会让两个同名场景撞成一个 ⇒ 派生不是可选项 |
//! | `name` 是否必填 | **新建时必填**；更新时可省（合并） | `SceneV3::name` 是普通 `String`，模型对它**没有任何校验**（`project.rs` 的 `SceneV3::validate` 只查 `tempo`）⇒ 空名会一路静默落盘。`yeban_import_audio` 建材料时同样要求 `name` |
//! | `tempo` / `color` 合并还是整体替换 | **合并**（缺省 = 保留文档现值；显式 `null` = 清空） | 与本工具里 [`LanePatch`] 的口径逐条相同（`{"kind":"setAutomationLane"}` 的 `domain` 也是"`null` 清掉"）。三态**不折叠**：`None`（没提）与 `Some(None)`（明写 `null`）不是同一件事 |
//!
//! 新建与更新由载荷里的 `create` 布尔**显式**区分（缺省 `false`），不靠"文档里没有这个身份
//! 就当作新建"：后者会让一个打错的 `sceneId` **静默建出一个新场景**，而那正是本仓库
//! "响亮失败、绝不静默降级"纪律要拦的形状。`create` 与工具顶层的 `create` 同词同义
//! （`ADR-0001` D48）—— "目标不存在才新建，已存在就响亮拒绝"；两者不可能同时为真
//! （顶层 `create: true` 只放行 `add` 与纯音轨元数据，仍不含 `setScene`）。
//!
//! 形态：`{"kind":"setScene","scene":{...}}` —— 载荷是**自包含**的 `scene` 对象
//! （与 `setAutomationLane` 的 `lane`、`removeAutomationPoint` 的 `point` 同一形状）：
//!
//! ```json
//! {"kind":"setScene","scene":{"create":true,"sceneId":"<ULID>","name":"Verse",
//!                             "tempo":128.0,"color":"#22AA88"}}
//! {"kind":"setScene","scene":{"sceneId":"<ULID>","name":"Verse 2","tempo":null}}
//! ```
//!
//! 撤销载荷 `old_scene` 由 [`compile`] 从**当前文档**读（新建时是 `None`，更新时是整条现值
//! 的克隆）：模型的前置条件要求它逐字等于文档现值，因此本层不采信调用方声明的旧状态。
//! `SetScene` 的逆操作是 [`Op::invert`] 定义的（更新 → 反向 `SetScene`；新建 →
//! `RemoveScene`），因此**新建一次 + 合并**之后，一次 `yeban_undo` 就能把这个场景整条取走。
//!
//! 六条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` / `scene` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownSetSceneOpField"`） |
//! | `scene` 对象里有 [`SET_SCENE_FIELDS`] 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownSetSceneField"`） |
//! | `sceneId` 缺失 / 不是字符串 / 不是合法 ULID | `INVALID_PARAMETER_RANGE`（缺字段走统一的缺字段错误） |
//! | `create: true` 且 `project.scenes` 里**已有**该身份 | `CONFLICT`（`reason = "sceneAlreadyExists"`，与 `create: true` 的 `clipAlreadyExists` 同口径） |
//! | `create` 非真（缺省）且 `project.scenes` 里**没有**该身份 | `ENTITY_NOT_FOUND`（`reason = "sceneNotFound"`，与 `removeScene` 同一个词同一个意思） |
//! | `name` 出现但是空串 / `color` 出现但是空串 / `name` 或 `color` 给了 `null` | `INVALID_PARAMETER_RANGE`（`reason = "sceneNameMustBeNonEmptyString"` / `"sceneColorMustBeNonEmptyString"` / `"sceneNameMustBeString"`） |
//!
//! `tempo` 的**值域与有限性不在本层判**（与 `setParam` 的"值域由模型判"同一纪律）：
//! `SceneV3::validate` 报的 `NonFiniteValue` / `BpmOutOfRange` 经由
//! `domain/error.rs` 的 `code_for_model` 落到 `INVALID_PARAMETER_RANGE` / `OUT_OF_RANGE`，
//! 那两条在**提案模拟**那一步就会跑（`propose_draft` 的整批 `apply`），因此越界的 `tempo`
//! 连提案都建不出来。⚠ 同一场景在**一次调用**里被写两次由
//! [`reject_duplicate_scene_targets`] 在建提案之前响亮拒绝（批内每条的撤销载荷都从调用前的
//! 文档读，第二条必然对不上状态 —— 与 [`reject_duplicate_lane_targets`] 同因）。
//!
//! 目标**不在**顶层 `trackId` / `clipId` 上：本形态自带寻址（`sceneId`），与场景取走形态
//! 同一纪律；它一个音符都不读，因此**不要求**片段是 MIDI，也不碰音轨、片段池、路由图
//! 与曲式段落。
//!
//! ## 音轨实体取走形态（`ops[].kind == "removeTrack"`）
//! —— 关闭"工具面建得出音轨、取不走音轨"这条缺口
//!
//! 与上两节**同型**：模型早就有 [`Op::RemoveTrack`]（载荷 `track_id` + 整条
//! `previous_track` 撤销载荷，`Op::validate` 还拒绝取走主总线），而它在
//! `crates/yeban-mcp` 里的**构造点**实测是 0 —— 与此同时**写侧造得出音轨**：
//! `domain/project_create.rs` 的 `create: true` 分支与 `domain/section_build.rs`
//! 的配器骨架都真的构造 [`Op::AddTrack`]。⇒ 一个 Agent 打开工程后能建音轨、
//! 能改它的音量 / 开关 / 泳道，却**取不走**它；唯一出路是 `yeban_undo`，
//! 而那会连带回退同一提交里的其它一切。读侧一直在报身份
//! （`yeban_query_project` 的 `tracks`）。
//!
//! 本形态关的是"取走**整条音轨实体**"这一半，而且它**自成一层**：它不是"写音轨属性"
//! （那五个音轨属性级形态的目标是**工具顶层**的 `trackId`），因此分类上单列
//! （[`NoteOp::is_track_entity_level`]；`domain::plan_edit_notes` 的提案标题靠它，
//! 否则一次"取走音轨"会被报成"音轨级编辑"）。
//!
//! 形态：`{"kind":"removeTrack","trackId":"<ULID>"}` —— 载荷是**空**的（只有寻址）；
//! 撤销载荷 `previous_track` 由 [`compile`] 从**当前文档**读（模型的前置条件要求它
//! 逐字段等于文档现值，因此本层不采信调用方声明的旧状态）。
//!
//! 三条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有 `kind` / `trackId` 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownRemoveTrackField"`） |
//! | `trackId` 缺失 / 不是字符串 / 不是合法 ULID | `INVALID_PARAMETER_RANGE`（缺字段走统一的缺字段错误） |
//! | `project.tracks` 里没有这个身份 | `ENTITY_NOT_FOUND`（`reason = "trackNotFound"`） |
//! | 这个身份是**主总线** | `CONFLICT`（`reason = "masterBusTrackCannotBeRemoved"`） |
//! | 与别的 `kind` 同给 | `INVALID_PARAMETER_RANGE`（`reason = "removeTrackTakesNoOtherOps"`） |
//! | 与 `placement` 同给 | `INVALID_PARAMETER_RANGE`（`reason = "removeTrackIsNotPlacement"`） |
//!
//! ⚠ **本形态的寻址不用工具顶层的 `trackId`**：那个实参的语义是"目标片段所在的音轨"
//! （[`compile`] 的入口拿它查音轨与片段池），而本形态的寻址在操作对象**自带**的
//! `trackId` 上 —— 与三个路由级形态、段落形态、场景形态同一纪律。顶层 `trackId` /
//! `clipId` 在本形态单独出现时因此**不被读取**（可以给任意合法 ULID）：`removeTrack`
//! 一个音符都不读，也**不要求**片段是 MIDI。
//!
//! 不碰的东西（逐条给理由，不冒充已完成）：**片段池不回收**（池里的材料可能仍被别的
//! 音轨引用；模型 `Op` 全集里也没有资产 / 池级回收变体）；**不查别的音轨的
//! `folder_id`**（`YebanProjectV1::validate` 自己会报悬空引用，而且工具面没有任何形态
//! 能设置 `folder_id`）。
//!
//! ⭐ **路由图现在会一起清**（G2 + T-FIX-2005376，`ADR-0023`）：`RoutingGraph`
//! 只校验端点与重复，**不**校验"节点身份必须对应一条存在的音轨"，因此取走音轨会在
//! 图里留下孤儿节点与悬空边 —— 实测（工单 G2）删 6 条轨后 `yeban_render_master`
//! **整体失败**（"路由图里的源节点没有对应的音轨，无法知道该渲染什么"）。
//! 现在 [`Op::RemoveTrack`] 自己原子地把节点与全部入/出边一起收走；它的撤销载荷
//! 带删除前的路由快照（节点在不在 + 每条边的原字段），一次逆操作同时回轨、回节点、
//! 回边。`domain::plan_edit_notes` **不再**额外插清理 op，避免与原子删轨重复。

//! ## 设备链形态（`ops[].kind == "insertDevice"` / `"removeDevice"`）
//! —— 关闭"工具面看得见设备链、一台都动不了"这条缺口
//!
//! 与前面几节**同型**，但缺口的后果更重：`Op::InsertDevice` / `Op::RemoveDevice` 在
//! `crates/yeban-mcp/src` 里的**构造点**实测都是 **0**（两口径普查见上一节的表），
//! 而读侧一直在报设备链（`yeban_query_engine_state` 的 `tracks[].devices[]`，逐槽带
//! `slotIndex` / `deviceId` / `latencySamples` / `params`）。`DeviceDefinition::
//! latency_samples` 是 PDC 的**唯一**延迟来源（`ARCH-PDC-001`，见 `domain/render.rs`
//! 的 `track_latencies`）⇒ 一台延迟非零的外部设备此前只能**存在于文档里**，
//! 在 MCP 会话里无法被表达。
//!
//! 两个形态都**自带寻址**（操作对象自己的 `trackId`），因此与 [`NoteOp::RemoveTrack`]
//! 同一条纪律：[`NoteOp::is_self_addressed`] 为真时 [`compile`] 与
//! `domain::plan_edit_notes` 不读工具顶层的 `trackId` / `clipId`，也不要求片段是 MIDI。
//! 两条设备形态**允许**同批（换一台设备本来就是两条操作），取走按**身份**（`deviceId`）
//! 而不是按下标（下标会随同批的其它插入 / 取走漂移，身份不会）。
//!
//! `device` 载荷的字段名取**工具面**的 camelCase（[`DEVICE_FIELDS`]），而 `.yeban`
//! 容器里的 `project.json` 用模型 serde 的 snake_case（`latency_samples`）——
//! 这是一处**有自由度**的裁决，理由写在 [`parse_device`] 的文档上，不静默。
//! `device.kind` 的取值则逐字等于模型 serde 的变体名（[`DEVICE_KINDS`]）。
//!
//! 六条刻意设成**响亮失败**的口径（绝不静默降级）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 操作对象里有支持集合之外的键 | `INVALID_PARAMETER_RANGE`（`unknownInsertDeviceField` / `unknownRemoveDeviceField` / `unknownMoveDeviceField`） |
//! | `device` 里有支持集合之外的键（含 snake_case 拼写） | `INVALID_PARAMETER_RANGE`（`unknownDeviceField`） |
//! | `device.params[]` 里有支持集合之外的键 | `INVALID_PARAMETER_RANGE`（`unknownDeviceParamField`） |
//! | ⭐ `device.params[].name` 与某个已识别拼写只差 ≤ 2 个字符（拼错） | `INVALID_PARAMETER_RANGE`（`unknownEffectParam`，带最近邻建议 — #175） |
//! | `device.kind` 不是 [`DEVICE_KINDS`] 里的名字 | `INVALID_PARAMETER_RANGE`（`unknownDeviceKind`） |
//! | `device.latencySamples` 超出 `u32` | `OUT_OF_RANGE`（`latencyOutOfRange`） |
//! | 参数值在收窄到 `f32` **之后**非有限 | `INVALID_PARAMETER_RANGE`（`nonFiniteValue`） |
//! | `device.name` 是空串 | `INVALID_PARAMETER_RANGE`（`deviceNameRequired`） |
//! | `slotIndex` 越界（`> devices.len()`） | `OUT_OF_RANGE`（`deviceSlotOutOfRange`，不夹紧） |
//! | 设备身份在同一条音轨上已存在 | `CONFLICT`（`deviceIdAlreadyInTrack`） |
//! | 目标音轨不存在 | `ENTITY_NOT_FOUND`（`deviceTrackNotFound`） |
//! | `removeDevice` 的身份不在链上 | `ENTITY_NOT_FOUND`（`deviceNotFound`） |
//!
//! 不碰的东西（逐条给理由，不冒充已完成）：**本形态只增删整台设备**，不夹带参数修改 ——
//! 改现有设备的静态参数走 `setParam` 的 `DeviceParam` 目标（那个目标会先过
//! `yeban_render::inserts::resolve_device_param` 的白名单）；**不校验设备链的 DSP 语义**
//! （`yeban-render/src/inserts.rs` 对通道条 / 混响 / 卷积混响**真的**求值，但压缩与
//! 未知旋钮仍不执行 —— 那是 `domain/render.rs` 的 `deviceChainDsp` 登记面）；**不允许插入重复身份**（模型 `Op::validate` 的
//! `DuplicateEntityId`，本层提前报 `deviceIdAlreadyInTrack`）。

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr as _;

use serde_json::{Map, Value};

use yeban_model::clip_ops::{
    ChordStaggerParams, StaggerDirection, VelocityShapeParams, quantize_micro_timing,
    quantize_tick, shape_velocities, stagger_micro_offsets,
};
use yeban_model::music::{
    MICRO_TIMING_MAX_ABS, MIDI_CHANNEL_MAX, MIDI_PITCH_MAX, MIDI_VELOCITY_MAX,
    PITCH_BEND_CENTS_MAX_ABS, PROBABILITY_MAX, PROBABILITY_MIN, RATCHET_MAX, RATCHET_MIN,
};
use yeban_model::{
    AssetHash, AutomationLane, AutomationTarget, AutomationValueDomain, AutomationWriteMode,
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, EntityId,
    KeySignature, LaunchQuantization, LoopConfig, MidiNote, Op, ParameterValue, RoutingEdge,
    RoutingKind, SamplerBinding, SceneV3, SectionV3, SlideConfig, TimeSignature, TrackKind,
    TrackV3, TransportConfig, YebanProjectV1,
};
// 设备参数的**序数 → 稳定身份**解析与**名字白名单**只有一份：`#263` 落在 render 里。
// ⛔ 本层不复制第二份（否则 `paramNotSupported` 会有两个字面量来源）。
use yeban_render::inserts::{UnresolvedReason, resolve_device_param};

use super::error::{Fault, from_model};
use super::extension_pure::LaneKind;
use super::humanize::{self, HumanizeModel, StructuredParams};
// ⚠ `setAsset` 的许可判定**复用** `import_audio` 的那一份（⛔ 不复制第二套）。
use super::ids::deterministic_id;
use super::import_audio::require_allowed_licence;
// ⚠ `setTimeSignature` 的**解析与形状/值域判定**复用 `project_create` 的那一份
// （`create:true` 的 `timeSignature` 实参）—— ⛔ 本层不写第二个 "N/D" 解析器，
// 也不抄 `1..=32` / `{1,2,4,8,16,32}` 的表（模型的 `TimeSignature::validate` 是
// 唯一事实源，`parse_time_signature` 只是它的形状层）。
use super::project_create::{TIME_SIGNATURE_PARAM, parse_time_signature};

/// `create: true` 且没给 `clipName` 时的片段名（**不是**身份，只是给人看的标签）。
pub const DEFAULT_NEW_CLIP_NAME: &str = "Clip";

/// 材料创建形态的开关实参名（`arguments.create`，缺省 `false` = 旧行为）。
///
/// 名字与 `yeban_open_project` 的 `create` **同词同义**（`ADR-0001` D48 的口径：
/// 同一个词必须同一个意思）—— "目标不存在才新建，已存在就响亮拒绝"。
pub const CREATE_PARAM: &str = "create";

/// 材料创建形态的片段名实参（`arguments.clipName`，可选）。
pub const CLIP_NAME_PARAM: &str = "clipName";

/// `add` 音符对象里的**概率触发**字段名（`ops[].note.probability`，可选）。
///
/// 语义与判定入口都在**模型层**，本层只负责搬运字面值：
///
/// - 取值域 `0.0..=1.0`（含端点），由 [`MidiNote::validate`] 把关 ⇒ 越界是
///   `ProbabilityOutOfRange` ⇒ 契约码 `OUT_OF_RANGE`（见 [`super::error::code_for_model`]）；
/// - 缺省（不写这个字段）= `None` = **必然触发**，与加这个字段之前逐字节相同；
/// - "这一遍响不响"由 `MidiNote::triggers(rng_seed)` **确定性**裁决
///   （`MODEL-AST-005`），实时引擎与离线母带用的是同一个入口。
pub const PROBABILITY_FIELD: &str = "probability";

/// `add` 音符对象里的**连击**字段名（`ops[].note.ratchet`，可选）。
///
/// 语义与判定入口都在**模型层**（[`MidiNote::ratchet`]）：`None` 等价于 1；
/// 取值域 `1..=16` 由 [`MidiNote::validate`] 把关（`RATCHET_MIN`/`RATCHET_MAX`）
/// ⇒ 越界是 `RatchetOutOfRange` ⇒ 契约码 `OUT_OF_RANGE`。
///
/// 为什么本字段值得一条工具面通路：离线母带渲染器**已经**按模型语义展开它
/// （`crate::domain::render` 的连击一节：`step = (duration_ticks / ratchet).max(1)`，
/// 与实时引擎同一条公式），但在这个字段接线之前**没有任何工具**能写它 ——
/// 于是"渲染器会展开连击"这件已实现的能力在 17 个工具的面上**不可达**。
/// 交付形态：只搬字面值进 `MidiNote`，"怎么分"不在这层另立第二份规则。
pub const RATCHET_FIELD: &str = "ratchet";

/// `add` 音符对象里的**微时序**字段名（`ops[].note.microTimingTicks`，可选，单位：tick）。
///
/// 语义与判定入口都在**模型层**（[`MidiNote::micro_timing_ticks`]）：`None` 等价于 0；
/// 取值域 `-240..=240` 由 [`MidiNote::validate`] 把关（`MICRO_TIMING_MAX_ABS`）
/// ⇒ 越界是 `MicroTimingOutOfRange` ⇒ 契约码 `OUT_OF_RANGE`。
///
/// 渲染器同样**已经**把它并入起点（`crate::domain::render` 的排程：
/// `placement.start_tick + note.start_tick + micro_timing_ticks`，经
/// `crate::domain::render_math::note_frame_span`）。
pub const MICRO_TIMING_FIELD: &str = "microTimingTicks";

/// `add` 音符对象里的**弯音曲线**字段名（`ops[].note.pitchBendCurve`，可选）。
///
/// 形状是 `[tick, cents]` 二元组的数组；坐标与值域的**唯一**权威是
/// `docs/adr/ADR-0012-pitch-bend-curve-contract.md`：
///
/// - `tick` 是**音符局部**坐标（D1），首点可以是任意 `tick >= 0`（D4：首点之前
///   `cents` 取 `0`，因此 `[[240, 200]]` 合法）；
/// - `cents` 相对 `note.pitch`，闭区间
///   `-PITCH_BEND_CENTS_MAX_ABS..=PITCH_BEND_CENTS_MAX_ABS`（D2，±1200）；
/// - tick **严格**升序（D3，重复 tick 即错）；点落在鸣响区间之外**允许**（D6，
///   那些点永不采样）；
/// - 检查顺序**照抄**模型（升序先于 `cents`，D7）⇒ 同一份输入在两层报同一个错误。
///
/// 取值的权威判定仍在模型层（[`MidiNote::validate`] → `validate_pitch_bend_curve`）；
/// 本层只额外把 `field` / `index` 放进拒绝载荷里。
///
/// ⚠ `#311c` 之前这个键会被 [`reject_unknown_note_fields`] **响亮拒绝**（工具面
/// 没有写入通路）；现在它是 [`NOTE_FIELDS`] 的一员，母带渲染器与引擎**真的**求值它
/// （`#311b`：音符局部 64 样本网格重算 `phase_inc`）。
pub const PITCH_BEND_CURVE_FIELD: &str = "pitchBendCurve";

/// `add` 音符对象里的**滑音**字段名（`ops[].note.slide`，可选）。
///
/// 形状：`{ "durationTicks": <非零 tick>, "targetPitch": <0..=127>,
/// "curve": <四个规范名之一，可选，缺省 Linear> }`。
///
/// 曲线词表**只有一份**：`crate::domain::automation::parse_curve`（名字表
/// `extension_pure::CURVE_NAMES`，与模型 `CurveType` 的双射由判据
/// `every_name_table_agrees_with_the_model_enum` 钉住）—— 本层⛔ 不复制第二套拼写。
///
/// 语义与求值在模型/引擎：`slide` 与 `pitch_bend_curve` 同时存在时**相加**（`ADR-0012`
/// D9），曲线的数学只有 `CurveType::ease` 一份实现。
pub const SLIDE_FIELD: &str = "slide";

/// `slide` 对象里的**时值**字段名（可选字段 `slide` 的必填子字段，单位 tick）。
pub const SLIDE_DURATION_FIELD: &str = "durationTicks";

/// `slide` 对象里的**目标音高**字段名（必填，MIDI `0..=127`）。
pub const SLIDE_TARGET_PITCH_FIELD: &str = "targetPitch";

/// `slide` 对象里的**曲线形状**字段名（可选，缺省 `Linear`）。
pub const SLIDE_CURVE_FIELD: &str = "curve";

/// `slide` 对象**允许**出现的全部键。
///
/// 与 `note` 顶层同一口径：集合之外的键**响亮拒绝**并列出这一份支持集合，
/// 绝不静默丢弃。
pub const SLIDE_FIELDS: [&str; 3] = [
    SLIDE_DURATION_FIELD,
    SLIDE_TARGET_PITCH_FIELD,
    SLIDE_CURVE_FIELD,
];

/// `add` 音符对象里的 **MIDI 通道**字段名（`ops[].note.channel`，可选，`0..=15`）。
pub const CHANNEL_FIELD: &str = "channel";

/// `add` 音符对象里的**歌词音节**字段名（`ops[].note.syllable`，可选，字符串）。
pub const SYLLABLE_FIELD: &str = "syllable";

/// `add` 音符对象里的**音素序列**字段名（`ops[].note.phonemes`，可选，字符串数组）。
///
/// 缺省 = 空数组 = 逐字节等于接线之前的行为（模型侧与 `pitch_bend_curve` 对偶，
/// `Vec::is_empty` 时不写进归档）。语义与求值在模型/渲染层，本层只做形状搬运。
pub const PHONEMES_FIELD: &str = "phonemes";

/// `add.note` 对象**允许**出现的全部键。
///
/// 与 [`parse_note`] 真正读取的键**同源**（判据 `expressive_note_field_names_are_pinned`
/// 钉住"不多报"）：集合之外的键一律**响亮拒绝**（[`reject_unknown_note_fields`]），
/// 绝不静默丢弃 —— 顶层实参已经是这个口径（`ToolCall` 的 `UnknownParam`：拼错的参数
/// 必须被拒绝、不能静默忽略），同一条纪律不许只守一层。
pub const NOTE_FIELDS: &[&str] = &[
    "id",
    "startTick",
    "pitch",
    "durationTicks",
    "velocity",
    CHANNEL_FIELD,
    PROBABILITY_FIELD,
    RATCHET_FIELD,
    MICRO_TIMING_FIELD,
    PITCH_BEND_CURVE_FIELD,
    SLIDE_FIELD,
    SYLLABLE_FIELD,
    PHONEMES_FIELD,
];

/// `ops[].kind` 的**音符时间位置**形态名（写 [`Op::SetNoteTiming`]）。
///
/// ⚠ 与模型 `Op` 变体名同词（`SetNoteTiming` 的小驼峰），与四个既有音符形态
/// （`add` / `delete` / `move` / `velocity`）同一条命名规则。
///
/// ⚠ **本形态补上了什么**：模型里 `start_tick` / `duration_ticks` 此前**只在 `add`
/// 时**给定（`move` 只平移起点、⛔ 改不了时值）⇒ 改时值只能"删 + 加"，而那要求
/// 调用方把概率 / 连击 / 微时序 / 滑音 / 弯音曲线等表现力字段全部抄一遍
/// （漏抄一个就是**静默的表现力丢失**），且操作日志里留下**两条** op。
pub const SET_NOTE_TIMING_KIND: &str = "setNoteTiming";

/// 音符时间位置形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_NOTE_TIMING_NOTE_FIELD: &str = "noteId";

/// 音符时间位置形态的**起点**字段名（`ops[].startTick`，必填，`u64` tick）。
pub const SET_NOTE_TIMING_START_FIELD: &str = "startTick";

/// 音符时间位置形态的**时值**字段名（`ops[].durationTicks`，必填，正整数 tick）。
///
/// ⚠ `0` 由模型 `MidiNote::validate` 的 `ZeroDuration` 响亮拒绝（契约码 `OUT_OF_RANGE`）
/// —— 本层⛔ 不自造第二条口径（与 [`SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD`] 同一纪律）。
pub const SET_NOTE_TIMING_DURATION_FIELD: &str = "durationTicks";

/// 音符时间位置形态允许出现的**全部**键（判别键 + 三个必填字段）。
///
/// ⚠ 两个旧值**不在**这里：它们由 [`compile`] 从**当前文档**读（⛔ 不信调用方声明），
/// 与 `delete` / `velocity` 的撤销载荷同一条纪律。多写一个键是**响亮失败**。
pub const SET_NOTE_TIMING_FIELDS: [&str; 4] = [
    "kind",
    SET_NOTE_TIMING_NOTE_FIELD,
    SET_NOTE_TIMING_START_FIELD,
    SET_NOTE_TIMING_DURATION_FIELD,
];

/// `ops[].kind` 的**音符表现力**形态名（写 [`Op::SetNoteExpression`]）。
///
/// ⚠ 与模型 `Op` 变体名同词（`SetNoteExpression` 的小驼峰）。
///
/// ⚠ **本形态补上了什么**：`probability` / `ratchet` / `micro_timing_ticks` 此前**只在
/// `add` 时**由 `note` 对象给定，之后**没有任何通路** ⇒ ⭐ **音符建得出、表情改不了**：
/// 改一个概率只能删 + 加，而那会**换掉音符身份** —— `MidiNote::triggers` 的确定性哈希
/// 只用 `id` ⇒ 触发结果会跟着变。三个字段都有**行为重量**（`yeban_render_master` 真的
/// 消费它们：概率触发、连击细分、起点偏移）。
///
/// ⚠ **整体替换而不是逐字段**（照 [`SET_TRANSPORT_CONFIG_KIND`]）：三个键**全部必填**，
/// `null` = 清空 = 模型的 `None`（必然触发／等价于 1／无偏移）—— ⛔ 缺键**不等于** `null`
/// （缺键是"没陈述这个字段"，而本形态没有"保留现值"的合并语义）。
pub const SET_NOTE_EXPRESSION_KIND: &str = "setNoteExpression";

/// 音符表现力形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
///
/// 与 [`SET_NOTE_TIMING_NOTE_FIELD`] **同一个字面量**（同一个词 = 同一个意思）。
pub const SET_NOTE_EXPRESSION_NOTE_FIELD: &str = SET_NOTE_TIMING_NOTE_FIELD;

/// 音符表现力形态的**概率**字段名（`ops[].probability`，必填，`0.0..=1.0` 的数字或 `null`）。
///
/// ⚠ 与 `add.note.probability` **同一个字面量**；值域照抄 `MidiNote::validate`
/// （有限 ∧ `0.0..=1.0`），越界报既有的 `ProbabilityOutOfRange` ⇒ 契约码 `OUT_OF_RANGE`
/// （⛔ 本层不另造区间）。
pub const SET_NOTE_EXPRESSION_PROBABILITY_FIELD: &str = PROBABILITY_FIELD;

/// 音符表现力形态的**连击**字段名（`ops[].ratchet`，必填，`1..=16` 的整数或 `null`）。
pub const SET_NOTE_EXPRESSION_RATCHET_FIELD: &str = RATCHET_FIELD;

/// 音符表现力形态的**微时序**字段名（`ops[].microTimingTicks`，必填，
/// `-240..=240` 的整数或 `null`）。
pub const SET_NOTE_EXPRESSION_MICRO_TIMING_FIELD: &str = MICRO_TIMING_FIELD;

/// 音符表现力形态允许出现的**全部**键（判别键 + 一个身份 + 三个必填值）。
///
/// ⚠ 三个旧值**不在**这里：它们由 [`compile`] 从**当前文档**读（⛔ 不信调用方声明），
/// 与 `delete` / `velocity` / `setNoteTiming` 的撤销载荷同一条纪律。
pub const SET_NOTE_EXPRESSION_FIELDS: [&str; 5] = [
    "kind",
    SET_NOTE_EXPRESSION_NOTE_FIELD,
    SET_NOTE_EXPRESSION_PROBABILITY_FIELD,
    SET_NOTE_EXPRESSION_RATCHET_FIELD,
    SET_NOTE_EXPRESSION_MICRO_TIMING_FIELD,
];

/// `ops[].kind` 的**音符音高形状**形态名（写 [`Op::SetNotePitchShape`]）。
///
/// ⚠ 与模型 `Op` 变体名同词（`SetNotePitchShape` 的小驼峰）。
///
/// ⚠ **本形态补上了什么**：`pitchBendCurve` / `slide` 此前**只在 `add` 的 `note`
/// 对象里**能给一次（`#311c`），之后**没有任何通路** ⇒ ⭐ **音符建得出、音高形状改不了**：
/// 改一条弯音曲线只能删 + 加，而那会**换掉音符身份** —— `MidiNote::triggers` 的
/// 确定性哈希只用 `id` ⇒ 触发结果会跟着变。两个字段都有**听觉重量**
/// （`yeban_render_master` 真的求值它们，且同时存在时**相加**，`ADR-0012` D9）。
///
/// ⚠ **整体替换而不是逐字段**：弯音与滑音是**一个作者选择**（照
/// [`SET_TRANSPORT_CONFIG_KIND`] 的同一条裁决）⇒ 两个新值一起移动，一条 `Op` 一步撤销。
///
/// ⚠ **载荷只带新值**（与 [`SET_NOTE_EXPRESSION_KIND`] 同一条口径）：两个旧值由
/// [`compile`] 从**当前文档**读后填进模型 `Op`，⛔ 不采信调用方声明。把
/// `oldPitchBendCurve` / `oldSlide` 写进载荷是**未知键**，响亮拒绝 —— 那正是
/// `oldProbability` 对 `setNoteExpression` 的待遇（同一个教训：最像"写对了"的错法
/// 就是把旧值也写进来，而它会被静默忽略）。
pub const SET_NOTE_PITCH_SHAPE_KIND: &str = "setNotePitchShape";

/// 音符音高形状形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
///
/// 与 [`SET_NOTE_EXPRESSION_NOTE_FIELD`] **同一个字面量**。
pub const SET_NOTE_PITCH_SHAPE_NOTE_FIELD: &str = SET_NOTE_EXPRESSION_NOTE_FIELD;

/// 音符音高形状形态的**新弯音曲线**字段名（必填，`[[tick, cents], ...]`）。
///
/// ⚠ 名字刻意保留 `add` 路径的 `pitchBendCurve` 词面（同一个概念 = 同一个词），
/// 只加 `new*` 前缀。形状与值域由**同一个**读取器把关
/// （[`read_pitch_bend_curve_value`]），⛔ 不复制第二套。
///
/// ⚠ "无弯音"**只有一种拼法 —— 空数组 `[]`**；`null` 这里是**形状错误**
/// （模型的 `pitch_bend_curve` 是 `Vec`，⛔ 不是 `Option`）。
pub const SET_NOTE_PITCH_SHAPE_NEW_BEND_FIELD: &str = "newPitchBendCurve";

/// 音符音高形状形态的**新滑音**字段名（必填，对象或 `null` = 清空）。
pub const SET_NOTE_PITCH_SHAPE_NEW_SLIDE_FIELD: &str = "newSlide";

/// 音符音高形状形态允许出现的**全部**键（判别键 + 一个身份 + 两个必填新值）。
///
/// ⚠ 两个值**全部必填**（照 `setNoteExpression` 的三个新值）：`null` 只对 `slide`
/// 有意义（`null` = 清空 = 模型的 `None`）；弯音用**空数组**表示无弯音。
/// ⚠ **旧值不在载荷里**：它们由 [`compile`] 从**当前文档**读（与 `setNoteExpression`
/// 的三个旧值同一条纪律）。把 `oldPitchBendCurve` / `oldSlide` 写进来是**未知键**，
/// 走 [`reject_set_note_pitch_shape_fields`]（reuse 同一条拒绝路径），响亮拒绝并列出
/// 本集合 —— ⛔ 不静默忽略。
pub const SET_NOTE_PITCH_SHAPE_FIELDS: [&str; 4] = [
    "kind",
    SET_NOTE_PITCH_SHAPE_NOTE_FIELD,
    SET_NOTE_PITCH_SHAPE_NEW_BEND_FIELD,
    SET_NOTE_PITCH_SHAPE_NEW_SLIDE_FIELD,
];

/// `ops[].kind` 的**逐点弯音**形态名（写 [`Op::SetNotePitchBendPoint`]，ADR-0019）。
///
/// ⚠ **本形态补上了什么**：`setNotePitchShape` 只能**整条重写**曲线 ⇒ 改一个点要
/// 重传全部点，"删掉一个点"还要先读回整条曲线（用"缺席"表达删除）。本形态让调用方
/// 只描述**这一个** tick：
///
/// - `cents` 是整数 ⇒ 在 `tick` 处插入或改值（该 tick 原先有没有点由本层从当前文档读）；
/// - `cents` 是 `null` ⇒ 删除该 tick 的点；
/// - **缺键** ⛔ 不等于 `null`（照 `setNoteExpression` / `setTempoPoint` 的口径）。
///
/// ⚠ 值域与 `add` 的 `pitchBendCurve` **同一份**（±1200 音分，`ADR-0012` D2），
/// ⛔ 不复制第二张表。
pub const SET_PITCH_BEND_POINT_KIND: &str = "setPitchBendPoint";

/// 逐点弯音形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_PITCH_BEND_POINT_NOTE_FIELD: &str = SET_NOTE_PITCH_SHAPE_NOTE_FIELD;

/// 逐点弯音形态的**点坐标**字段名（绝对 tick，必填，非负整数）。
pub const SET_PITCH_BEND_POINT_TICK_FIELD: &str = "tick";

/// 逐点弯音形态的**音分**字段名（必填、可为 `null` = 删除该点）。
pub const SET_PITCH_BEND_POINT_CENTS_FIELD: &str = "cents";

/// 逐点弯音形态允许出现的**全部**键（判别键 + 一个身份 + 坐标 + 音分）。
pub const SET_PITCH_BEND_POINT_FIELDS: [&str; 4] = [
    "kind",
    SET_PITCH_BEND_POINT_NOTE_FIELD,
    SET_PITCH_BEND_POINT_TICK_FIELD,
    SET_PITCH_BEND_POINT_CENTS_FIELD,
];

/// `yeban_edit_notes` 的**摆放**实参名（`arguments.placement`，可选）。
///
/// 语义：把**已经在 `clip_pool` 里**的片段摆到 `trackId` 的时间轴上
/// （模型 `Op::AddClipPlacement`，渲染器**真的**消费它 —— `crate::domain::render`
/// 只遍历 `track.clips`，池子里没被摆放的片段一帧都不出声）。
///
/// 为什么扩本工具而不新增工具：台账 `docs/ledger/mcp-tools-expansion-notes.md` §6 的
/// needs-6 记的事实是"没有『放置/引用片段』的工具"，并给出两条出路 —— 新增
/// `yeban_place_clip`，**或扩展 `yeban_edit_notes`**。`ADR-0001` **D46** 的扩张原则是
/// "先扩既有工具的参数，只有确实不合适才新增工具"，而新增工具必须同步
/// `schemas/mcp-tools.schema.json` 的 `name.enum` + `ExtensionToolArguments` + `allOf`
/// 三处（本线禁改 `schemas/**`）。
///
/// 本工具此前已经有 `create: true`（**建**材料，`f1098e2`）这一形态；本参数补上它的
/// 下一半（**摆**材料）。`§7.2` 的参数表因此**一字未动**：`ops` 仍是必填实参
/// （只摆放的调用给空数组，见 [`parse_ops`] 的空数组口径）。
pub const PLACEMENT_FIELD: &str = "placement";

/// 音频摆放的**素材内起点**（帧, 0 起; 与模型 `ClipPlacement::source_start_samples` 同名同单位）。
///
/// 只对音频片段有意义：它改"从素材第几帧开始读"，⛔ 不移动摆放的时间轴，
/// 也⛔ 不是 `offsetSamples`（后者是 ±100ms 相位对齐）。非音频片段给了它就响亮拒绝。
pub const SOURCE_START_SAMPLES_FIELD: &str = "sourceStartSamples";

/// `placement` 对象里 `add` 形态**允许**出现的全部键。
///
/// 与 [`parse_placement`] 真正读取的键**同源**（判据 `placement_field_names_are_pinned`
/// 钉住"不多报"）：集合之外的键一律**响亮拒绝**
/// （[`reject_placement_fields`]），绝不静默丢弃 —— 与 [`NOTE_FIELDS`] 同一口径。
///
/// 这个词表**只**管 `add` 形态的**内容键**：`kind` 是形态判别键，不在本表里。
pub const PLACEMENT_FIELDS: &[&str] = &[
    "startTick",
    "durationTicks",
    "placementId",
    "muted",
    LOOP_ENABLED_FIELD,
    LOOP_START_TICK_FIELD,
    LOOP_END_TICK_FIELD,
    FADE_IN_TICKS_FIELD,
    FADE_OUT_TICKS_FIELD,
    SOURCE_START_SAMPLES_FIELD,
];

/// ⭐ `#241`：`add` 摆放的循环开关（`placement.loopEnabled`，可选；缺省 `false`）。
///
/// 语义与展开规则**只有一份**（`yeban-model` 的 `ClipPlacement::loop_repeat` / `note_copies`，[ADR-0010 D5]）：
/// 启用且 `loopStartTick < loopEndTick < durationTicks` 时，区间按
/// `loopEndTick - loopStartTick` 为周期重复、铺满摆放（`N = ceil((duration - start) / L)`）。
///
/// 为什么这个旋钮值得工具面：渲染器**已经**能展开循环（`#241`），但在这个字段
/// 之前**没有任何工具**能写 `ClipPlacement::loop_config` —— 一个 4 小节 loop
/// 只能让 agent 把音符手写 N 遍。交付形态：只搬字面值进 `LoopConfig`，
/// "怎么展开"不在这层另立第二份规则（与 `ratchet`/`probability` 同一纪律）。
pub const LOOP_ENABLED_FIELD: &str = "loopEnabled";

/// ⭐ `#241`：循环区间起点（`placement.loopStartTick`，可选；缺省 0，摆放相对 tick）。
///
/// 给出 `loopStartTick`/`loopEndTick` 时必须同时 `loopEnabled: true`：
/// 关闭循环却给区间是**自相矛盾**的载荷，响亮拒绝（不静默丢弃）。
pub const LOOP_START_TICK_FIELD: &str = "loopStartTick";

/// ⭐ `#241`：循环区间终点（`placement.loopEndTick`，可选；启用时缺省 = 片段内容长度，
/// 推不出内容长度时 = `durationTicks`）。
pub const LOOP_END_TICK_FIELD: &str = "loopEndTick";

/// ⭐ T-FIX-374：淡入时长（`placement.fadeInTicks`，可选；tick，必须 > 0）。
///
/// ⛔ **只对音频片段成立**（T-FIX-439）：等功率包络只在音频路径施加，MIDI/乐器
/// 片段的排程路径不读这个字段 ⇒ 给非音频片段带它会报 `placementFieldNotApplicable`。
///
/// 等功率包络只在渲染层施加（`yeban-model::clip_fade` 是唯一一份窗口/曲线定义）；
/// 本层只搬字面值与校验。与 [`FADE_OUT_TICKS_FIELD`] 之和不得超过 `durationTicks`。
pub const FADE_IN_TICKS_FIELD: &str = "fadeInTicks";

/// ⭐ T-FIX-374：淡出时长（`placement.fadeOutTicks`，可选；tick，必须 > 0）。
pub const FADE_OUT_TICKS_FIELD: &str = "fadeOutTicks";

/// `placement.kind` 的字段名（形态判别键，可选；缺省 = [`PLACEMENT_KIND_ADD`]）。
///
/// 与 `ops[].kind` 同一风格：`kind` 说的是"这一次摆放编辑是哪个动词"，
/// 其余键是那个动词的载荷。
pub const PLACEMENT_KIND_FIELD: &str = "kind";

/// `placement.kind` 的**新增**形态：把**已在池子里**的片段摆到时间轴上
/// （[`Op::AddClipPlacement`]）。也是 `kind` 缺省时的形态 ⇒ 缺省路径逐字节不变。
pub const PLACEMENT_KIND_ADD: &str = "add";

/// `placement.kind` 的**平移**形态：改动一条**已经存在**的摆放的起点。
pub const PLACEMENT_KIND_MOVE: &str = "move";

/// `placement.kind` 的**取走**形态：把一条**已经存在**的摆放从时间轴上移除。
pub const PLACEMENT_KIND_REMOVE: &str = "remove";

/// `placement.kind` 的**素材内起点**形态：改一条**已有**音频摆放从素材第几帧开始读
/// （`sourceStartSamples`，帧）。摆放身份不变，时间轴与时长都不动。
pub const PLACEMENT_KIND_SOURCE_START: &str = "sourceStart";

/// `placement.kind` 的**改时长**形态（T-FIX-1424）：带 `placementId` 与 `durationTicks`，
/// 一次调用把已有摆放 `3840 → 61440` 等；`placementId` / `startTick` 不变，
/// 编译成模型 `Op::SetClipPlacementDuration`。时长非法（0 / 溢出 / 淡入淡出越界）
/// 由模型校验响亮拒绝，摆放不变。
pub const PLACEMENT_KIND_RESIZE: &str = "resize";

/// `placement.kind` 的合法取值集合（错误信息与判据共用同一份真相）。
pub const PLACEMENT_KINDS: [&str; 5] = [
    PLACEMENT_KIND_ADD,
    PLACEMENT_KIND_MOVE,
    PLACEMENT_KIND_REMOVE,
    PLACEMENT_KIND_SOURCE_START,
    PLACEMENT_KIND_RESIZE,
];

/// `sourceStart` 形态允许出现的全部键（判别键 + 摆放身份 + 素材内起点）。
pub const PLACEMENT_SOURCE_START_FIELDS: [&str; 3] = [
    PLACEMENT_KIND_FIELD,
    "placementId",
    SOURCE_START_SAMPLES_FIELD,
];

/// `placement.add` 自带的目标音轨键（T-FIX-709）。
///
/// 它只属于 `add` 形态：`move` / `remove` 作用于一条**已有**摆放，轨道由那条摆放
/// 决定 —— 两形态的词表因此不变（多给 `trackId` 走 `placementFieldNotApplicable`）。
pub const PLACEMENT_TARGET_TRACK_FIELD: &str = "trackId";

/// `add` 形态允许的键 = [`PLACEMENT_FIELDS`] **加上**判别键。
///
/// 单列一个常量是为了不动 [`PLACEMENT_FIELDS`]：后者是 `add` 形态的内容键表，
/// 由判据 `placement_field_names_are_pinned` 逐个钉住；扩展形态时**不改**那张表。
pub const PLACEMENT_ADD_FIELDS: &[&str] = &[
    PLACEMENT_KIND_FIELD,
    PLACEMENT_TARGET_TRACK_FIELD,
    "startTick",
    "durationTicks",
    "placementId",
    "muted",
    LOOP_ENABLED_FIELD,
    LOOP_START_TICK_FIELD,
    LOOP_END_TICK_FIELD,
    FADE_IN_TICKS_FIELD,
    FADE_OUT_TICKS_FIELD,
    SOURCE_START_SAMPLES_FIELD,
];

/// `move` 形态允许的键：判别键 + 被平移的摆放身份 + **新的**起点。
///
/// `durationTicks` / `muted` 不在 `move` 的表里：[`Op::MoveClipPlacement`] 的载荷**只有**
/// `old_start_tick` / `new_start_tick`；要改时长请用 T-FIX-1424 的 `placement.kind:"resize"`
/// （编译成 [`Op::SetClipPlacementDuration`]），要改静音用 `setClipPlacementMuted`。
/// 在 `move` 里给出这两个键是**已知但此形态不适用**，[`reject_placement_fields`] 会响亮拒绝
/// （`placementFieldNotApplicable`），绝不静默丢弃。
pub const PLACEMENT_MOVE_FIELDS: &[&str] = &[PLACEMENT_KIND_FIELD, "startTick", "placementId"];

/// `remove` 形态允许的键：判别键 + 被取走的摆放身份。
pub const PLACEMENT_REMOVE_FIELDS: &[&str] = &[PLACEMENT_KIND_FIELD, "placementId"];

/// `resize` 形态允许的键（T-FIX-1424）：判别键 + 摆放身份 + 新时长。
pub const PLACEMENT_RESIZE_FIELDS: &[&str] =
    &[PLACEMENT_KIND_FIELD, "placementId", "durationTicks"];

/// `ops[].kind` 的**静态混音值**形态名（写 [`Op::SetParam`]）。
///
/// 与模型 `Op` 变体名同词（`SetParam` 的小驼峰），与其余四个 kind
/// （`add` / `delete` / `move` / `velocity`）同一风格。
pub const SET_PARAM_KIND: &str = "setParam";

/// `setParam` 的**目标**字段名（`ops[].lane`，必填）。
///
/// 借用 `yeban_edit_automation` 的同名实参与 [`LaneKind`] 的同一份词汇表
/// （`ADR-0001` D48：同一个词必须同一个意思）——目标名逐字等于 `project.json` 的变体名。
pub const SET_PARAM_LANE_FIELD: &str = "lane";

/// `setParam` 的**新值**字段名（`ops[].value`，必填，数字）。
pub const SET_PARAM_VALUE_FIELD: &str = "value";

/// `setParam` 写**设备参数**时的**槽位下标**字段名（`ops[].slotIndex`，`lane == "DeviceParam"` 时必填）。
///
/// 与 `yeban_edit_automation` / `insertDevice` 的同一字段逐字同词：它们是同一份
/// `track.devices` 的同一个序数（`ADR-0001` D48）。
pub const SET_PARAM_SLOT_FIELD: &str = "slotIndex";

/// `setParam` 写**设备参数**时的**参数下标**字段名（`ops[].paramIndex`，`lane == "DeviceParam"` 时必填）。
///
/// 与 `yeban_edit_automation` 的同一字段逐字同词：它们是同一份 `device.params` 的同一个序数。
pub const SET_PARAM_PARAM_FIELD: &str = "paramIndex";

/// `setParam` 写**设备参数**时的**按名寻址**字段名（`ops[].paramName`，可选）。
///
/// 与 `yeban_edit_automation` 的 `paramName` 实参逐字同词（`ADR-0001` D48）：
/// 给了它，`paramIndex` 降为可选（两者至少给一个；并存时必须指向同一个参数）。
/// 名字在编译期按目标设备实例自己的 `params` 解析成下标，落盘的模型目标
/// 仍然是纯下标形态 —— 工程文件里不新增任何字段。
pub const SET_PARAM_PARAM_NAME_FIELD: &str = "paramName";

/// `setParam` 的**可选逐条目标音轨**字段名（`ops[].trackId`，缺省 = 顶层 `trackId`）。
///
/// 与 `insertDevice` / `removeTrack` / `setTrackName` 的同一字段逐字同词
/// （`ADR-0001` D48）；本形态里它是**可选**的 —— 省略 = 逐字节回退到顶层 `trackId`。
pub const SET_PARAM_TRACK_FIELD: &str = "trackId";

/// `setParam` 操作对象允许出现的**全部**键（判别键 + 目标 + 新值 + 设备寻址）。
///
/// 与 `setRoutingGain` / `setTrackDelay` 等封闭形态同一纪律：拼错的键必须响亮拒绝，
/// ⛔ 不静默忽略、不回退到顶层或缺省值。`slotIndex` / `paramIndex` / `paramName`
/// 是否适用由 `lane` 决定，但键名本身必须在这张表里。
pub const SET_PARAM_FIELDS: [&str; 7] = [
    "kind",
    SET_PARAM_LANE_FIELD,
    SET_PARAM_VALUE_FIELD,
    SET_PARAM_TRACK_FIELD,
    SET_PARAM_SLOT_FIELD,
    SET_PARAM_PARAM_FIELD,
    SET_PARAM_PARAM_NAME_FIELD,
];

/// `ops[].kind` 的**音轨静音**形态名（写 [`Op::SetTrackMute`]）。
///
/// 与模型 `Op` 变体名同词（`SetTrackMute` 的小驼峰），与 [`SET_PARAM_KIND`] 同一条规则。
pub const SET_TRACK_MUTE_KIND: &str = "setTrackMute";

/// `ops[].kind` 的**音轨独奏**形态名（写 [`Op::SetTrackSolo`]）。
pub const SET_TRACK_SOLO_KIND: &str = "setTrackSolo";

/// `ops[].kind` 的**音轨极性反转**形态名（写 [`Op::SetTrackPolarity`]）。
///
/// 手动相位对齐第一层。与 [`SET_TRACK_MUTE_KIND`] 同族：载荷就是一个布尔
/// （`ops[].value`），走同一条 [`TrackFlag`] 通路。
pub const SET_TRACK_POLARITY_KIND: &str = "setTrackPolarity";

/// `ops[].kind` 的**音轨延时**形态名（写 [`Op::SetTrackDelay`]）。
///
/// 手动相位对齐第一层。载荷是 `delaySamples`（整数采样）与 `delayMs`（毫秒数）
/// 二选一（见 [`SET_TRACK_DELAY_FIELDS`]）：毫秒在 [`compile`] 里用工程采样率
/// （`audio_config.sample_rate`）换算、四舍五入；采样是唯一精确单位。
pub const SET_TRACK_DELAY_KIND: &str = "setTrackDelay";

/// `setTrackDelay` 的**采样数**字段名（`ops[].delaySamples`，可选，整数采样）。
///
/// ⚠ 与 `delayMs` **二选一**：两个都给 ⇒ `delayUnitAmbiguous`，两个都不给 ⇒
/// `delayUnitRequired`（⛔ 不猜调用方想要哪个单位）。
pub const SET_TRACK_DELAY_SAMPLES_FIELD: &str = "delaySamples";

/// `setTrackDelay` 的**毫秒数**字段名（`ops[].delayMs`，可选，有限毫秒数）。
///
/// ⚠ 换算口径：采样 = 四舍五入（毫秒 × 工程采样率 ÷ 1000），工程采样率是
/// `audio_config.sample_rate`（唯一来源）；非有限 ⇒ `valueMustBeNumber`。
pub const SET_TRACK_DELAY_MS_FIELD: &str = "delayMs";

/// `setTrackDelay` 允许出现的**全部**键（判别键 + 可选的目标音轨 + 两个单位字段）。
///
/// `trackId` 是**可选**的：省略时目标音轨就是工具顶层的 `trackId`（与开关形态同口径）。
pub const SET_TRACK_DELAY_FIELDS: [&str; 4] = [
    "kind",
    TRACK_FLAG_TRACK_FIELD,
    SET_TRACK_DELAY_SAMPLES_FIELD,
    SET_TRACK_DELAY_MS_FIELD,
];

/// `ops[].kind` 的**轨调律偏移**形态名（写 [`Op::SetTrackTune`]）。
///
/// B8（第四份报告，本轮最想要）。载荷是 `tuneCents`（音分，`f64`，必填）：
/// 恒定偏移，全轨音符共用；值域 ±100（与 SFZ `tune` opcode 域对齐；
/// 覆盖 −100 与约 −31.8 两个实测锚点）。
pub const SET_TRACK_TUNE_KIND: &str = "setTrackTune";

/// `setTrackTune` 的**音分**字段名（`ops[].tuneCents`，必填，有限音分）。
pub const SET_TRACK_TUNE_CENTS_FIELD: &str = "tuneCents";

/// `setTrackTune` 允许出现的**全部**键（判别键 + 可选的目标音轨 + 音分字段）。
///
/// `trackId` 是**可选**的：省略时目标音轨就是工具顶层的 `trackId`（与开关形态同口径）。
pub const SET_TRACK_TUNE_FIELDS: [&str; 3] =
    ["kind", TRACK_FLAG_TRACK_FIELD, SET_TRACK_TUNE_CENTS_FIELD];

/// `ops[].kind` 的**走带配置**形态名（写 [`Op::SetTransportConfig`]）。
///
/// 与模型 `Op` 变体名同词（`SetTransportConfig` 的小驼峰），与 [`SET_TRACK_MUTE_KIND`]
/// 同一条规则。
pub const SET_TRANSPORT_CONFIG_KIND: &str = "setTransportConfig";

/// `setTransportConfig` 的**节拍器开关**字段名（`ops[].metronomeEnabled`，必填，布尔）。
pub const TRANSPORT_METRONOME_FIELD: &str = "metronomeEnabled";

/// `setTransportConfig` 的**预备小节数**字段名（`ops[].countInBars`，必填，整数 `0..=255`）。
pub const TRANSPORT_COUNT_IN_FIELD: &str = "countInBars";

/// `setTransportConfig` 的**启动量化**字段名（`ops[].launchQuantization`，必填，枚举串）。
///
/// ⚠ 取值与线协议**逐字相同**（`Off` / `Bar` / `TwoBars` / `FourBars` / `EightBars` / `HalfBeat` / `QuarterBeat` / `EighthBeat` / `SixteenthBeat`）
/// —— 那是 `schemas/project.schema.json` 的 `transport.launch_quantization.enum`
/// 与模型 `LaunchQuantization` 的 `serde` 名，因此本层**不另发明**一套拼写。
pub const TRANSPORT_LAUNCH_FIELD: &str = "launchQuantization";

/// 走带配置形态允许出现的**全部**键（判别键 `kind` ＋ 三个字段，字段全部必填）。
///
/// ⚠ 与音轨开关形态同一条口径（`ADR-0001 D43` 的"必须被显式陈述"）：三个字段
/// **一个都不能省**，多写一个键是**响亮失败**（⛔ 不静默丢弃、⛔ 不用 `Default` 补）。
pub const TRANSPORT_CONFIG_FIELDS: [&str; 4] = [
    "kind",
    TRANSPORT_METRONOME_FIELD,
    TRANSPORT_COUNT_IN_FIELD,
    TRANSPORT_LAUNCH_FIELD,
];

/// 音轨开关形态的**规范新值**字段名（`ops[].value`，与读回键二选一，布尔）。
///
/// 与 [`SET_PARAM_VALUE_FIELD`] 逐字同词（`ADR-0001` D48：同一个词必须同一个意思 ——
/// "这次要写进去的值"），但**类型不同**：开关只收 JSON 布尔，不做真假值强转。
///
/// `yeban_query_project` 回读的轨对象用 `mute` / `solo` / `invert_polarity`，与写侧的
/// `value` 不同名。为让"照回读抄"直接可用，三个开关各自接受对应的读回键作**别名**
/// （见 [`TRACK_FLAG_MUTE_ALIAS_FIELD`] / [`TRACK_FLAG_SOLO_ALIAS_FIELD`] /
/// [`TRACK_FLAG_POLARITY_ALIAS_FIELD`]）；`value` 仍是规范名。两种写法等价，同一对象
/// 里只能给一个。
pub const TRACK_FLAG_VALUE_FIELD: &str = "value";

/// `setTrackMute` 的读回键别名（`ops[].mute`）：与 `yeban_query_project` 回读的
/// 轨对象 `mute` 逐字同词，照回读抄即可写。
pub const TRACK_FLAG_MUTE_ALIAS_FIELD: &str = "mute";

/// `setTrackSolo` 的读回键别名（`ops[].solo`）。
pub const TRACK_FLAG_SOLO_ALIAS_FIELD: &str = "solo";

/// `setTrackPolarity` 的读回键别名（`ops[].invert_polarity`，模型字段同词）。
pub const TRACK_FLAG_POLARITY_ALIAS_FIELD: &str = "invert_polarity";

/// 音轨开关形态的**可选逐条目标音轨**字段名（`ops[].trackId`，缺省 = 顶层 `trackId`）。
///
/// 与 [`SET_PARAM_TRACK_FIELD`] 逐字同词（同一个"这条操作作用于哪条音轨"的实参）；
/// 批内每条**自备** `trackId` 时，一次调用即可对多条音轨写开关（顶层 `trackId`
/// 对本批不被读取，可为占位身份）。
pub const TRACK_FLAG_TRACK_FIELD: &str = "trackId";

/// 音轨开关形态允许出现的**基础**键（判别键 + 规范新值键 + 可选的目标音轨键）。
///
/// `trackId` 是**可选**的：省略时目标音轨就是工具顶层的 `trackId`（旧调用逐字节
/// 不变）。每个 `kind` 还额外允许各自的一个**读回键别名**（`mute` / `solo` /
/// `invert_polarity`，见 [`TRACK_FLAG_MUTE_ALIAS_FIELD`]）；多写这些之外的键
/// 仍是**响亮失败**，不静默丢弃。
pub const TRACK_FLAG_FIELDS: [&str; 3] = ["kind", TRACK_FLAG_VALUE_FIELD, TRACK_FLAG_TRACK_FIELD];

/// `ops[].kind` 的**全集**（规范顺序：四个音符 / 池级 / 音轨级 / 设备级 / 摆放形态在前，
/// 音轨属性级、路由级、段落级与场景级形态在后）。
///
/// 错误信息（[`parse_one`] 的未知 `kind`）与判据共用这一份真相。
/// ⚠ 两个"音轨"词面的键分属两个不同的桶：`REMOVE_TRACK_KIND`（`removeTrack`）
/// 取走**整条音轨**，`SET_PARAM_KIND` / `SET_TRACK_MUTE_KIND` / `SET_TRACK_SOLO_KIND`
/// 写一条音轨的**属性** —— 它们不是一个层级（见 [`NoteOp::is_track_entity_level`]）。
/// ⚠ 两个设备键同理自成一层（见 [`NoteOp::is_device_level`]）。
/// ⚠ ⭐ **类型是切片、⛔ 不是定长数组** —— 原因**实测**：本常量会被 `json!` 序列化
/// （`supportedKinds`），⭐ 而 `serde` 对 `[T; N]` 的 impl **只到 N ≤ 32** ⇒
/// ⭐ **加到第 33 个 kind 时会以 `E0277: [&str; 33]: Serialize` 报错**。
/// ⭐ 故这里用 `&[&str]`（`&[T]` 的 impl 没有长度上限）⇒ 加 kind 时⛔ 不会撞墙。
pub const OP_KINDS: &[&str] = &[
    "add",
    ADD_CHORD_KIND,
    ADD_NOTES_KIND,
    "delete",
    "move",
    "velocity",
    SET_NOTE_TIMING_KIND,
    SET_NOTE_EXPRESSION_KIND,
    SET_NOTE_PITCH_SHAPE_KIND,
    SET_PITCH_BEND_POINT_KIND,
    TRANSPOSE_CLIP_KIND,
    QUANTIZE_CLIP_KIND,
    INVERT_CLIP_KIND,
    RETROGRADE_CLIP_KIND,
    HUMANIZE_CLIP_KIND,
    VELOCITY_SHAPE_CLIP_KIND,
    CHORD_STAGGER_CLIP_KIND,
    DUPLICATE_CLIP_KIND,
    REMOVE_CLIP_KIND,
    REMOVE_ASSET_KIND,
    SET_ASSET_KIND,
    REMOVE_TRACK_KIND,
    INSERT_DEVICE_KIND,
    REMOVE_DEVICE_KIND,
    MOVE_DEVICE_KIND,
    SET_PARAM_KIND,
    SET_TRACK_MUTE_KIND,
    SET_TRACK_SOLO_KIND,
    SET_TRACK_POLARITY_KIND,
    SET_TRACK_DELAY_KIND,
    SET_TRACK_TUNE_KIND,
    SET_TRANSPORT_CONFIG_KIND,
    SET_TEMPO_KIND,
    SET_AUTHOR_KIND,
    SET_TITLE_KIND,
    SET_LYRICS_KIND,
    SET_TIME_SIGNATURE_KIND,
    SET_KEY_SIGNATURE_KIND,
    SET_TEMPO_POINT_KIND,
    SET_TIME_SIGNATURE_POINT_KIND,
    SET_TRACK_NAME_KIND,
    SET_CLIP_NAME_KIND,
    SET_CLIP_GAIN_KIND,
    SET_DEVICE_NAME_KIND,
    SET_DEVICE_BYPASSED_KIND,
    SET_CLIP_PLACEMENT_MUTED_KIND,
    SET_CLIP_PLACEMENT_LOOP_KIND,
    SET_TRACK_COLOR_KIND,
    SET_TRACK_SAMPLER_KIND,
    SET_CLIP_PLACEMENT_DURATION_KIND,
    SET_CLIP_PLACEMENT_OFFSET_KIND,
    SET_CLIP_PLACEMENT_FADE_KIND,
    SET_AUTOMATION_LANE_KIND,
    REMOVE_AUTOMATION_POINT_KIND,
    SET_ROUTING_GAIN_KIND,
    DISCONNECT_ROUTING_KIND,
    CONNECT_ROUTING_KIND,
    REMOVE_ROUTING_NODE_KIND,
    ADD_ROUTING_NODE_KIND,
    ADD_TRACK_KIND,
    REMOVE_SECTION_KIND,
    SET_SECTION_KIND,
    REMOVE_SCENE_KIND,
    SET_SCENE_KIND,
];

/// **读**工具顶层 `clipId` 的 kind 清单（`#177` 坑④：`clipId` 从无条件必填改成条件必需）。
///
/// 这就是 [`NoteOp::reads_envelope_clip`] 的**发布面**：`crate::op_schema::ops_items`
/// 用它给每个 `oneOf` 分支打 `x-envelope.clipId`（并写进分支描述），
/// `domain::plan_edit_notes` 用它决定"缺参时要不要响亮拒绝"。
///
/// ⚠ 两份真相（本清单 vs 谓词的 `match`）由判据
/// `every_catalog_kind_parses_and_round_trips` 在 `OP_KINDS` 的**每一个 kind** 上对账
/// （`OP_KINDS` 里每个 kind 的最小合法形状 → 解析 → 与本清单比对），
/// 因此"加了一个 kind 却忘了决定它读不读 `clipId`"会立刻变红。
pub const ENVELOPE_CLIP_KINDS: &[&str] = &[
    "add",
    ADD_CHORD_KIND,
    ADD_NOTES_KIND,
    "delete",
    "move",
    "velocity",
    SET_NOTE_TIMING_KIND,
    SET_NOTE_EXPRESSION_KIND,
    SET_NOTE_PITCH_SHAPE_KIND,
    SET_PITCH_BEND_POINT_KIND,
    TRANSPOSE_CLIP_KIND,
    QUANTIZE_CLIP_KIND,
    INVERT_CLIP_KIND,
    RETROGRADE_CLIP_KIND,
    HUMANIZE_CLIP_KIND,
    VELOCITY_SHAPE_CLIP_KIND,
    CHORD_STAGGER_CLIP_KIND,
    DUPLICATE_CLIP_KIND,
    REMOVE_CLIP_KIND,
];

/// **读/写音符**的 kind 清单 —— [`NoteOp::is_note_level`] 的**唯一发布面**。
///
/// ⭐ `#179`：本集合收窄到音符号形态之后，曾是**八个**（`add` / `delete` /
/// `move` / `velocity` / `setNoteTiming` / `setNoteExpression` /
/// `setNotePitchShape` / `setPitchBendPoint`）；`ADR-0034` 加上 `transposeClip`
/// （整片段移调**逐条读音符**，只是把点名换成枚举）⇒ 九个；整片段编辑形态
/// （`quantizeClip` / `invertClip` / `retrogradeClip` / `humanizeClip`）⇒
/// 十三个；人性化 ROI 线加上 `velocityShapeClip` / `chordStaggerClip`
/// （整片段力度塑形与和弦错开，同样逐条读音符）⇒ 十五个；批量加音线加上
/// `addChord` / `addNotes`（一次写多音，同样逐条写音符）⇒ 现在是**十七个**，也就是
/// [`ENVELOPE_CLIP_KINDS`] 里除池级 `removeClip` 之外的十七个。其余形态
/// （音轨属性级 / 设备级 / 摆放属性级 / 路由级 / 段落级 / 场景级 / 资产级 /
/// 文档级 / 音轨实体级 / 池级）**一个音符都不读**，因此不要求片段是 MIDI。
/// ⚠ 这里⛔ 不写"其余 N 个"：那个数在本票之前就已经与 `47 − 8` 不符（写的是 33），
/// 而⛔ 有判据钉它 —— 换成不带计数的说法，⛔ 留一个假数字在线上传。
///
/// ⚠ 与 [`ENVELOPE_CLIP_KINDS`] **不是**同一个清单：`removeClip` 读顶层 `clipId`
/// 却**不**读音符（它取走整条池条目，音频条目同样取得走）；反过来，本清单里的
/// 十七个形态必然是顶层 `clipId` 的消费者 —— 因此本清单是
/// [`ENVELOPE_CLIP_KINDS`] 去掉 `removeClip` 之后的子集，且这条包含关系由判据钉住。
///
/// 两份真相（本清单 vs 谓词的 `match`）由判据
/// `every_catalog_kind_compiles_to_exactly_one_op_variant` 在 `OP_KINDS` 的**每一个 kind** 上
/// 对账（`OP_KINDS` 里每个 kind 的规范形状 → 解析 → 与本清单比对），因此"加了一个
/// kind 却忘了决定它读不读音符"会立刻变红。
pub const NOTE_LEVEL_KINDS: &[&str] = &[
    "add",
    ADD_CHORD_KIND,
    ADD_NOTES_KIND,
    "delete",
    "move",
    "velocity",
    SET_NOTE_TIMING_KIND,
    SET_NOTE_EXPRESSION_KIND,
    SET_NOTE_PITCH_SHAPE_KIND,
    SET_PITCH_BEND_POINT_KIND,
    TRANSPOSE_CLIP_KIND,
    QUANTIZE_CLIP_KIND,
    INVERT_CLIP_KIND,
    RETROGRADE_CLIP_KIND,
    HUMANIZE_CLIP_KIND,
    VELOCITY_SHAPE_CLIP_KIND,
    CHORD_STAGGER_CLIP_KIND,
];

/// `setParam` 能写的**静态目标**（[`Op::SetParam`] 里"有静态值可写"的那三个）。
///
/// 为什么单列一个枚举而不是直接收 [`LaneKind`]：`SendGain` 的模型语义是
/// `Option<f32>`（`None` = 单位增益），`SetParam` **明文拒绝**它（必须走
/// `Op::SetRoutingGain`）；`Macro` 的静态写入在本工具面**没有**通路。用类型把
/// "哪两个不可写"变成**不可表达**，比在 `compile` 里补一条不可达分支更诚实。
///
/// `DeviceParam` 是**设备级**目标：寻址是槽位下标（`slotIndex`）＋参数下标
/// （`paramIndex`），或以参数名（`paramName`）替代/复核参数下标；参数名是否
/// 被离线渲染器消费由 `yeban_render::inserts::resolve_device_param` 回答
/// （⛔ 本层不复制白名单）。
///
/// `SendGain` 的静态增益由 [`SET_ROUTING_GAIN_KIND`] 承载（那是**另一个**模型变体，
/// 因此仍然**不**属于本枚举 —— 把它并进来就是让本枚举的名字说谎）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaticLane {
    /// 音轨静态音量（`TrackV3::volume_db`，单位 dB，有限值）。
    TrackVolume,
    /// 音轨静态声相（`TrackV3::pan`，-1.0..=1.0）。
    TrackPan,
    /// 设备静态参数（`track.devices[slotIndex].params[paramIndex].value`）。
    DeviceParam {
        /// `track.devices` 里的槽位下标。
        slot_index: usize,
        /// 该设备 `params` 里的参数下标；`None` = 调用方只给了 `paramName`，
        /// 下标要由 [`resolve_set_param_device`] 在编译期解析出来。
        param_index: Option<usize>,
        /// 调用方给的参数名（`paramName`）；编译期被消费（解析/一致性核对）
        /// 后即清空 —— 落盘的模型目标只有下标，工程文件形状不变。
        param_name: Option<String>,
    },
}

impl StaticLane {
    /// 允许的目标名，**规范顺序**（错误信息的 `allowed` 与判据共用）。
    ///
    /// 从 [`LaneKind`] 自己的 `as_str` 派生 ⇒ 词汇表**只有一份**（不是第二张手写表）。
    pub const NAMES: [&'static str; 3] = [
        LaneKind::TrackVolume.as_str(),
        LaneKind::TrackPan.as_str(),
        LaneKind::DeviceParam.as_str(),
    ];

    /// 把目标落到具体音轨上（[`Op::SetParam`] 的载荷）。
    ///
    /// ⚠ 调用前提：`DeviceParam` 的 `param_name` 必须已经由
    /// [`resolve_set_param_device`] 消费、`param_index` 必然是 `Some` ——
    /// 本函数在全仓只有一个调用点（`compile` 的解析之后），未解析的名字
    /// 走到这里是编程错误而不是用户错误，因此用 `expect` 把不变量钉死，
    /// ⛔ 不静默退回下标 0。
    #[must_use]
    pub fn target(self, track_id: EntityId) -> AutomationTarget {
        match self {
            Self::TrackVolume => AutomationTarget::TrackVolume { track_id },
            Self::TrackPan => AutomationTarget::TrackPan { track_id },
            Self::DeviceParam {
                slot_index,
                param_index,
                ..
            } => AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index: param_index
                    .expect("DeviceParam 的 paramName 必须先经 compile 解析成下标"),
            },
        }
    }
}

/// 通道条上的一个**布尔开关**（[`Op::SetTrackMute`] / [`Op::SetTrackSolo`] /
/// [`Op::SetTrackPolarity`]）。
///
/// 为什么单列一个三值枚举：三个 `kind` 的**载荷完全相同**（一个 `bool`），
/// 差异只在目标字段与模型变体上。用类型把这条差异收成一处，
/// [`parse_one`] 与 [`compile`] 各自只有**一个**开关分支（不是三份会漂移的复制）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackFlag {
    /// 音轨静音（`TrackV3::mute`，[`Op::SetTrackMute`]）。
    Mute,
    /// 音轨独奏（`TrackV3::solo`，[`Op::SetTrackSolo`]）。
    Solo,
    /// 音轨极性反转（`TrackV3::invert_polarity`，[`Op::SetTrackPolarity`]）。
    Polarity,
}

impl TrackFlag {
    /// 三个形态名，**规范顺序**（错误信息的 `allowed` 与判据共用）。
    pub const NAMES: [&'static str; 3] = [
        SET_TRACK_MUTE_KIND,
        SET_TRACK_SOLO_KIND,
        SET_TRACK_POLARITY_KIND,
    ];

    /// 该开关在 `arguments.ops[].kind` 里的字面名字（错误信息与判据共用同一份真相）。
    #[must_use]
    pub const fn kind_name(self) -> &'static str {
        match self {
            Self::Mute => SET_TRACK_MUTE_KIND,
            Self::Solo => SET_TRACK_SOLO_KIND,
            Self::Polarity => SET_TRACK_POLARITY_KIND,
        }
    }

    /// 撤销载荷要读的**当前**开关态（`TrackV3::mute` / `TrackV3::solo` /
    /// `TrackV3::invert_polarity` 的解出值）。
    ///
    /// 与模型 `apply` 的前置条件读的是**同一个字段**：本层不复制那份判定，
    /// 只是把文档现值搬进 `Op` 的 `old_*`。
    ///
    /// ⚠ 本函数**不是** `const`：`Option::unwrap_or` 尚未稳定为 const fn
    ///（`Option<bool>` 在常量上下文里不能 `unwrap_or(false)`），而 `mute` /
    /// `solo` 是裸 `bool` 字段、本来也不需要常量求值。
    #[must_use]
    pub fn read(self, track: &TrackV3) -> bool {
        match self {
            Self::Mute => track.mute,
            Self::Solo => track.solo,
            Self::Polarity => track.invert_polarity.unwrap_or(false),
        }
    }

    /// 编译成模型变体（`old_*` 由调用方从文档读入）。
    #[must_use]
    pub const fn compile(self, track_id: EntityId, old: bool, new: bool) -> Op {
        match self {
            Self::Mute => Op::SetTrackMute {
                track_id,
                old_mute: old,
                new_mute: new,
            },
            Self::Solo => Op::SetTrackSolo {
                track_id,
                old_solo: old,
                new_solo: new,
            },
            Self::Polarity => Op::SetTrackPolarity {
                track_id,
                old_invert: old,
                new_invert: new,
            },
        }
    }
}

/// 一次 `placement` 实参要做的**摆放编辑**（三种形态的编译结果）。
///
/// 三个变体逐一对应模型层的三个 `Op`：`Add` → [`Op::AddClipPlacement`]、
/// `Move` → [`Op::MoveClipPlacement`]、`Remove` → [`Op::RemoveClipPlacement`]。
/// 撤销仍然只有**一份**事实源：本层只把字面值搬进 `Op`，逆操作一律由
/// `Op::invert` 提供（与 [`super::compile`] 同一纪律）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementEdit {
    /// 把池子里的材料摆到 `trackId` 上。
    Add(ClipPlacement),
    /// 把 `placement_id` 这条已有摆放的起点从 `previous_start_tick` 挪到
    /// `new_start_tick`（两者都取自 / 写回**文档**，不是调用方的声明）。
    Move {
        /// 被平移的摆放身份。
        placement_id: EntityId,
        /// 文档里的现值（模型层据此判 `OpStateMismatch`）。
        previous_start_tick: u64,
        /// 目标起点。
        new_start_tick: u64,
    },
    /// 把 `placement_id` 这条已有摆放从时间轴上取走。
    Remove {
        /// 被取走的摆放身份。
        placement_id: EntityId,
        /// 文档里的现值（模型层的撤销载荷，必须逐字段等于文档现值）。
        previous_placement: ClipPlacement,
    },
    /// 改一条已有**音频**摆放的素材内起点（帧）。摆放身份不变：
    /// 编译成「取走旧摆放 + 以同一 `placementId` 放回新摆放」。
    SourceStart {
        /// 被改的摆放身份（保持不变）。
        placement_id: EntityId,
        /// 文档里的现值（撤销载荷）。
        previous_placement: ClipPlacement,
        /// 新的素材内起点（帧）。
        source_start_samples: u64,
    },
    /// 改一条已有摆放的**时长**（T-FIX-1424）：`placementId` / `startTick` 不变，
    /// 编译成 `Op::SetClipPlacementDuration`（`old_*` / `new_*` 撤销载荷）。
    Resize {
        /// 被改的摆放身份（保持不变）。
        placement_id: EntityId,
        /// 文档里现有时长（tick，撤销载荷）。
        old_duration_ticks: u64,
        /// 新时长（tick，必须 ≥ 1）。
        new_duration_ticks: u64,
    },
}

impl PlacementEdit {
    /// 该形态在 `placement.kind` 里的字面名字（错误信息与判据共用同一份真相）。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Add(_) => PLACEMENT_KIND_ADD,
            Self::Move { .. } => PLACEMENT_KIND_MOVE,
            Self::Remove { .. } => PLACEMENT_KIND_REMOVE,
            Self::SourceStart { .. } => PLACEMENT_KIND_SOURCE_START,
            Self::Resize { .. } => PLACEMENT_KIND_RESIZE,
        }
    }
}

/// 单个片段的**发声数**上限（同时发声的音符数）。
///
/// §7.2 要求 `yeban_edit_notes` "自动进行音域与发声数合法性校验"；
/// 音域（`0..=127`）由模型层把关，发声数这一半由本常量把关。
/// 32 是"一个片段内同时 32 个音符"的保守上限（超过它多半是批量生成的产物，
/// 而不是编曲意图）；超过即 `OUT_OF_RANGE` 并回报**峰值重叠**与位置。
pub const MAX_POLYPHONY: usize = 32;

/// `ops[].kind` 的**自动化泳道属性**形态名（写 [`Op::SetAutomationLane`] /
/// [`Op::RemoveAutomationLane`]）。
///
/// 与模型 `Op` 变体名同词（`SetAutomationLane` 的小驼峰），与 [`SET_PARAM_KIND`] /
/// [`SET_TRACK_MUTE_KIND`] 同一条命名规则。
pub const SET_AUTOMATION_LANE_KIND: &str = "setAutomationLane";

/// 泳道形态的**载荷对象**字段名（`ops[].lane`，必填）。
///
/// 目标与属性都在这个对象里（自包含）：`lane` 的寻址字段
/// （`lane` / `edgeId` / `slotIndex` / `paramIndex` / `macroIndex`）与
/// `yeban_edit_automation` 的**同名实参**逐字同词、共用 [`LaneKind`] 那一份词表
/// （`ADR-0001` D48）——寻址词表本身来自 [`LaneKind::parse`]，
/// 额外的分量名逐字照 `yeban_edit_automation` 的实参名。
///
/// 为什么不是把寻址放到顶层实参：本工具的顶层 `trackId` 是**音轨**身份，
/// 而泳道目标的额外分量（边 / 槽 / 参数 / 宏下标）**只有本形态**需要；
/// 塞进顶层就会让别的 `kind` 也凭空多出四个无关实参。
///
/// 为什么**不**直接复用 `super::automation::parse_target`：那个函数在**解析期**
/// 就构造 [`AutomationTarget`]，而音轨身份在解析期**还不知道** —— 它由
/// `arguments.trackId` 在 [`compile`] 里给出。把占位身份塞进去再事后修补，
/// 会造出一个"看起来是身份、其实不是"的中间值。本类型因此只在解析期保留
/// **分量**，目标在 [`LaneTargetSpec::target`] 里、拿到真实音轨身份之后才构造。
pub const SET_AUTOMATION_LANE_FIELD: &str = "lane";

/// 泳道属性的**读开关**字段名（`ops[].lane.readEnabled`，可选布尔）。
///
/// 与 `yeban_edit_automation` 响应里的 `lane.readEnabled` 逐字同词（D48）。
pub const LANE_READ_ENABLED_FIELD: &str = "readEnabled";

/// 泳道属性的**写模式**字段名（`ops[].lane.writeMode`，可选字符串）。
///
/// 取值 = `AutomationWriteMode` 的规范变体名（`Off` / `Write` / `Touch` / `Latch`），
/// 由该枚举自己的 serde 名字派生 ⇒ 词表**只有一份**。
pub const LANE_WRITE_MODE_FIELD: &str = "writeMode";

/// 泳道属性的**取值域覆盖**字段名（`ops[].lane.domain`，可选）。
///
/// `{"min":…,"max":…}` = 设显式覆盖（两端点由 [`AutomationValueDomain::new`] 排序，
/// 与模型同一份构造）；明写 `null` = 清掉覆盖（回到 `None` = 派生自目标）；
/// **缺省** = 保留现值。三者是三件不同的事，因此不做"null 与缺省同义"的折叠。
pub const LANE_DOMAIN_FIELD: &str = "domain";

/// 泳道属性的**取走**字段名（`ops[].lane.remove`，可选布尔，缺省 `false`）。
///
/// `true` = 用 [`Op::RemoveAutomationLane`] 把这条泳道从文档里取走；
/// 与任何属性键同给是**响亮失败**（见模块头的三条口径）。为什么必须有这条路：
/// 一条被关掉读开关（或带写模式）的空泳道**不会被**模型自动回收
/// （`AutomationLane::is_implicit` 为 `false`），没有它就会被永久卡住。
pub const LANE_REMOVE_FIELD: &str = "remove";

/// `ops[].lane` 对象**允许**出现的全部键。
///
/// 与 [`parse_lane_edit`] 真正读取的键**同源**（判据 `lane_field_names_are_pinned`
/// 钉住"不多报"）：集合之外的键一律**响亮拒绝**（`unknownLaneField`），
/// 绝不静默丢弃 —— 与 [`NOTE_FIELDS`] / [`TRACK_FLAG_FIELDS`] 同一口径。
pub const SET_AUTOMATION_LANE_FIELDS: [&str; 10] = [
    SET_AUTOMATION_LANE_FIELD,
    "edgeId",
    "slotIndex",
    "paramIndex",
    "macroIndex",
    "controller",
    LANE_READ_ENABLED_FIELD,
    LANE_WRITE_MODE_FIELD,
    LANE_DOMAIN_FIELD,
    LANE_REMOVE_FIELD,
];

/// `AutomationWriteMode` 的规范变体名（错误信息的 `allowed` 与判据共用）。
///
/// 顺序 = 该枚举的声明顺序；名字与序列化名同源（[`write_mode_name`]）。
pub const LANE_WRITE_MODES: [&str; 4] = ["Off", "Write", "Touch", "Latch"];

/// `ops[].kind` 的**自动化点取走**形态名（写 [`Op::RemoveAutomationPoint`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveAutomationPoint` 的小驼峰），与 [`SET_PARAM_KIND`] /
/// [`SET_TRACK_MUTE_KIND`] / [`SET_AUTOMATION_LANE_KIND`] 同一条命名规则。
pub const REMOVE_AUTOMATION_POINT_KIND: &str = "removeAutomationPoint";

/// 点形态的**载荷对象**字段名（`ops[].point`，必填）。
///
/// 对象**自包含**：泳道寻址（`lane` / `edgeId` / `slotIndex` / `paramIndex` /
/// `macroIndex`，与 [`SET_AUTOMATION_LANE_FIELD`] 那一个对象同词同源）+ 点寻址
/// （`tick` 或 `pointId`）。为什么不是两个平铺的键：工具顶层只有 `trackId`（音轨），
/// 泳道的其余分量（边 / 槽 / 参数 / 宏下标）无处可放。
pub const REMOVE_POINT_FIELD: &str = "point";

/// 点寻址的 **tick** 字段名（`ops[].point.tick`，与 [`REMOVE_POINT_ID_FIELD`] 恰好给一个）。
///
/// 语义 = "文档里**恰好一个**落在该 tick 上的点"（0 个 / ≥2 个都是响亮失败，
/// 见 [`unique_point_at`]）。与 `yeban_edit_automation` 的 `point.tick` 同义：
/// 都是"这个自动化点的时间位置"。
pub const REMOVE_POINT_TICK_FIELD: &str = "tick";

/// 点寻址的**显式身份**字段名（`ops[].point.pointId`，与 [`REMOVE_POINT_TICK_FIELD`] 恰好给一个）。
///
/// 名字与 `yeban_edit_automation` 的同名实参逐字同词（`ADR-0001` D48）——
/// `yeban_edit_automation` 的读侧 `lane.points[].id` 报的就是这个身份。
pub const REMOVE_POINT_ID_FIELD: &str = "pointId";

/// `ops[].point` 对象**允许**出现的全部键。
///
/// 前六个是**泳道寻址**（与 [`LANE_TARGET_FIELDS`] 同源，由判据钉住），后两个是
/// **点寻址**。集合之外的键一律**响亮拒绝**，绝不静默丢弃 ——
/// 与 [`NOTE_FIELDS`] / [`TRACK_FLAG_FIELDS`] / [`SET_AUTOMATION_LANE_FIELDS`] 同一口径。
pub const REMOVE_POINT_FIELDS: [&str; 8] = [
    SET_AUTOMATION_LANE_FIELD,
    "edgeId",
    "slotIndex",
    "paramIndex",
    "macroIndex",
    "controller",
    REMOVE_POINT_TICK_FIELD,
    REMOVE_POINT_ID_FIELD,
];

/// 泳道**寻址**字段（[`SET_AUTOMATION_LANE_FIELDS`] 的前六个）。
///
/// 单列一个常量是为了让"`point` 对象允许的泳道键"与"`lane` 对象允许的泳道键"
/// **只有一份**真相：[`REMOVE_POINT_FIELDS`] 的前六项**就是**本表，判据
/// `point_removal_field_names_are_pinned` 机械钉住这条关系（不靠人去比对）。
pub const LANE_TARGET_FIELDS: [&str; 6] = [
    SET_AUTOMATION_LANE_FIELD,
    "edgeId",
    "slotIndex",
    "paramIndex",
    "macroIndex",
    "controller",
];

/// `removeAutomationPoint` 的**操作对象**允许出现的全部键（判别键 + 载荷对象）。
///
/// 点寻址**不在**这里：它在 `point` 对象里（顶层写 `tick` 是"看起来对"的错法，
/// 因此被 [`reject_point_removal_op_fields`] 点名拒绝，而不是静默忽略）。
pub const REMOVE_POINT_OP_FIELDS: [&str; 2] = ["kind", REMOVE_POINT_FIELD];

/// `ops[].kind` 的**片段池取走**形态名（写 [`Op::RemoveClip`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveClip` 的小驼峰），与 [`SET_PARAM_KIND`] /
/// [`REMOVE_AUTOMATION_POINT_KIND`] 同一条命名规则。
/// `ops[].kind` 的**取走资产索引项**形态名（写 [`Op::RemoveAsset`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveAsset` 的小驼峰），与 [`REMOVE_CLIP_KIND`] 同一条
/// 命名规则。
///
/// ⚠⭐ **它是资产唯一的删除通路**：在它之前 `Op::RemoveAsset` 在 `yeban-mcp` 里
/// **零构造点**（只由模型的 `structural_inverse` 产出 ⇒ 用户只能靠**撤销那次导入**
/// 取走它）。本仓同族实体（音轨/场景/段落/片段/设备/路由节点/自动化点）**都有**
/// 显式 `remove*` 形态 ⇒ 本形态补齐资产那一格。
pub const REMOVE_ASSET_KIND: &str = "removeAsset";

/// 取走资产索引项形态的**寻址**字段名（`ops[].assetHash`）。
///
/// ⚠ 与 `yeban_import_audio` 的实参同名，但**不是**同一条通路：本形态在
/// `yeban_edit_notes` 上，该工具**没有**顶层 `assetHash` 实参 ⇒ ⛔ 必须**自带寻址**
/// （与 [`REMOVE_SCENE_KIND`] / [`REMOVE_SECTION_KIND`] 的 `sceneId` / `sectionId` 同型）。
pub const REMOVE_ASSET_HASH_FIELD: &str = "assetHash";

/// 取走资产索引项形态允许出现的**全部**键（判别键 + 一个寻址）。
pub const REMOVE_ASSET_FIELDS: [&str; 2] = ["kind", REMOVE_ASSET_HASH_FIELD];

/// `ops[].kind` 的**改资产索引项**形态名（写 [`Op::SetAsset`]，**更新**语义）。
///
/// ⚠ 与 [`REMOVE_ASSET_KIND`] 成对：那个删、这个改。⭐ 它补的是"**建得出、改不了**"
/// —— 在它之前 `Op::SetAsset` 的唯一构造点写死 `old_asset: None`（创建），
/// 而"同哈希换个 `license` 重导"被 `yeban_import_audio` 当**冲突**拒
/// （`assetDeclaredDifferent`，那是**有意**的：⛔ 不许静默改写许可留痕）。
/// 本形态给出一条**正门**：用户**明说**要改。
pub const SET_ASSET_KIND: &str = "setAsset";

/// 改资产形态的**可改字段**：许可标识（`ops[].license`）。
///
/// ⚠ 与 [`SET_ASSET_ORIGINAL_PATH_FIELD`] 同属**可改**；其余三字段**不可改**，
/// 且有明文依据（模型 `Op::SetAsset` 的文档逐字："之后同哈希再声明就是**更新
/// （改许可/原路径）**"）：
/// - `hash` **是键**（内容身份）⇒ 改它等于换一个资产；
/// - `byte_len` 是**内容事实**（容器字节数）⇒ 改它会与 CAS 池里的字节不符；
/// - `media_kind` 由 `yeban-decode` 的 `asset_index` 按**内容**判定。
pub const SET_ASSET_LICENSE_FIELD: &str = "license";

/// 改资产形态的**可改字段**：原路径留痕（`ops[].originalPath`）。
///
/// ⚠ 它是**留痕**（只有归档用，不参与寻址）⇒ 可改；改它不会让寻址失效。
/// 名字用线上的 camelCase（与 `project.schema.json` 的 `original_path` 同一字段）。
pub const SET_ASSET_ORIGINAL_PATH_FIELD: &str = "originalPath";

/// 改资产形态允许出现的**全部**键（判别键 + 寻址 + 两个可改字段）。
pub const SET_ASSET_FIELDS: [&str; 4] = [
    "kind",
    REMOVE_ASSET_HASH_FIELD,
    SET_ASSET_LICENSE_FIELD,
    SET_ASSET_ORIGINAL_PATH_FIELD,
];

/// 一个资产索引项的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
///
/// ⚠ 只覆盖**可改**的两个字段（见 [`SET_ASSET_LICENSE_FIELD`]）：
/// `hash` / `byte_len` / `media_kind` **不在**覆盖范围内，因此本形态不可能
/// 把一条索引项改成"另一个资产"。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AssetPatch {
    /// 许可标识（`None` = 保留现值）。
    pub license: Option<String>,
    /// 原路径留痕（`None` = 保留现值）。
    pub original_path: Option<String>,
}

impl AssetPatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 结果必然等于基础，是一次无操作）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.license.is_none() && self.original_path.is_none()
    }

    /// 把覆盖施加到一条**基础**索引项上。
    ///
    /// `hash` / `byte_len` / `media_kind` **原样保留**（⛔ 不可改）。
    #[must_use]
    pub fn apply_to(&self, base: &yeban_model::AssetMetadata) -> yeban_model::AssetMetadata {
        let mut asset = base.clone();
        if let Some(license) = &self.license {
            asset.license.clone_from(license);
        }
        if let Some(path) = &self.original_path {
            asset.original_path.clone_from(path);
        }
        asset
    }
}

/// `ops[].kind` 的**取走片段池条目**形态名（写 [`Op::RemoveClip`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveClip` 的小驼峰）⇒ 三个名字（工具 `kind`、
/// 模型变体、契约分支）逐字一致。
pub const REMOVE_CLIP_KIND: &str = "removeClip";

/// 池级形态的**操作对象**允许出现的全部键（只有判别键 —— 载荷是**空**的）。
///
/// 目标片段**不在**这里：它是工具顶层的 `clipId`（与 `create: true` 的目标同一条口径）。
/// 多写一个键（尤其是嵌套的 `clipId`）是**响亮失败**，不静默丢弃 ——
/// 与 [`TRACK_FLAG_FIELDS`] / [`REMOVE_POINT_OP_FIELDS`] 同一纪律。
pub const REMOVE_CLIP_FIELDS: [&str; 1] = ["kind"];

/// `ops[].kind` 的**路由边增益**形态名（写 [`Op::SetRoutingGain`]）。
///
/// 与模型 `Op` 变体名同词（`SetRoutingGain` 的小驼峰），与 [`SET_PARAM_KIND`] /
/// [`REMOVE_CLIP_KIND`] 同一条命名规则。
pub const SET_ROUTING_GAIN_KIND: &str = "setRoutingGain";

/// **路由边**的寻址字段名（`ops[].edgeId`，必填）。
///
/// 两条路由级形态（[`SET_ROUTING_GAIN_KIND`] 与 [`DISCONNECT_ROUTING_KIND`]）寻址的是
/// **同一种实体**，因此共用这一个字面量 —— 词汇表只有一份（不是两张会各自漂移的表）。
///
/// 与 `yeban_edit_automation` 的同名实参逐字同词（`ADR-0001` D48：同一个词必须
/// 同一个意思 —— "那条路由边"），而 `SendGain` 泳道的寻址在 `setAutomationLane` 里
/// 住在嵌套的 `lane.edgeId`（那边还带着泳道属性，两条路由级形态都只有这一个字段）。
pub const ROUTING_EDGE_FIELD: &str = "edgeId";

/// **路由节点**的寻址字段名（`ops[].nodeId`，必填）。
///
/// 与 [`ROUTING_EDGE_FIELD`] **不同一个实体**（节点是 `routing_graph.nodes` 里的身份，
/// 边是 `routing_graph.edges` 里的身份），因此刻意**不共用**那个字面量 ——
/// 共用一个词会让"边"与"节点"在工具面上无法区分。
///
/// 与 `yeban_query_project` 的 `routing_graph.nodes` 数组里的身份同一个东西
/// （`ADR-0001` D48：同一个词必须同一个意思），命名与 `edgeId` / `trackId` / `noteId`
/// 同一规则（"被寻址的实体" + `Id`）。
pub const ROUTING_NODE_FIELD: &str = "nodeId";

/// 路由边增益形态的**寻址**字段名（= [`ROUTING_EDGE_FIELD`]，同一个字面量）。
pub const SET_ROUTING_GAIN_EDGE_FIELD: &str = ROUTING_EDGE_FIELD;

/// 路由边增益形态的**新值**字段名（`ops[].value`，必填，数字**或** `null`）。
///
/// 与 [`SET_PARAM_VALUE_FIELD`] / [`TRACK_FLAG_VALUE_FIELD`] 同词（"这次要写进去的
/// 值"），但**类型不同**：本字段是 `Option<f32>` 的字面形态 —— `null` = 模型的
/// `None` = **单位增益**，数字 = `Some(f32)`。两者**必须可区分**（见模块头）。
pub const SET_ROUTING_GAIN_VALUE_FIELD: &str = "value";

/// 路由边增益形态允许出现的**全部**键（判别键 + 寻址键 + 新值键）。
///
/// 目标音轨与目标片段**都不在**这里：本形态自带寻址（`edgeId`），
/// 与 [`REMOVE_CLIP_FIELDS`] 同一纪律（多写一个键是**响亮失败**，不静默丢弃）。
pub const SET_ROUTING_GAIN_FIELDS: [&str; 3] = [
    "kind",
    SET_ROUTING_GAIN_EDGE_FIELD,
    SET_ROUTING_GAIN_VALUE_FIELD,
];

/// `ops[].kind` 的**断开路由边**形态名（写 [`Op::DisconnectRouting`]）。
///
/// 与模型 `Op` 变体名同词（`DisconnectRouting` 的小驼峰），与 [`SET_ROUTING_GAIN_KIND`] /
/// [`REMOVE_CLIP_KIND`] 同一条命名规则。
pub const DISCONNECT_ROUTING_KIND: &str = "disconnectRouting";

/// 断开路由边形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 目标音轨、目标片段与边的旧增益**都不在**这里：本形态自带寻址
/// （[`ROUTING_EDGE_FIELD`]），撤销载荷 `previous_edge` 由 [`compile`] 从**当前文档**
/// 读（与 [`SET_ROUTING_GAIN_KIND`] 的 `old_gain_db` 同一条纪律）。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const DISCONNECT_ROUTING_FIELDS: [&str; 2] = ["kind", ROUTING_EDGE_FIELD];

/// `ops[].kind` 的**设置速度**形态名（写 [`Op::SetTempo`]）。
///
/// 与模型 `Op` 变体名同词（`SetTempo` 的小驼峰）。
///
/// ⚠ 它是**顶层文档字段**形态（与 [`SET_TRANSPORT_CONFIG_KIND`] / [`SET_AUTHOR_KIND`]
/// 同族）：不读不写音符，也不寻址音轨。
pub const SET_TEMPO_KIND: &str = "setTempo";

/// 设置速度形态的**新速度**字段名（`ops[].bpm`，必填，数字）。
///
/// ⚠ 区间与有限性由 `Op::SetTempo` 的前置条件拒（`MIN_BPM..=MAX_BPM` =
/// `20.0..=999.0`）—— 本层**提前**报同一个区间（`bpmOutOfRange`），⛔ 不靠 apply 后的
/// `YebanProjectV1::validate` 兜底。
pub const SET_TEMPO_BPM_FIELD: &str = "bpm";

/// 设置速度形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TEMPO_FIELDS: [&str; 2] = ["kind", SET_TEMPO_BPM_FIELD];

/// `ops[].kind` 的**设置署名**形态名（写 [`Op::SetAuthor`]）。
pub const SET_AUTHOR_KIND: &str = "setAuthor";

/// 设置署名形态的**新署名**字段名（`ops[].author`，必填，字符串）。
///
/// ⚠ **⛔ 本层不发明**"非空"或"长度上限"：模型 `Op::SetAuthor` 的校验**只有**
/// "文档现值必须逐字等于 `old_author`"（陈旧载荷 ⇒ `OpStateMismatch`），而
/// `schemas/project.schema.json` 的 `author` 是**裸 `{"type":"string"}`**（非必需、
/// 无 `minLength`、无 `pattern`）⇒ 空串是一个**合法的明示值**（"显式清空署名"）。
/// 故本形态**照抄模型口径**：收任意字符串。
pub const SET_AUTHOR_AUTHOR_FIELD: &str = "author";

/// 设置署名形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_AUTHOR_FIELDS: [&str; 2] = ["kind", SET_AUTHOR_AUTHOR_FIELD];

/// `ops[].kind` 的**设置标题**形态名（写 [`Op::SetTitle`]）。
///
/// 与模型 `Op` 变体名同词（`SetTitle` 的小驼峰），与 [`SET_AUTHOR_KIND`] 同一条规则。
///
/// ⚠ 它是**顶层文档字段**形态（与 [`SET_TRANSPORT_CONFIG_KIND`] / [`SET_TEMPO_KIND`] /
/// [`SET_AUTHOR_KIND`] 同族）：不读不写音符，也不寻址音轨。
pub const SET_TITLE_KIND: &str = "setTitle";

/// 设置标题形态的**新标题**字段名（`ops[].title`，必填，字符串）。
///
/// ⚠ **⛔ 本层不发明**"非空"或"长度上限"：模型 `Op::SetTitle` 的校验**只有**
/// "文档现值必须逐字节等于 `old_title`"（陈旧载荷 ⇒ `OpStateMismatch`），而
/// `schemas/project.schema.json` 的 `title` 是**裸 `{"type":"string"}`**（必需，
/// 但无 `minLength`、无 `maxLength`、无 `pattern`）⇒ 空串是一个**合法的明示值**
/// （"显式清空标题"）。故本形态**照抄模型口径**：收任意字符串。
pub const SET_TITLE_TITLE_FIELD: &str = "title";

/// 设置标题形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TITLE_FIELDS: [&str; 2] = ["kind", SET_TITLE_TITLE_FIELD];

/// `ops[].kind` 的**整体替换歌词时间轴**形态名（写 [`Op::SetLyrics`]）。
///
/// 与模型 `Op` 变体名同词（`SetLyrics` 的小驼峰），与 [`SET_TITLE_KIND`] 同一条规则。
///
/// ⚠ 它是**顶层文档字段**形态（与 [`SET_TITLE_KIND`] 同族）：不读不写音符，
/// 也不寻址音轨。载荷是**整体替换**（⛔ 不是逐行 patch）。
pub const SET_LYRICS_KIND: &str = "setLyrics";

/// 歌词形态的**行数组**字段名（`ops[].lines`，形态一必填，`[{startTick, text}]`）。
pub const SET_LYRICS_LINES_FIELD: &str = "lines";

/// 歌词形态的 **LRC 文本**字段名（`ops[].lrcText`，形态二必填，字符串）。
///
/// 与形态一**恰好二选一**：同给 ⇒ 响亮拒绝（`lyricsFormAmbiguous`），
/// 都不给 ⇒ 响亮拒绝（`lyricsFormRequired`）。解析走模型既有
/// [`yeban_model::lyrics::parse_lrc`]（⛔ 本层不写第二个 LRC 解析器）。
pub const SET_LYRICS_LRC_FIELD: &str = "lrcText";

/// 歌词形态允许出现的**全部**键（判别键 + 两个互斥载荷键）。
pub const SET_LYRICS_FIELDS: [&str; 3] = ["kind", SET_LYRICS_LINES_FIELD, SET_LYRICS_LRC_FIELD];

/// 歌词行对象的**起始 tick**字段名（`ops[].lines[].startTick`，必填，非负整数）。
pub const LYRIC_LINE_START_TICK_FIELD: &str = "startTick";

/// 歌词行对象的**整行文本**字段名（`ops[].lines[].text`，必填，字符串）。
pub const LYRIC_LINE_TEXT_FIELD: &str = "text";

/// 歌词行对象允许出现的**全部**键。
pub const LYRIC_LINE_FIELDS: [&str; 2] = [LYRIC_LINE_START_TICK_FIELD, LYRIC_LINE_TEXT_FIELD];

/// `ops[].kind` 的**设置工程拍号**形态名（写 [`Op::SetTimeSignature`]）。
///
/// 与模型 `Op` 变体名同词（`SetTimeSignature` 的小驼峰），与 [`SET_TITLE_KIND`]
/// 同一条规则。
///
/// ⚠ 它是**顶层文档字段**形态（与 [`SET_TRANSPORT_CONFIG_KIND`] / [`SET_TEMPO_KIND`] /
/// [`SET_AUTHOR_KIND`] / [`SET_TITLE_KIND`] 同族）：不读不写音符，也不寻址音轨。
pub const SET_TIME_SIGNATURE_KIND: &str = "setTimeSignature";

/// 设置拍号形态的**新拍号**字段名（`ops[].timeSignature`，必填，`"N/D"` 文本或
/// `{numerator, denominator}` 对象）。
///
/// ⚠ **与 `yeban_open_project` 的 `create:true` 实参逐字同词** —— 直接引用
/// [`TIME_SIGNATURE_PARAM`]（`"timeSignature"`），⛔ 本层不另起拼写
/// （`ADR-0001` D48：同一个词必须同一个意思）。形状/取值也**复用**那一个解析器
/// [`parse_time_signature`]（T-FIX-1732 起同时接受 `"N/D"` 文本与 query 回读对象）
/// ⇒ 接受集合与 `create:true` **逐点相同**：形状错误 ⇒ `INVALID_PARAMETER_RANGE`，
/// 取值越界 ⇒ `OUT_OF_RANGE`（判定取值的唯一入口是模型
/// [`TimeSignature::validate`]）。
pub const SET_TIME_SIGNATURE_FIELD: &str = TIME_SIGNATURE_PARAM;

/// 设置拍号形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TIME_SIGNATURE_FIELDS: [&str; 2] = ["kind", SET_TIME_SIGNATURE_FIELD];

/// `ops[].kind` 的**设置工程调号**形态名（写 [`Op::SetKeySignature`]）。
///
/// 与模型 `Op` 变体名同词（`SetKeySignature` 的小驼峰），与 [`SET_TIME_SIGNATURE_KIND`] 同一条规则。
///
/// ⚠ 它是**顶层文档字段**形态（与 [`SET_TRANSPORT_CONFIG_KIND`] / [`SET_TEMPO_KIND`] /
/// [`SET_AUTHOR_KIND`] / [`SET_TITLE_KIND`] / [`SET_TIME_SIGNATURE_KIND`] 同族）：不读不写音符，也不寻址音轨。
pub const SET_KEY_SIGNATURE_KIND: &str = "setKeySignature";

/// 设置调号形态的**新调号**字段名（`ops[].keySignature`，必填，对象或 `null`）。
pub const SET_KEY_SIGNATURE_FIELD: &str = "keySignature";

/// 设置调号形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_KEY_SIGNATURE_FIELDS: [&str; 2] = ["kind", SET_KEY_SIGNATURE_FIELD];

/// 调号对象里的**升降号数量**字段名（`ops[].keySignature.sharpsFlats`，必填，整数 `-7..=7`）。
pub const KEY_SIGNATURE_SHARPS_FLATS_FIELD: &str = "sharpsFlats";

/// 调号对象里的**调式**字段名（`ops[].keySignature.isMinor`，必填，布尔值）。
pub const KEY_SIGNATURE_IS_MINOR_FIELD: &str = "isMinor";

/// 调号对象允许出现的**全部**键。
pub const KEY_SIGNATURE_FIELDS: [&str; 2] = [
    KEY_SIGNATURE_SHARPS_FLATS_FIELD,
    KEY_SIGNATURE_IS_MINOR_FIELD,
];

/// `ops[].kind` 的**速度映射点**形态名（写 [`Op::SetTempoPoint`]）。
///
/// 与模型 `Op` 变体名同词（`SetTempoPoint` 的小驼峰），与 [`SET_TEMPO_KIND`] 同一条规则。
///
/// ⚠ 它是**顶层文档字段的映射点**形态（与 [`SET_TEMPO_KIND`] / [`SET_TIME_SIGNATURE_KIND`]
/// 同族）：不读不写音符，也不寻址音轨。`tick == 0` 不在本形态的范围内 —— tick 0 的
/// 时间点是**工程速度**本身，由 [`SET_TEMPO_KIND`] 写（模型 `YebanProjectV1::validate`
/// 对 `tempo_map[0]` 报 `TempoMapZeroTick`）。
pub const SET_TEMPO_POINT_KIND: &str = "setTempoPoint";

/// 速度映射点形态的**映射点位置**字段名（`ops[].tick`，必填，整数 ≥ 1）。
///
/// 与 [`REMOVE_POINT_TICK_FIELD`] 逐字同词（`ADR-0001` D48："同一个词必须同一个意思"
/// —— 都是时间轴上的 tick 坐标）。
pub const SET_TEMPO_POINT_TICK_FIELD: &str = "tick";

/// 速度映射点形态的**新速度**字段名（`ops[].bpm`，必填，数字或 `null`）。
///
/// 与 [`SET_TEMPO_BPM_FIELD`] **同一个字面量**：`null` = **删除**该映射点，
/// 数字 = 新增 / 修改（值域与 [`SET_TEMPO_KIND`] 同一条 `MIN_BPM..=MAX_BPM`）。
pub const SET_TEMPO_POINT_BPM_FIELD: &str = SET_TEMPO_BPM_FIELD;

/// 速度映射点形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_TEMPO_POINT_FIELDS: [&str; 3] = [
    "kind",
    SET_TEMPO_POINT_TICK_FIELD,
    SET_TEMPO_POINT_BPM_FIELD,
];

/// `ops[].kind` 的**拍号映射点**形态名（写 [`Op::SetTimeSignaturePoint`]）。
///
/// 与模型 `Op` 变体名同词（`SetTimeSignaturePoint` 的小驼峰），与
/// [`SET_TIME_SIGNATURE_KIND`] 同一条规则。
///
/// ⚠ 它是**顶层文档字段的映射点**形态：tick 0 的拍号是**工程拍号**本身，
/// 由 [`SET_TIME_SIGNATURE_KIND`] 写；本形态只覆盖 `tick >= 1` 的映射点。
pub const SET_TIME_SIGNATURE_POINT_KIND: &str = "setTimeSignaturePoint";

/// 拍号映射点形态的**映射点位置**字段名（`ops[].tick`，必填，整数 ≥ 1）。
pub const SET_TIME_SIGNATURE_POINT_TICK_FIELD: &str = "tick";

/// 拍号映射点形态的**新拍号**字段名（`ops[].timeSignature`，必填，`"N/D"` 文本、
/// `{numerator, denominator}` 对象或 `null`）。
///
/// 与 [`SET_TIME_SIGNATURE_FIELD`] **同一个字面量**：`null` = **删除**该映射点，
/// 文本/对象 = 新增 / 修改；形状与取值**复用同一个解析器** [`parse_time_signature`]
/// （⛔ 本层不抄值域表）。
pub const SET_TIME_SIGNATURE_POINT_TS_FIELD: &str = SET_TIME_SIGNATURE_FIELD;

/// 拍号映射点形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_TIME_SIGNATURE_POINT_FIELDS: [&str; 3] = [
    "kind",
    SET_TIME_SIGNATURE_POINT_TICK_FIELD,
    SET_TIME_SIGNATURE_POINT_TS_FIELD,
];

/// `ops[].kind` 的**设置音轨名**形态名（写 [`Op::SetTrackName`]）。
pub const SET_TRACK_NAME_KIND: &str = "setTrackName";

/// 设置音轨名形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_TRACK_NAME_TRACK_FIELD: &str = "trackId";

/// 设置音轨名形态的**新名字**字段名（`ops[].name`，必填，字符串）。
///
/// ⚠ **⛔ 本层不发明**"非空"或长度上限：模型 [`Op::SetTrackName`] 的校验**只有**
/// "文档现值必须逐字等于 `old_name`"（陈旧载荷 ⇒ `OpStateMismatch`），而
/// `TrackV3::validate` **不查**空名（同 [`Op::AddTrack`] 那处的口径）⇒ 空串合法
/// （"显式清空名字"）。⛔ 而 [`Op::AddTrack`] 的 `name` 走 `read_required_non_empty_string`
/// 是因为**建轨**需要一个可寻址的展示名 —— 改名与建名不是同一条口径。
pub const SET_TRACK_NAME_NAME_FIELD: &str = "name";

/// 设置音轨名形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TRACK_NAME_FIELDS: [&str; 3] = [
    "kind",
    SET_TRACK_NAME_TRACK_FIELD,
    SET_TRACK_NAME_NAME_FIELD,
];

/// `ops[].kind` 的**设置片段名**形态名（写 [`Op::SetClipName`]）。
pub const SET_CLIP_NAME_KIND: &str = "setClipName";

/// 设置片段名形态的**目标片段**字段名（`ops[].clipId`，必填，ULID）。
pub const SET_CLIP_NAME_CLIP_FIELD: &str = "clipId";

/// 设置片段名形态的**新名字**字段名（`ops[].name`，必填，字符串）。
///
/// ⚠ **⛔ 本层不发明**"非空"或长度上限：模型 [`Op::SetClipName`] 的校验**只有**
/// "文档现值必须逐字等于 `old_name`"（陈旧载荷 ⇒ `OpStateMismatch`），而
/// `ClipPoolEntry` 的校验**不查**空名 ⇒ 空串合法（"显式清空名字"）。
/// ⚠ 与 [`SET_TRACK_NAME_NAME_FIELD`] 同一口径，⛔ 与 `addClip` 的"必需标签"不是同一条。
pub const SET_CLIP_NAME_NAME_FIELD: &str = "name";

/// 设置片段名形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_CLIP_NAME_FIELDS: [&str; 3] =
    ["kind", SET_CLIP_NAME_CLIP_FIELD, SET_CLIP_NAME_NAME_FIELD];

/// `ops[].kind` 的**设置音频片段增益**形态名（写 [`Op::SetClipGain`]）。
///
/// 与模型 `Op` 变体名同词（`SetClipGain` 的小驼峰），与 [`SET_CLIP_NAME_KIND`]
/// 同一条规则。⭐ 本形态补的是「音频片段建得出、增益改不了」—— `gain_db` 此前只在
/// `yeban_import_audio` 创建时由 `gainDb` 写一次。
///
/// ⚠ 它是**池级、自带片段寻址**的形态：`clipId` 在操作对象里（同
/// [`SET_CLIP_NAME_KIND`]），⛔ 不是工具顶层的 `clipId`（那个由 `#177` 的
/// `x-envelope.clipId` 管）。
pub const SET_CLIP_GAIN_KIND: &str = "setClipGain";

/// 设置片段增益形态的**目标片段**字段名（`ops[].clipId`，必填，ULID）。
///
/// 与 [`SET_CLIP_NAME_CLIP_FIELD`] **同一个字面量**（同一个词 = 同一个意思）——
/// 目标都是 `clip_pool` 的键。
pub const SET_CLIP_GAIN_CLIP_FIELD: &str = SET_CLIP_NAME_CLIP_FIELD;

/// 设置片段增益形态的**新增益**字段名（`ops[].gainDb`，必填，数字，单位 dB）。
///
/// ⚠ **⛔ 本层不发明** dB 范围：模型的 `ClipContent::validate` 对 `gain_db`
/// **只**查有限性（字段名 `clip.audio.gain_db`，`crates/yeban-model/src/project.rs:1040-1047`），
/// **没有** min/max；契约里 `gain_db` 也是裸 `{"type":"number"}`
/// （`schemas/project.schema.json`）⇒ 本形态收**任意有限 `f32`**，非有限由
/// `read_number` 在**收窄之后**拒（`data.reason = "nonFiniteValue"`），
/// 与 `setParam` / `setRoutingGain` 同一条口径。
pub const SET_CLIP_GAIN_GAIN_FIELD: &str = "gainDb";

/// 设置片段增益形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_CLIP_GAIN_FIELDS: [&str; 3] =
    ["kind", SET_CLIP_GAIN_CLIP_FIELD, SET_CLIP_GAIN_GAIN_FIELD];

/// `ops[].kind` 的**设置设备名**形态名（写 [`Op::SetDeviceName`]）。
pub const SET_DEVICE_NAME_KIND: &str = "setDeviceName";

/// 设置设备名形态的**新名字**字段名（`ops[].name`，必填，字符串）。
///
/// ⚠ **⛔ 本层不发明**"非空"或长度上限：模型 [`Op::SetDeviceName`] 的校验**只有**
/// "文档现值必须逐字等于 `old_name`"（陈旧载荷 ⇒ `OpStateMismatch`）⇒ 空串合法
/// （"显式清空名字"），与 [`SET_CLIP_NAME_NAME_FIELD`] / [`SET_TRACK_NAME_NAME_FIELD`]
/// 同一口径。⚠ 目标音轨与设备复用既有的 [`DEVICE_TRACK_FIELD`] / [`DEVICE_ID_FIELD`]，
/// ⛔ 不另立一套拼写。
pub const SET_DEVICE_NAME_NAME_FIELD: &str = "name";

/// 设置设备名形态允许出现的**全部**键（判别键 + 目标音轨 + 目标设备 + 新名字）。
pub const SET_DEVICE_NAME_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_ID_FIELD,
    SET_DEVICE_NAME_NAME_FIELD,
];

/// `ops[].kind` 的**切换设备旁通**形态名（写 [`Op::SetDeviceBypassed`]）。
pub const SET_DEVICE_BYPASSED_KIND: &str = "setDeviceBypassed";

/// 切换设备旁通形态的**目标旁通态**字段名（`ops[].bypassed`，必填，布尔）。
///
/// ⚠ **只收 JSON 布尔**（照 `setTrackMute`／`setTrackSolo` 的 `value` 口径：
/// 不做真假值强转）⇒ 非布尔一律 `INVALID_PARAMETER_RANGE`。
/// ⚠ 目标音轨与设备复用既有的 [`DEVICE_TRACK_FIELD`] / [`DEVICE_ID_FIELD`]。
pub const SET_DEVICE_BYPASSED_BYPASSED_FIELD: &str = "bypassed";

/// 切换设备旁通形态允许出现的**全部**键（判别键 + 目标音轨 + 目标设备 + 旁通态）。
pub const SET_DEVICE_BYPASSED_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_ID_FIELD,
    SET_DEVICE_BYPASSED_BYPASSED_FIELD,
];

/// `ops[].kind` 的**切换摆放静音**形态名（写 [`Op::SetClipPlacementMuted`]）。
pub const SET_CLIP_PLACEMENT_MUTED_KIND: &str = "setClipPlacementMuted";

/// 切换摆放静音形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_MUTED_TRACK_FIELD: &str = "trackId";

/// 切换摆放静音形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
///
/// ⚠ **平铺**（⛔ 不嵌套 `placement` 对象）—— 与 `setDeviceBypassed` 的 `deviceId` 同形，
/// 因为 `set*` 家族一律是**平铺**的（嵌套 `placement` 对象属于 `add`/`move`/`remove`
/// 那三个走顶层实参的形态）。
pub const SET_CLIP_PLACEMENT_MUTED_PLACEMENT_FIELD: &str = "placementId";

/// 切换摆放静音形态的**目标静音态**字段名（`ops[].muted`，必填，布尔）。
///
/// ⚠ **只收 JSON 布尔**（照 `setTrackMute`／`setDeviceBypassed` 口径：⛔ 不做真假值强转）。
pub const SET_CLIP_PLACEMENT_MUTED_MUTED_FIELD: &str = "muted";

/// 切换摆放静音形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 静音态）。
pub const SET_CLIP_PLACEMENT_MUTED_FIELDS: [&str; 4] = [
    "kind",
    SET_CLIP_PLACEMENT_MUTED_TRACK_FIELD,
    SET_CLIP_PLACEMENT_MUTED_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_MUTED_MUTED_FIELD,
];

/// `ops[].kind` 的**设置摆放循环**形态名（写 [`Op::SetClipPlacementLoop`]，`#336`）。
///
/// ⭐ **本形态补上了什么**：⭐ 在它之前 [`ClipPlacement::loop_config`] **只在创建时**
/// 能给（`placement` 的 `add` 形态带 `loopEnabled` / `loopStartTick` / `loopEndTick`）
/// ⇒ ⭐ **创建之后改不了循环**；⭐ 而 `setClipPlacementDuration` 只改长度、重建摆放会
/// **换掉摆放身份**。这是 [`SET_CLIP_PLACEMENT_MUTED_KIND`] 文档里"`loopConfig` 是
/// 结构体要另议"那句的另议结果。
pub const SET_CLIP_PLACEMENT_LOOP_KIND: &str = "setClipPlacementLoop";

/// 设置摆放循环形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_LOOP_TRACK_FIELD: &str = "trackId";

/// 设置摆放循环形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_LOOP_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放循环形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 三项循环配置）。
///
/// ⚠ **三项循环配置的字面名复用 `add` 形态的 `placement.*` 常量**
/// （[`LOOP_ENABLED_FIELD`] / [`LOOP_START_TICK_FIELD`] / [`LOOP_END_TICK_FIELD`]）：
/// "同一个词必须同一个意思"（`ADR-0001` D48）—— 本形态只是把**同一组字段**从
/// **创建**挪到**整体替换**，⛔ 不另造三个同义拼写。三个都**必填**：
/// ⭐ 本形态是**整体替换**（与 `setNoteExpression` / `setNotePitchShape` 同形），
/// ⛔ 不是"合并式 patch"（后者是 `setScene` / `setSection` 的形状）⇒ 缺一个就是
/// 伪造作者的选择（`ADR-0001` D43：`enabled` 缺省会把打开的循环静默关掉、
/// 区间缺省会把循环静默搬回 tick 0）。
///
/// ⚠ **⛔ 没有 `oldLoopConfig` / `oldEnabled` / `oldStartTick` / `oldEndTick`，
/// 也没有任何别的旧值键**：载荷**只带新值**，旧值由 [`compile`] 从**当前文档**读
/// （与 `setNoteExpression` / `setNotePitchShape` 同一条纪律，见 `#334`）。
/// 写旧值键 ⇒ 未知键，[`reject_set_clip_placement_loop_fields`] **响亮拒绝**并列出
/// 本支持集合（⛔ 绝不静默忽略）。
pub const SET_CLIP_PLACEMENT_LOOP_FIELDS: [&str; 6] = [
    "kind",
    SET_CLIP_PLACEMENT_LOOP_TRACK_FIELD,
    SET_CLIP_PLACEMENT_LOOP_PLACEMENT_FIELD,
    LOOP_ENABLED_FIELD,
    LOOP_START_TICK_FIELD,
    LOOP_END_TICK_FIELD,
];

/// `ops[].kind` 的**设置音轨色标**形态名（写 [`Op::SetTrackColor`]）。
pub const SET_TRACK_COLOR_KIND: &str = "setTrackColor";

/// 设置音轨色标形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_TRACK_COLOR_TRACK_FIELD: &str = "trackId";

/// 设置音轨色标形态的**色标**字段名（`ops[].color`，**必填**，非空字符串或 `null`）。
///
/// ⚠ **`null` = 清除**（⭐ 回退品牌分支 `#2C3A63` —— ⭐ 模型的 `None` 是**一等状态**，⭐ 见
/// `TrackV3::color` 的文档）。⭐ **缺键 ⛔ 不等于清除**：⭐ 本形态是**单字段设值**、
/// ⛔ 不是"合并式 patch"（⭐ 后者是 `setScene`／`setSection` 的形状）⇒ ⭐ 缺键**响亮拒绝**。
/// ⚠ **非空**：⭐ 照 [`SCENE_COLOR_FIELD`] 的既有口径（`read_non_empty_string`，
/// reason `sceneColorMustBeNonEmptyString`）⇒ 本源用 `trackColorMustBeNonEmptyString`。
/// ⚠ 模型层**没有**校验色值格式（`parse_hex_color` 在 `yeban-app`、非法即回退品牌分支 `#2C3A63`）⇒
/// 本层也⛔ **不自造格式判断**。
pub const SET_TRACK_COLOR_COLOR_FIELD: &str = "color";

/// 设置音轨色标形态允许出现的**全部**键（判别键 + 目标音轨 + 色标）。
pub const SET_TRACK_COLOR_FIELDS: [&str; 3] = [
    "kind",
    SET_TRACK_COLOR_TRACK_FIELD,
    SET_TRACK_COLOR_COLOR_FIELD,
];

/// `ops[].kind` 的**绑定采样器**形态名（写 [`Op::SetTrackSampler`]，⭐ 任务单 `#221`）。
///
/// ⚠ ⭐ **它补上的缺口是 `#220` 的缺陷 ①**：在它之前 `TrackV3::sampler` 在**工具面**
/// 完全不可达 —— `tools/list` 的 22 个工具与 `yeban_edit_notes` 当时的 **35** 个
/// kind 里一个 `sampler` 字段都没有，于是 `setTrackSampler` 只能报
/// `INVALID_PARAMETER_RANGE` / `未知 kind: setTrackSampler`，而**模型里
/// `Op::SetTrackSampler` 早就存在**（`crates/yeban-model/src/ops.rs`）。
pub const SET_TRACK_SAMPLER_KIND: &str = "setTrackSampler";

/// 绑定采样器形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_TRACK_SAMPLER_TRACK_FIELD: &str = "trackId";

/// 绑定采样器形态的**采样器**字段名（`ops[].sampler`，**必填**）。
///
/// 三种形状：
/// * 非空字符串 = 只给路径（八度覆盖恒 `None`，与对象形缺
///   [`SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD`] 同义）；
/// * 对象 `{path, noteOctaveOverride?}` = 路径 + 工程手动八度覆盖 (c)
///   （台账 §14.4 阶段 2；对象内未知键响亮拒绝）；
/// * `null` = **解绑**（回到"这条轨不用采样器"）—— 模型的 `None` 是**一等状态**。
///
/// ⚠ **缺键 ⛔ 不等于解绑**（本形态是单字段设值、⛔ 不是合并式 patch）。
///
/// ⚠ ⭐ **本层不发明路径语义**：不查存在性、不查扩展名、不规范化 —— 与
/// [`SamplerBinding`] 的字段文档逐字同口径（模型把路径当留痕字符串）。
/// "这个路径读不到"由**渲染**那一侧响亮拒绝（`RENDER_FAILED` / `samplerUnreadable`），
/// ⛔ 不在解析期猜。
pub const SET_TRACK_SAMPLER_SAMPLER_FIELD: &str = "sampler";

/// 对象形 `sampler` 的**路径**键（`ops[].sampler.path`，对象形必填，非空字符串）。
pub const SET_TRACK_SAMPLER_PATH_FIELD: &str = "path";

/// 对象形 `sampler` 的**八度覆盖**键（`ops[].sampler.noteOctaveOverride`，
/// 可缺省；整数八度步 `−24/−12/0/+12/+24`，或 `null` = 不设覆盖）。
///
/// ⭐ 这是工程手动八度覆盖 (c) 的 CLI／MCP 入口（台账 §14.4 阶段 2）：
/// 采样库用 Yamaha 记法（C3=60）写音名键位、夜半按 IPN（C4=60）解析时
/// 整库错一个八度；采样没有 WAV 嵌入根音证据时自动检测 (b) 按设计
/// 不移位，用户靠本键把整轨键位移回来（SSO 鼓组即此情形）。覆盖优先于
/// (b)、与文件自带 (a) 相加（合成顺序见台账 §14.4）。非八度步的值
/// （如 `13`）与非整数一律响亮拒绝，⛔ 不许静默取整或钳位。
pub const SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD: &str = "noteOctaveOverride";

/// 对象形 `sampler` 允许出现的**全部**键（路径 + 八度覆盖）。
pub const SET_TRACK_SAMPLER_OBJECT_FIELDS: [&str; 2] = [
    SET_TRACK_SAMPLER_PATH_FIELD,
    SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD,
];

/// 绑定采样器形态允许出现的**全部**键（判别键 + 目标音轨 + 采样器路径）。
pub const SET_TRACK_SAMPLER_FIELDS: [&str; 3] = [
    "kind",
    SET_TRACK_SAMPLER_TRACK_FIELD,
    SET_TRACK_SAMPLER_SAMPLER_FIELD,
];

/// `ops[].kind` 的**设置摆放长度**形态名（写 [`Op::SetClipPlacementDuration`]）。
pub const SET_CLIP_PLACEMENT_DURATION_KIND: &str = "setClipPlacementDuration";

/// 设置摆放长度形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_DURATION_TRACK_FIELD: &str = "trackId";

/// 设置摆放长度形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_DURATION_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放长度形态的**长度**字段名（`ops[].durationTicks`，**必填**，非零整数）。
///
/// ⚠ 按第 200 条：⭐ 本形态是**单字段设值**、⛔ 不是合并式 patch ⇒ ⭐ **必填**，
/// 且 **`null` ⛔ 不适用**（`u64` 不可空）⇒ ⭐ **缺键／非数／非整数一律响亮拒绝**、
/// ⛔ **不做真假值强转**（⭐ 与 `setTrackMute`／`setDeviceBypassed` 同一纪律）。
/// ⚠ **必须 ≥ 1**：⭐ 模型 `ClipPlacement::validate` 对 `0` 报 `ZeroDuration`
/// ⇒ ⭐ 本层⛔ 不自造第二条口径，⭐ 但会在**取值时**要求正整数（⭐ `0` 由模型层响亮拒绝）。
pub const SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD: &str = "durationTicks";

/// 设置摆放长度形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 长度）。
pub const SET_CLIP_PLACEMENT_DURATION_FIELDS: [&str; 4] = [
    "kind",
    SET_CLIP_PLACEMENT_DURATION_TRACK_FIELD,
    SET_CLIP_PLACEMENT_DURATION_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD,
];

/// `ops[].kind` 的**设置摆放淡入淡出**形态名（写 [`Op::SetClipPlacementFade`]）。
///
/// 补上的是“摆放建好之后改不了 fade”：`add` 形态能在创建时给
/// `fadeInTicks` / `fadeOutTicks`，`move` 只写起点，`setClipPlacementDuration` 只写长度
/// ⇒ 想微调 comp 接缝只能 `remove` + `add`，而那会换掉摆放身份。
pub const SET_CLIP_PLACEMENT_FADE_KIND: &str = "setClipPlacementFade";

/// 设置摆放淡入淡出形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_FADE_TRACK_FIELD: &str = "trackId";

/// 设置摆放淡入淡出形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_FADE_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放淡入淡出形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 一对淡值）。
///
/// `fadeInTicks` / `fadeOutTicks` **两个都必须给**（`null` = 该端不淡）：
/// 本形态是**整体替换**、⛔ 不是逐字段合并 ⇒ 缺一个就等于替作者擅自清掉另一端。
pub const SET_CLIP_PLACEMENT_FADE_FIELDS: [&str; 5] = [
    "kind",
    SET_CLIP_PLACEMENT_FADE_TRACK_FIELD,
    SET_CLIP_PLACEMENT_FADE_PLACEMENT_FIELD,
    FADE_IN_TICKS_FIELD,
    FADE_OUT_TICKS_FIELD,
];

/// `ops[].kind` 的**设置摆放偏移**形态名（写 [`Op::SetClipPlacementOffset`]）。
///
/// 手动相位对齐第一层。与 [`SET_CLIP_PLACEMENT_DURATION_KIND`] 同族：寻址一条摆放
/// （`trackId` + `placementId` 双定位），只写一个采样字段。
pub const SET_CLIP_PLACEMENT_OFFSET_KIND: &str = "setClipPlacementOffset";

/// 设置摆放偏移形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_OFFSET_TRACK_FIELD: &str = "trackId";

/// 设置摆放偏移形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_OFFSET_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放偏移形态的**偏移**字段名（`ops[].offsetSamples`，**必填**，整数采样）。
///
/// ⚠ 值域就是模型窗口：±[`yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES`]
/// （48 kHz 下 ±100 ms）；越界由模型 `ClipOffsetOutOfRange` 拒绝（本层不自造第二条口径）。
/// `null` ⛔ 不适用（`i32` 不可空）⇒ 缺键／非数／非整数一律响亮拒绝。
pub const SET_CLIP_PLACEMENT_OFFSET_OFFSET_FIELD: &str = "offsetSamples";

/// 设置摆放偏移形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 偏移）。
pub const SET_CLIP_PLACEMENT_OFFSET_FIELDS: [&str; 4] = [
    "kind",
    SET_CLIP_PLACEMENT_OFFSET_TRACK_FIELD,
    SET_CLIP_PLACEMENT_OFFSET_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_OFFSET_OFFSET_FIELD,
];

/// `ops[].kind` 的**整片段移调**形态名（`ADR-0034`：展开成 N 条 [`Op::MoveNote`]）。
///
/// 命名与模型 `Op` 变体**不同词**（模型里没有 `TransposeClip` 这个变体）—— 这是
/// ⭐ **刻意的**：`ADR-0034` D1 裁的是"缺的是**寻址粒度**、不是**新 Op**"，
/// 名字因此描述**调用方要做的事**（转调整条片段），而⛔ 不描述实现（展开成多少条 move）。
///
/// ⚠ 与 [`SET_CLIP_PLACEMENT_DURATION_KIND`] 的区别在**目标**：那个形态寻址一条**摆放**
/// （`ops[].placementId`）且改的是长度；本形态寻址**工具顶层 `clipId` 的片段内容**
/// （音符集合），⛔ 不接受 `placementId`、⛔ 不碰任何摆放。
pub const TRANSPOSE_CLIP_KIND: &str = "transposeClip";

/// 整片段移调形态的**半音增量**字段名（`ops[].deltaPitch`，**必填**，整数）。
///
/// ⚠ **值域就是类型**：`i8`（`-128..=127`）⇒ ⛔ 另设幅度常量上界（那会是第二个真相）。
/// 非整数 / 出 `i8` ⇒ `INVALID_PARAMETER_RANGE`（[`read_i8`] 的既有口径，与 `move` 同一条码）。
/// ⚠ **`0` 是合法值**（一条"什么都不动"的移调 ⇒ N 条 `deltaPitch: 0`），⛔ 把它当缺省或
/// 当错误拒掉都是第二份语义；`null` ⛔ 不适用（`i8` 不可空 ⇒ 缺键/`null` 一律响亮拒绝）。
pub const TRANSPOSE_CLIP_DELTA_FIELD: &str = "deltaPitch";

/// 整片段移调形态允许出现的**全部**键（判别键 + 半音增量）。
///
/// ⚠ ⛔ 没有 `trackId` / `clipId` / `noteId`：目标是**工具顶层**的 `clipId`（本形态是
/// [`ENVELOPE_CLIP_KINDS`] 的成员，也是 [`NOTE_LEVEL_KINDS`] 的成员 ⇒ 顶层片段必须是
/// MIDI），音符身份由服务端从片段里**枚举**，⛔ 逐个点名。
pub const TRANSPOSE_CLIP_FIELDS: [&str; 2] = ["kind", TRANSPOSE_CLIP_DELTA_FIELD];

/// `ops[].kind` 的**整片段量化**形态名（与 [`TRANSPOSE_CLIP_KIND`] 同一先例：
/// 编译期展开成 N 条 `setNoteTiming`，一个批 = 一步撤销）。
pub const QUANTIZE_CLIP_KIND: &str = "quantizeClip";
/// `quantizeClip` 的**网格时值**字段名（必填，非零 tick）。
pub const QUANTIZE_CLIP_GRID_FIELD: &str = "gridTicks";
/// `quantizeClip` 的**强度**字段名（可选，千分比 0..=1000；缺省 = 1000 = 完全贴格）。
pub const QUANTIZE_CLIP_STRENGTH_FIELD: &str = "strengthPermille";
/// `quantizeClip` 允许出现的全部键。
pub const QUANTIZE_CLIP_FIELDS: [&str; 3] = [
    "kind",
    QUANTIZE_CLIP_GRID_FIELD,
    QUANTIZE_CLIP_STRENGTH_FIELD,
];

/// `ops[].kind` 的**整片段倒影**形态名（音高绕轴镜像：p → 2·axis − p；
/// 展开成 per-note 的 `delete` + `add` 对，保留全部表现力字段）。
pub const INVERT_CLIP_KIND: &str = "invertClip";
/// `invertClip` 的**镜像轴音高**字段名（可选，0..=127；缺省 = 片段音域中点）。
pub const INVERT_CLIP_AXIS_FIELD: &str = "axisPitch";
/// `invertClip` 允许出现的全部键。
pub const INVERT_CLIP_FIELDS: [&str; 2] = ["kind", INVERT_CLIP_AXIS_FIELD];

/// `ops[].kind` 的**整片段逆行**形态名（音符时序首尾翻转，时值不变；
/// 展开成 N 条 `setNoteTiming`）。
pub const RETROGRADE_CLIP_KIND: &str = "retrogradeClip";
/// `retrogradeClip` 允许出现的全部键（只有判别键本身）。
pub const RETROGRADE_CLIP_FIELDS: [&str; 1] = ["kind"];

/// `ops[].kind` 的**整片段人性化**形态名（确定性抖动：微时值 + 力度；
/// 展开成 per-note 的 `setNoteExpression` + `velocity` 对）。
pub const HUMANIZE_CLIP_KIND: &str = "humanizeClip";
/// `humanizeClip` 的**种子**字段名（必填，u64；同一种子 = 同一份抖动）。
pub const HUMANIZE_CLIP_SEED_FIELD: &str = "seed";
/// `humanizeClip` 的**时值抖动幅度**字段名（**可选，缺省 0**，微时值 ±n tick，
/// 顶到模型 `micro_timing_ticks` 的 ±240 上界）。
pub const HUMANIZE_CLIP_TIME_FIELD: &str = "timeJitterTicks";
/// `humanizeClip` 的**力度抖动幅度**字段名（**可选，缺省 0**，±n；结果裁进 1..=127）。
pub const HUMANIZE_CLIP_VELOCITY_FIELD: &str = "velocityJitter";
/// `humanizeClip` 允许出现的全部键。
pub const HUMANIZE_CLIP_FIELDS: [&str; 11] = [
    "kind",
    HUMANIZE_CLIP_SEED_FIELD,
    HUMANIZE_CLIP_TIME_FIELD,
    HUMANIZE_CLIP_VELOCITY_FIELD,
    HUMANIZE_CLIP_MODEL_FIELD,
    HUMANIZE_CLIP_TIMING_STD_FIELD,
    HUMANIZE_CLIP_VELOCITY_STD_FIELD,
    HUMANIZE_CLIP_AR_ALPHA_FIELD,
    HUMANIZE_CLIP_HMM_STAY_FIELD,
    HUMANIZE_CLIP_HURST_FIELD,
    HUMANIZE_CLIP_FGN_WEIGHT_FIELD,
];
/// `humanizeClip` 的**抖动模型**字段名（可选，`"uniform"` / `"structured"`；
/// 缺省 `"uniform"` = 旧均匀行为）。
pub const HUMANIZE_CLIP_MODEL_FIELD: &str = "model";
/// `humanizeClip` 的**结构化时值高斯 σ**字段名（可选，tick；缺省 =
/// `timeJitterTicks / 3`，最小 1；仅 `model = "structured"` 用）。
pub const HUMANIZE_CLIP_TIMING_STD_FIELD: &str = "timingStdTicks";
/// `humanizeClip` 的**结构化力度高斯 σ**字段名（可选；缺省 =
/// `velocityJitter / 3`，最小 1；仅 `model = "structured"` 用）。
pub const HUMANIZE_CLIP_VELOCITY_STD_FIELD: &str = "velocityStd";
/// `humanizeClip` 的**自回归系数 α 千分比**字段名（可选，0..=950；
/// 缺省 800；仅 `model = "structured"` 用）。
pub const HUMANIZE_CLIP_AR_ALPHA_FIELD: &str = "arAlphaPermille";
/// `humanizeClip` 的 **HMM 自留概率 p 千分比**字段名（可选，0..=990；
/// 缺省 800；仅 `model = "structured"` 用）。
pub const HUMANIZE_CLIP_HMM_STAY_FIELD: &str = "hmmStayPermille";
/// `humanizeClip` 的 **fGn Hurst 指数 H 千分比**字段名（可选，500..=950；
/// 缺省 810；仅 `model = "structured"` 用）。
pub const HUMANIZE_CLIP_HURST_FIELD: &str = "hurstPermille";
/// `humanizeClip` 的 **fGn 混合权重 w 千分比**字段名（可选，0..=1000；
/// 缺省 500，0 = 关掉第四层；仅 `model = "structured"` 用）。
pub const HUMANIZE_CLIP_FGN_WEIGHT_FIELD: &str = "fgnWeightPermille";

/// `ops[].kind` 的**整片段力度塑形**形态名（批量力度：舒适区 / 重音 / 幽灵音 +
/// 和弦声部加权；展开成 per-note 的 `velocity`）。
pub const VELOCITY_SHAPE_CLIP_KIND: &str = "velocityShapeClip";
/// `velocityShapeClip` 的**种子**字段名（必填，u64；同（种子，轨）= 同一份塑形）。
pub const VELOCITY_SHAPE_CLIP_SEED_FIELD: &str = "seed";
/// `velocityShapeClip` 的**舒适区下限**字段名（可选，缺省 65）。
pub const VELOCITY_SHAPE_CLIP_COMFORT_MIN_FIELD: &str = "comfortMin";
/// `velocityShapeClip` 的**舒适区上限**字段名（可选，缺省 95）。
pub const VELOCITY_SHAPE_CLIP_COMFORT_MAX_FIELD: &str = "comfortMax";
/// `velocityShapeClip` 的**重音下限**字段名（可选，缺省 101）。
pub const VELOCITY_SHAPE_CLIP_ACCENT_MIN_FIELD: &str = "accentMin";
/// `velocityShapeClip` 的**幽灵音下限**字段名（可选，缺省 35）。
pub const VELOCITY_SHAPE_CLIP_GHOST_MIN_FIELD: &str = "ghostMin";
/// `velocityShapeClip` 的**幽灵音上限**字段名（可选，缺省 50）。
pub const VELOCITY_SHAPE_CLIP_GHOST_MAX_FIELD: &str = "ghostMax";
/// `velocityShapeClip` 的**施加强度**字段名（可选，千分比 0..=1000；缺省 = 1000）。
pub const VELOCITY_SHAPE_CLIP_STRENGTH_FIELD: &str = "strengthPermille";
/// `velocityShapeClip` 的**带内抖动幅度**字段名（可选，±n；缺省 = 3）。
pub const VELOCITY_SHAPE_CLIP_JITTER_FIELD: &str = "jitter";
/// `velocityShapeClip` 允许出现的全部键。
pub const VELOCITY_SHAPE_CLIP_FIELDS: [&str; 9] = [
    "kind",
    VELOCITY_SHAPE_CLIP_SEED_FIELD,
    VELOCITY_SHAPE_CLIP_COMFORT_MIN_FIELD,
    VELOCITY_SHAPE_CLIP_COMFORT_MAX_FIELD,
    VELOCITY_SHAPE_CLIP_ACCENT_MIN_FIELD,
    VELOCITY_SHAPE_CLIP_GHOST_MIN_FIELD,
    VELOCITY_SHAPE_CLIP_GHOST_MAX_FIELD,
    VELOCITY_SHAPE_CLIP_STRENGTH_FIELD,
    VELOCITY_SHAPE_CLIP_JITTER_FIELD,
];

/// `ops[].kind` 的**和弦**形态名（一次写一个和弦：同组音符共享起点，
/// 展开成 per-note 的 `add`，只写音符内容）。
pub const ADD_CHORD_KIND: &str = "addChord";
/// `ops[].kind` 的**批量音符**形态名（一次写一批音符：各音起点独立，
/// 展开成 per-note 的 `add`，只写音符内容）。
pub const ADD_NOTES_KIND: &str = "addNotes";
/// `addChord` / `addNotes` 的**音符数组**字段名（必填；每个元素都是
/// `parse_note` 的完整音符形状）。
pub const ADD_CHORD_NOTES_FIELD: &str = "notes";
/// `addNotes` 的**音符数组**字段名（与 [`ADD_CHORD_NOTES_FIELD`] 同词：
/// 同一个词必须同一个意思 —— 被批量写入的那批音符）。
pub const ADD_NOTES_NOTES_FIELD: &str = ADD_CHORD_NOTES_FIELD;
/// `addChord` 允许出现的全部键。
pub const ADD_CHORD_FIELDS: [&str; 2] = ["kind", ADD_CHORD_NOTES_FIELD];
/// `addNotes` 允许出现的全部键。
pub const ADD_NOTES_FIELDS: [&str; 2] = ["kind", ADD_NOTES_NOTES_FIELD];

/// `ops[].kind` 的**整片段和弦错开**形态名（同 `start_tick` 的和弦组内各音按
/// 方向依次延迟；展开成 per-note 的 `setNoteExpression`，只写微时值）。
pub const CHORD_STAGGER_CLIP_KIND: &str = "chordStaggerClip";
/// `chordStaggerClip` 的**种子**字段名（必填，u64；同（种子，轨）= 同一份错开）。
pub const CHORD_STAGGER_CLIP_SEED_FIELD: &str = "seed";
/// `chordStaggerClip` 的**每步标称错开量**字段名（必填，tick，1..=240）。
pub const CHORD_STAGGER_CLIP_STAGGER_FIELD: &str = "staggerTicks";
/// `chordStaggerClip` 的**错开方向**字段名（可选，`"up"` / `"down"`；缺省 `"up"`）。
pub const CHORD_STAGGER_CLIP_DIRECTION_FIELD: &str = "direction";
/// `chordStaggerClip` 的**每音附加抖动幅度**字段名（可选，±n tick；缺省 = 0）。
pub const CHORD_STAGGER_CLIP_JITTER_FIELD: &str = "jitterTicks";
/// `chordStaggerClip` 允许出现的全部键。
pub const CHORD_STAGGER_CLIP_FIELDS: [&str; 5] = [
    "kind",
    CHORD_STAGGER_CLIP_SEED_FIELD,
    CHORD_STAGGER_CLIP_STAGGER_FIELD,
    CHORD_STAGGER_CLIP_DIRECTION_FIELD,
    CHORD_STAGGER_CLIP_JITTER_FIELD,
];

/// `ops[].kind` 的**整片段复制**形态名（克隆池条目；可选地同时摆上新片段，
/// 编译成一条 `Op::Batch`）。
pub const DUPLICATE_CLIP_KIND: &str = "duplicateClip";
/// `duplicateClip` 的**新片段身份**字段名（可选；缺省 = 由源身份派生的确定性身份）。
pub const DUPLICATE_CLIP_NEW_ID_FIELD: &str = "newClipId";
/// `duplicateClip` 的**新片段显示名**字段名（可选；缺省 = 源名 + " copy"）。
pub const DUPLICATE_CLIP_NAME_FIELD: &str = "name";
/// `duplicateClip` 的**目标音轨**字段名（可选；与 `startTick` 同给才摆放）。
pub const DUPLICATE_CLIP_TRACK_FIELD: &str = "trackId";
/// `duplicateClip` 的**摆放起点**字段名（可选；与 `trackId` 同给才摆放）。
pub const DUPLICATE_CLIP_START_FIELD: &str = "startTick";
/// `duplicateClip` 的**摆放时值**字段名（可选；缺省 = 源片段的音符跨度）。
pub const DUPLICATE_CLIP_DURATION_FIELD: &str = "durationTicks";
/// `duplicateClip` 允许出现的全部键。
pub const DUPLICATE_CLIP_FIELDS: [&str; 6] = [
    "kind",
    DUPLICATE_CLIP_NEW_ID_FIELD,
    DUPLICATE_CLIP_NAME_FIELD,
    DUPLICATE_CLIP_TRACK_FIELD,
    DUPLICATE_CLIP_START_FIELD,
    DUPLICATE_CLIP_DURATION_FIELD,
];

/// `ops[].kind` 的**新增音轨**形态名（写 [`Op::AddTrack`]）。
///
/// 与模型 `Op` 变体名同词（`AddTrack` 的小驼峰），与 [`REMOVE_TRACK_KIND`] 同一条
/// 命名规则。
///
/// ⚠ **它与 [`REMOVE_TRACK_KIND`] 是一对**：在那个形态之前，工具面**删得到**音轨却
/// ⛔ **加不到**（加音轨此前只在 `yeban_create_project` 的建批与 `yeban_propose_section`
/// 的配器骨架里发生）⇒ 一个**已存在的**工程无法被逐步扩展。
pub const ADD_TRACK_KIND: &str = "addTrack";

/// 新增音轨形态的目标字段名（`ops[].trackId`，**可选**）。
///
/// ⚠ 这个名字与工具**顶层**的 `trackId` 逐字相同，但**不是**同一个东西：
/// 顶层那个是"目标片段所在的音轨"，本形态这个是"**要新建**的那条音轨的身份"
/// （与 [`REMOVE_TRACK_KIND`] 的自带 `trackId` 同一条口径）。
///
/// ⭐ T-FIX-1731：省略本键 = 服务端按 `(name, trackKind, 批内序号)` 确定性派生，
/// 并在冲突时按确定性序号递增重派；显式给出则逐字保留，已在 `tracks` 里时
/// `CONFLICT/trackAlreadyExists`。⛔ `null` 不是省略（与 [`read_optional_id`] 同口径）。
pub const ADD_TRACK_TRACK_FIELD: &str = "trackId";

/// 新增音轨形态的**显示名**字段名（`ops[].name`，必填，非空字符串）。
pub const ADD_TRACK_NAME_FIELD: &str = "name";

/// 新增音轨形态的**音轨类型**字段名（`ops[].trackKind`，必填，规范枚举串）。
///
/// ⚠ 取值与线协议**逐字相同**（`Midi` / `Audio` / `AuxReturn` / `Master`）——
/// 那是 `schemas/project.schema.json` 的 `track.kind.enum` 与模型 `TrackKind` 的
/// `serde` 名，因此本层**不另发明**一套拼写。
pub const ADD_TRACK_KIND_FIELD: &str = "trackKind";

/// 新增音轨形态允许出现的**全部**键（判别键 + 两个必填字段 + 可选 `trackId`）。
///
/// ⚠⭐ **四个集合与 `folderId`/`color` 以及五个混音标量都**不在**这里** —— 那是
/// **决定**，理由 = **新实体无内容可清**：`ADR-0001 D43` 的必需性立法理由是
/// "缺键 = 静默清空**既有**内容"，而创建时没有既有内容。本层照抄同族创建先例
/// （`project_create.rs:381` 的 `TrackV3 { id, name, kind, ..Default::default() }`
/// 与 `setScene` 的 create 分支）⇒ 编译期用**空形状**。多写一个键是**响亮失败**。
pub const ADD_TRACK_FIELDS: [&str; 4] = [
    "kind",
    ADD_TRACK_TRACK_FIELD,
    ADD_TRACK_NAME_FIELD,
    ADD_TRACK_KIND_FIELD,
];

/// `ops[].kind` 的**新建路由节点**形态名（写 [`Op::AddRoutingNode`]）。
///
/// 与模型 `Op` 变体名同词（`AddRoutingNode` 的小驼峰），与 [`REMOVE_ROUTING_NODE_KIND`]
/// 同一条命名规则。
///
/// ⚠ 两个节点形态**互为逆操作**（`Op::invert` 把它们互相换成对方），且模型的两份载荷
/// **都只有节点身份**（⛔ 没有撤销载荷）⇒ 因此它们共用同一个寻址字段
/// [`ROUTING_NODE_FIELD`]。
pub const ADD_ROUTING_NODE_KIND: &str = "addRoutingNode";

/// 新建路由节点形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 目标音轨、目标片段与节点的旧状态**都不在**这里：本形态自带寻址
/// （[`ROUTING_NODE_FIELD`]），而 `AddRoutingNode` 的模型载荷**只有**节点身份
/// —— 它没有撤销载荷（与 [`REMOVE_ROUTING_NODE_KIND`] 互为逆操作）。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const ADD_ROUTING_NODE_FIELDS: [&str; 2] = ["kind", ROUTING_NODE_FIELD];

/// `ops[].kind` 的**建立路由边**形态名（写 [`Op::ConnectRouting`]）。
///
/// 与模型 `Op` 变体名同词（`ConnectRouting` 的小驼峰），与
/// [`DISCONNECT_ROUTING_KIND`] 同一条命名规则。
///
/// ⚠ **它是 [`DISCONNECT_ROUTING_KIND`] 的逆**，也是路由图可用性的**最后一环**：
/// 在它之前工具面**建得起节点、连不起边**（边只在 `yeban_create_project` 的建批与
/// `yeban_propose_section` 的声部连接里发生）。
pub const CONNECT_ROUTING_KIND: &str = "connectRouting";

/// 建立路由边形态的**边身份**字段名（`ops[].edgeId`，必填）。
///
/// 与 [`SET_ROUTING_GAIN_KIND`] / [`DISCONNECT_ROUTING_KIND`] 的 `edgeId` **逐字同词**
/// （`ADR-0001` D48：同一个词必须同一个意思 —— 被寻址的那条**边**）。
/// 建立路由边形态的**边身份**字段名（= [`ROUTING_EDGE_FIELD`]，同一个字面量）。
///
/// ⚠ 与 [`SET_ROUTING_GAIN_EDGE_FIELD`] 同一条做法：**不复制**那个字面量，而是
/// 引用它 —— 两条形态寻址的是**同一种实体**（`routing_graph.edges` 里的那条边）。
pub const CONNECT_EDGE_FIELD: &str = ROUTING_EDGE_FIELD;

/// 建立路由边形态的**源节点**字段名（`ops[].sourceNode`，必填）。
///
/// ⚠ 两个端点都必须是 `routing_graph.nodes` 里**已有**的身份（模型 `ConnectRouting`
/// 的前置条件）—— 因此正常的用法是**先**用 [`ADD_ROUTING_NODE_KIND`] 把节点加进图，
/// **再**用本形态连边。
pub const CONNECT_SOURCE_FIELD: &str = "sourceNode";

/// 建立路由边形态的**目标节点**字段名（`ops[].destinationNode`，必填）。
pub const CONNECT_DESTINATION_FIELD: &str = "destinationNode";

/// 建立路由边形态的**路由类型**字段名（`ops[].edgeKind`，必填，规范枚举串）。
///
/// ⚠ 取值与线协议**逐字相同**（`TrackToBus` / `BusToMaster` / `SendToAux` /
/// `Sidechain`）—— 那是模型 `RoutingKind` 的 `serde` 名，因此本层**不另发明**拼写。
/// ⚠ 字段名**不叫** `kind`：那个词在本层是**判别键**（`ops[].kind`），复用会让
/// "这一项是哪一形态"与"这条边是什么路由类型"混成一个词。
pub const CONNECT_EDGE_KIND_FIELD: &str = "edgeKind";

/// 建立路由边形态的**增益**字段名（`ops[].gainDb`，**可选**）。
///
/// ⚠ 它是 `Option<f32>` 的平铺写法，与 [`SET_ROUTING_GAIN_KIND`] 的 `value` **同口径**
/// （⛔ 不造第二套）：`null` = `None` = **单位增益**；数字 = `Some`（必须有限）；
/// **整键省略** = `None`（与 `null` 同义 —— 因为 `RoutingEdge::gain_db` 带
/// `#[serde(default)]`，模型的"缺键"就是单位增益）。
pub const CONNECT_GAIN_FIELD: &str = "gainDb";

/// 建立路由边形态允许出现的**全部**键（判别键 + 四个必填 + 一个可选）。
///
/// ⚠ **平铺**：⛔ 不嵌套一个 `edge: {...}` 对象 —— 与 [`ADD_ROUTING_NODE_KIND`] /
/// [`DISCONNECT_ROUTING_KIND`] 同一条形状（同族形态都平铺）。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const CONNECT_ROUTING_FIELDS: [&str; 6] = [
    "kind",
    CONNECT_EDGE_FIELD,
    CONNECT_SOURCE_FIELD,
    CONNECT_DESTINATION_FIELD,
    CONNECT_EDGE_KIND_FIELD,
    CONNECT_GAIN_FIELD,
];

/// `ops[].kind` 的**取走路由节点**形态名（写 [`Op::RemoveRoutingNode`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveRoutingNode` 的小驼峰），与 [`DISCONNECT_ROUTING_KIND`] /
/// [`REMOVE_CLIP_KIND`] 同一条命名规则。
pub const REMOVE_ROUTING_NODE_KIND: &str = "removeRoutingNode";

/// 取走路由节点形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 目标音轨、目标片段与节点的旧状态**都不在**这里：本形态自带寻址
/// （[`ROUTING_NODE_FIELD`]），而 `RemoveRoutingNode` 的模型载荷**只有**节点身份
/// —— 它没有撤销载荷（与 `AddRoutingNode` 互为逆操作，两份载荷都不需要）。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const REMOVE_ROUTING_NODE_FIELDS: [&str; 2] = ["kind", ROUTING_NODE_FIELD];

/// `ops[].kind` 的**取走曲式段落**形态名（写 [`Op::RemoveSection`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveSection` 的小驼峰），与 [`REMOVE_ROUTING_NODE_KIND`] /
/// [`REMOVE_CLIP_KIND`] 同一条命名规则。
pub const REMOVE_SECTION_KIND: &str = "removeSection";

/// 取走段落形态的**目标**字段名（`ops[].sectionId`，必填）。
///
/// 段落身份与路由节点身份（[`ROUTING_NODE_FIELD`]）、片段身份（顶层 `clipId`）**不是**
/// 同一个字面量：三者是三种实体，共用一个词会让"取走的是哪一个"从形状上无法区分。
pub const SECTION_FIELD: &str = "sectionId";

/// 取走段落形态的**按名寻址**字段名（`ops[].sectionName`，与 [`SECTION_FIELD`] 二选一）。
///
/// ⭐ T-FIX-563：与顶层 `trackName` / `clipName` 同一款便捷寻址 —— 按段落名取走，
/// 名字在 `plan_edit_notes` 里解析成身份（`compile` 只认已解析的身份）；多义
/// （同名段落）响亮报错并给候选，不猜。
pub const SECTION_NAME_REF_FIELD: &str = "sectionName";

/// 取走段落形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 目标音轨、目标片段与段落的旧状态**都不在**这里：本形态自带寻址（[`SECTION_FIELD`]
/// 或 [`SECTION_NAME_REF_FIELD`]），而撤销载荷 `previous_section` 由 [`compile`] 从
/// **当前文档**读。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const REMOVE_SECTION_FIELDS: [&str; 3] = ["kind", SECTION_FIELD, SECTION_NAME_REF_FIELD];

/// `ops[].kind` 的**取走场景**形态名（写 [`Op::RemoveScene`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveScene` 的小驼峰），与 [`REMOVE_SECTION_KIND`] /
/// [`REMOVE_ROUTING_NODE_KIND`] 同一条命名规则。
pub const REMOVE_SCENE_KIND: &str = "removeScene";

/// 取走场景形态的**目标**字段名（`ops[].sceneId`，必填）。
///
/// 场景身份与段落身份（[`SECTION_FIELD`]）、路由节点身份（[`ROUTING_NODE_FIELD`]）、
/// 片段身份（顶层 `clipId`）**不是**同一个字面量：四者是四种实体，共用一个词会让
/// "取走的是哪一个"从形状上无法区分。
pub const SCENE_FIELD: &str = "sceneId";

/// 取走场景形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 目标音轨、目标片段与场景的旧状态**都不在**这里：本形态自带寻址（[`SCENE_FIELD`]），
/// 而撤销载荷 `previous_scene` 由 [`compile`] 从**当前文档**读。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const REMOVE_SCENE_FIELDS: [&str; 2] = ["kind", SCENE_FIELD];

/// `ops[].kind` 的**写入场景**形态名（写 [`Op::SetScene`]）。
///
/// 与模型 `Op` 变体名同词（`SetScene` 的小驼峰），与 [`REMOVE_SCENE_KIND`] /
/// [`SET_AUTOMATION_LANE_KIND`] 同一条命名规则。
pub const SET_SECTION_KIND: &str = "setSection";

/// `setSection` 的**自包含载荷**字段名（`ops[].section`，必填对象）。
///
/// ⚠ 与 [`SET_SCENE_KIND`] 同一条形状：四个属性都放在这个**嵌套对象**里，
/// 操作对象顶层只认 `kind` 与它。
pub const SECTION_PAYLOAD_FIELD: &str = "section";

/// `setSection` 载荷里的**新建**判别键（`section.create`，可选布尔，缺省 = 更新）。
///
/// ⚠ 与 [`SET_SCENE_KIND`] 的 `create` **逐字同词**：新建与更新由**显式**的它区分，
/// ⛔ 不靠「文档里没有这个身份就当作新建」—— 那会让一个打错的 `sectionId`
/// 静默建出一个新段落。
pub const SECTION_CREATE_FIELD: &str = "create";

/// `setSection` 载荷里的**段落名**（`section.name`，非空字符串）。
pub const SECTION_NAME_FIELD: &str = "name";

/// `setSection` 载荷里的**起始 tick**（`section.startTick`，非负整数）。
///
/// ⚠ 与 [`SECTION_END_FIELD`] 一起构成段落的**区间**：模型 `SectionV3::validate`
/// 要求 `end_tick > start_tick`（否则 `ZeroDuration`）⇒ 工具面照抄那条约束、⛔ 不发明第二套。
pub const SECTION_START_FIELD: &str = "startTick";

/// `setSection` 载荷里的**结束 tick**（`section.endTick`，非负整数）。
pub const SECTION_END_FIELD: &str = "endTick";

/// `setSection` 载荷里的**界面色标**（`section.color`，缺省 = 保留；字符串 = 覆盖；`null` = 清空）。
///
/// 三态与 [`SET_SCENE_KIND`] 的 `color` **逐条同口径**。
pub const SECTION_COLOR_FIELD: &str = "color";

/// `setSection` 载荷允许出现的**全部**键（新建判别 + 四个属性）。
pub const SET_SECTION_FIELDS: [&str; 6] = [
    SECTION_CREATE_FIELD,
    SECTION_FIELD,
    SECTION_START_FIELD,
    SECTION_END_FIELD,
    SECTION_NAME_FIELD,
    SECTION_COLOR_FIELD,
];

/// `setSection` 操作对象顶层允许的**全部**键（判别键 + 载荷键）。
pub const SET_SECTION_OP_FIELDS: [&str; 2] = ["kind", SECTION_PAYLOAD_FIELD];

/// `ops[].kind` 的**设置场景**形态名（写 [`Op::SetScene`]）。
///
/// 与模型 `Op` 变体名同词（`SetScene` 的小驼峰），与 [`SET_SECTION_KIND`] 同一条命名规则。
pub const SET_SCENE_KIND: &str = "setScene";

/// 写入场景形态的**载荷**字段名（`ops[].scene`，必填，对象）。
///
/// 与 `setAutomationLane` 的 [`SET_AUTOMATION_LANE_FIELD`]（`lane`）/
/// `removeAutomationPoint` 的 [`REMOVE_POINT_FIELD`]（`point`）同一形状：
/// 目标与属性都装在这个**自包含**的对象里，工具顶层的 `trackId` / `clipId`
/// 与本形态无关。
pub const SCENE_PAYLOAD_FIELD: &str = "scene";

/// 写入场景形态的**新建**开关字段名（`ops[].scene.create`，可选，缺省 `false`）。
///
/// 与 [`CREATE_PARAM`]（工具顶层）同词同义（`ADR-0001` D48）："目标不存在才新建，
/// 已存在就响亮拒绝"。为什么**必须**有它：靠"文档里没有这个身份"推断新建，会让一个
/// 打错的 `sceneId` 静默建出一个新场景。
pub const SCENE_CREATE_FIELD: &str = "create";

/// 写入场景形态的**场景名**字段名（`ops[].scene.name`）。
///
/// 新建时**必填**，更新时可省（缺省 = 保留现值）。`SceneV3::name` 是普通 `String`，
/// 模型对它没有任何校验 ⇒ 空名在这里就被响亮拒绝（绝不静默落盘一个没有名字的场景）。
pub const SCENE_NAME_FIELD: &str = "name";

/// 写入场景形态的**速度覆盖**字段名（`ops[].scene.tempo`，可选）。
///
/// 三态：缺省 = 保留现值；数字 = `Some(f64)`；`null` = 清空（跟随工程速度）。
/// 值域（20.0..=999.0）与有限性由模型 `SceneV3::validate` 判。
pub const SCENE_TEMPO_FIELD: &str = "tempo";

/// 写入场景形态的**界面色标**字段名（`ops[].scene.color`，可选）。
///
/// 三态与 [`SCENE_TEMPO_FIELD`] 相同（缺省 = 保留现值；字符串 = 覆盖；`null` = 清空）。
pub const SCENE_COLOR_FIELD: &str = "color";

/// 写入场景形态的 `scene` 对象允许出现的**全部**键（判别键 + 寻址键 + 三个属性键）。
///
/// 场景的**旧状态**不在里面：撤销载荷 `old_scene` 由 [`compile`] 从**当前文档**读。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const SET_SCENE_FIELDS: [&str; 5] = [
    SCENE_CREATE_FIELD,
    SCENE_FIELD,
    SCENE_NAME_FIELD,
    SCENE_TEMPO_FIELD,
    SCENE_COLOR_FIELD,
];

/// 写入场景形态的**操作对象**允许出现的全部键（判别键 + 载荷键）。
///
/// 与 [`REMOVE_POINT_OP_FIELDS`] 同一条口径：寻址与属性都在载荷对象里，
/// 操作对象顶层只认这两个键（嵌套的 `sceneId` 直接放在顶层是拼写错误）。
pub const SET_SCENE_OP_FIELDS: [&str; 2] = ["kind", SCENE_PAYLOAD_FIELD];

/// `ops[].kind` 的**取走音轨**形态名（写 [`Op::RemoveTrack`]）。
///
/// 与模型 `Op` 变体名同词（`RemoveTrack` 的小驼峰），与 [`REMOVE_SECTION_KIND`] /
/// [`REMOVE_SCENE_KIND`] / [`REMOVE_CLIP_KIND`] 同一条命名规则。
pub const REMOVE_TRACK_KIND: &str = "removeTrack";

/// 取走音轨形态的**目标**字段名（`ops[].trackId`，必填）。
///
/// 音轨身份与路由节点身份（[`ROUTING_NODE_FIELD`]）、段落身份（[`SECTION_FIELD`]）、
/// 场景身份（[`SCENE_FIELD`]）、片段身份（顶层 `clipId`）**不是**同一个字面量：
/// 五者是五种实体，共用一个词会让"取走的是哪一个"从形状上无法区分。
///
/// ⚠ 本形态的寻址**不用**工具顶层的 `trackId`：那个实参是"目标片段所在的音轨"
/// （[`compile`] 的入口拿它查音轨与片段池），而本形态自带寻址 —— 与三个路由级形态、
/// 段落形态、场景形态同一纪律。顶层的 `trackId` / `clipId` 对本形态无意义。
pub const REMOVE_TRACK_FIELD: &str = "trackId";

/// 取走音轨形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 目标片段与音轨的旧状态**都不在**这里：本形态自带寻址（[`REMOVE_TRACK_FIELD`]），
/// 而撤销载荷 `previous_track` 由 [`compile`] 从**当前文档**读。
/// 多写一个键是**响亮失败**，不静默丢弃。
pub const REMOVE_TRACK_FIELDS: [&str; 2] = ["kind", REMOVE_TRACK_FIELD];

/// `ops[].kind` 的**插入设备**形态名（写 [`Op::InsertDevice`]）。
///
/// 与模型 `Op` 变体名同词（`InsertDevice` 的小驼峰），与 [`REMOVE_DEVICE_KIND`]
/// 同一条命名规则。
///
/// 为什么需要它：`Op::InsertDevice` / `Op::RemoveDevice` 在 `crates/yeban-mcp/src` 里的
/// **构造点**实测是 **0**（两口径普查见本文件的模块头表）⇒ 设备链在工具面上
/// **只读**（`yeban_query_engine_state` 的 `tracks[].devices[]`）而**不可写**，
/// 可是设备链的 `latency_samples` 是 PDC 的**唯一**延迟来源（`ARCH-PDC-001`）：
/// 一台外部设备装了却报不出来，延迟补偿就没有输入。
pub const INSERT_DEVICE_KIND: &str = "insertDevice";

/// `ops[].kind` 的**取走设备**形态名（写 [`Op::RemoveDevice`]）。
pub const REMOVE_DEVICE_KIND: &str = "removeDevice";

/// `ops[].kind` 的**移动设备**形态名（写 [`Op::MoveDevice`]）。
pub const MOVE_DEVICE_KIND: &str = "moveDevice";

/// 设备形态的**目标音轨**字段名（`ops[].trackId`，可选）。
///
/// ⭐ T-FIX-652：省略 = 回退到工具顶层 `trackId`（与 `setParam` / `setTrackMute`
/// 的逐条 `trackId` 同一口径）；给了 = 逐条点名另一条音轨。两处都缺时
/// `domain::plan_edit_notes` 在取顶层身份之前响亮拒绝，错误点名
/// `ops[i].trackId`（⛔ 不笼统报"缺少 trackId"）。
///
/// 与 [`REMOVE_TRACK_FIELD`] 逐字同词：那个实参的语义就是"哪一条音轨"，而设备链
/// 挂在音轨上 —— 这是本文件里**唯一**两处共用同一个寻址字段名的形态，因为两处指的
/// 是同一个对象（音轨），而 [`ROUTING_NODE_FIELD`] / [`SECTION_FIELD`] /
/// [`SCENE_FIELD`] 指的是**别的**实体（因此各有各的字面量）。
///
/// ⚠ 它与工具顶层 `trackId` **不是同一个位置**（那是"目标片段所在的音轨"，也是
/// 本字段省略时的**回退值**）：给了就按逐条值寻址，与 [`REMOVE_TRACK_KIND`]
/// 的"永远自带"不同 —— 设备形态的逐条寻址是调用方选择。
pub const DEVICE_TRACK_FIELD: &str = "trackId";

/// 插入设备形态的**插槽下标**字段名（`ops[].slotIndex`，可选）。
///
/// 缺省 = **追加到链尾**（模型允许 `slot_index == devices.len()`）。给出的值必须
/// `<= devices.len()`；`> len` 是响亮失败（`OUT_OF_RANGE`，`deviceSlotOutOfRange`），
/// 不静默夹紧 —— 夹紧会让"插到第 7 槽"变成"插到链尾"，而调用方以为插在中间
/// （PDC 的关键路径按链上位置算，位置错了相位就错了）。
pub const DEVICE_SLOT_FIELD: &str = "slotIndex";

/// 插入设备形态的**设备载荷**字段名（`ops[].device`，必填对象）。
pub const DEVICE_PAYLOAD_FIELD: &str = "device";

/// 取走设备形态的**目标设备身份**字段名（`ops[].deviceId`，必填）。
///
/// 取走按**身份**寻址（与 `removeClip` / `removeScene` / `removeRoutingNode` 同一
/// 纪律），不按下标：模型在**同一条音轨上**拒绝重复的设备身份
/// （`Op::validate` 的 `DuplicateEntityId`），因此 `(trackId, deviceId)` 唯一确定一格。
/// 下标会随同批的其它插入 / 取走而漂移，身份不会。
pub const DEVICE_ID_FIELD: &str = "deviceId";

/// 插入设备形态允许出现的**全部**键（判别键 + 寻址键 + 载荷键 + 可选的槽位键）。
pub const INSERT_DEVICE_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_PAYLOAD_FIELD,
    DEVICE_SLOT_FIELD,
];

/// 取走设备形态允许出现的**全部**键（判别键 + 寻址键）。
///
/// 被取走设备的旧状态**不在**这里：撤销载荷 `previous_device` 由 [`compile`] 从
/// **当前文档**读。多写一个键是**响亮失败**，不静默丢弃。
pub const REMOVE_DEVICE_FIELDS: [&str; 3] = ["kind", DEVICE_TRACK_FIELD, DEVICE_ID_FIELD];

/// 移动设备形态允许出现的全部键：判别键 + 寻址键 + 移动前/后槽位键。
pub const MOVE_DEVICE_FIELDS: [&str; 4] = ["kind", DEVICE_TRACK_FIELD, "fromSlot", "toSlot"];

/// `device` 载荷对象允许出现的**全部**键（camelCase，与本 crate 的工具体一致）。
///
/// ⚠ 这是**有自由度**的一处裁决，理由逐条写在 [`parse_device`]：`.yeban` 容器里的
/// `project.json` 用的是模型 serde 的 snake_case（`latency_samples`），而 MCP 工具面
/// 通篇 camelCase（`clipId` / `startTick` / `microTimingTicks`）。本形态取工具面的口径。
pub const DEVICE_FIELDS: [&str; 6] = [
    DEVICE_ID_FIELD,
    "name",
    "kind",
    "bypassed",
    "latencySamples",
    "params",
];

/// `device.params[]` 每个元素允许出现的**全部**键。
///
/// `unit` 是 [`ParameterValue::unit`] 的对应物，**可省**（`None` 是一等状态
/// "无量纲/未标注"，模型对 `Option<T>` 有明确豁免，见 `ADR-0001` D43 第 2 条）。
pub const DEVICE_PARAM_FIELDS: [&str; 3] = ["name", "value", "unit"];

/// [`DeviceKind`] 在 `device.kind` 位置接受的**全部**字面量。
///
/// 逐字等于模型 serde 的变体名（`DeviceKind` 没有 `rename_all`），因此同一个字面量
/// 在 `.yeban` 的 `project.json` 里与在工具体里是**同一个词**（`ADR-0001` D48）。
pub const DEVICE_KINDS: [&str; 4] = [
    "InternalInstrument",
    "InternalEffect",
    "ExternalInstrument",
    "ExternalEffect",
];

/// [`TrackKind`] 在任何 `kind` 位置接受的**全部**字面量。
///
/// 与 [`DEVICE_KINDS`] 同一条理由：逐字等于模型 serde 的变体名（`TrackKind` 没有 `rename_all`）。
/// 本表是**唯一**名册 ⛔ 不再手抄：输入侧 `op_schema.rs` 的 `enum`、错误回执里的 `allowed`、
/// 输出侧 `output_schema.rs` 的 `track.kind` 都引用它；等式由判据
/// `track_kinds_match_the_model_variant_names` 钉住。
pub const TRACK_KINDS: [&str; 4] = ["Midi", "Audio", "AuxReturn", "Master"];

/// 泳道目标在**解析期**的形态：变体 + 额外分量（**不含**音轨身份）。
///
/// 目标名逐字等于 `project.json` 的变体名（[`LaneKind::parse`] 那一份词表）；
/// `edgeId` / `slotIndex` / `paramIndex` / `macroIndex` 逐字等于
/// `yeban_edit_automation` 的同名实参。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneTargetSpec {
    /// 目标变体。
    pub kind: LaneKind,
    /// `SendGain` 的路由边身份。
    pub edge_id: Option<EntityId>,
    /// `DeviceParam` 的设备链下标（其余变体不用，恒 0）。
    pub slot_index: usize,
    /// `DeviceParam` 的参数下标（其余变体不用，恒 0）。
    pub param_index: usize,
    /// `Macro` 的宏下标（其余变体不用，恒 0）。
    pub macro_index: usize,
    /// `MidiCc` 的控制器号（其余变体不用，恒 0）。
    pub controller: u8,
}

impl LaneTargetSpec {
    /// 解析 `lane` 对象里的**寻址**部分（属性键由 [`parse_lane_patch`] 读）。
    ///
    /// 目标名走 [`LaneKind::parse`]（与 `yeban_edit_automation` 同一份词表）；
    /// 额外分量按该变体**是否真的需要**读取 —— 不需要的分量恒 `0`/`None`，
    /// 因此"同一个目标用两种写法传实参"不会派生出两个不同的目标
    /// （与 `yeban_edit_automation` 的 `needs_*` 口径逐条一致）。
    ///
    /// # Errors
    ///
    /// - `lane` 缺失 / 不是字符串 → `INVALID_PARAMETER_RANGE`；
    /// - 目标名不在 [`LANE_NAMES`](super::extension_pure::LANE_NAMES) 里（含别名）
    ///   → `unknownLaneTarget`（带 `allowed` 全集）；
    /// - `SendGain` 缺 `edgeId`（或不是合法 ULID）→ `INVALID_PARAMETER_RANGE`；
    /// - `slotIndex` / `paramIndex` / `macroIndex` 不是非负整数或超出 `usize`。
    fn parse(lane: &Map<String, Value>) -> Result<Self, Fault> {
        let raw = lane
            .get(SET_AUTOMATION_LANE_FIELD)
            .ok_or_else(|| missing(SET_AUTOMATION_LANE_FIELD, "字符串"))?;
        let text = raw.as_str().ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SET_AUTOMATION_LANE_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": SET_AUTOMATION_LANE_FIELD,
                    "reason": "laneMustBeString",
                    "allowed": super::extension_pure::LANE_NAMES,)
        })?;
        let kind = some_or_return!(
            LaneKind::parse(text),
            Err(
                fault_json!(invalid_param, format!("未知自动化目标 `{text}`"), "field": SET_AUTOMATION_LANE_FIELD,
                    "reason": "unknownLaneTarget",
                    "received": text,
                    "allowed": super::extension_pure::LANE_NAMES,
                    "note": "只接受 project.json 里的规范变体名 (不接受 trackVolume 这类别名)",)
            )
        );
        let edge_id = if kind.needs_edge_id() {
            let value = lane.get("edgeId").ok_or_else(|| {
                fault_json!(invalid_param, "`SendGain` 目标必须给定 `edgeId` (路由边身份)", "field": "edgeId", "reason": "edgeIdRequired")
            })?;
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg(format!("`edgeId` 必须是字符串, 实际收到 {value}"))
            })?;
            Some(EntityId::from_str(text).map_err(|error| {
                Fault::invalid_param_msg(format!("`edgeId` 不是合法 ULID: {error}"))
            })?)
        } else {
            None
        };
        let slot_index = if kind.needs_device_slot() {
            read_usize(lane, "slotIndex")?
        } else {
            0
        };
        let param_index = if kind.needs_device_slot() {
            read_usize(lane, "paramIndex")?
        } else {
            0
        };
        let macro_index = if kind.needs_macro_index() {
            read_usize(lane, "macroIndex")?
        } else {
            0
        };
        let controller = if kind.needs_controller() {
            let raw = read_usize(lane, "controller")?;
            // 模型字段是 `u8`：>255 是形状错误在本层拒绝；128..=255 交模型
            // `validate_against` 的既有 0..=127 判定（与 `yeban_edit_automation`
            // 的 `parse_target` 同一分工）。
            if raw > usize::from(u8::MAX) {
                return Err(
                    fault_json!(invalid_param, format!("`controller` 超出 u8 表示范围: {raw}"), "field": "controller", "value": raw),
                );
            }
            u8::try_from(raw).unwrap_or(u8::MAX)
        } else {
            0
        };
        Ok(Self {
            kind,
            edge_id,
            slot_index,
            param_index,
            macro_index,
            controller,
        })
    }

    /// 落到具体音轨身份上，构造模型的 [`AutomationTarget`]。
    ///
    /// `SendGain` 到这里时 `edge_id` 必然已经是 `Some`（[`Self::parse`] 强制），
    /// 因此这里用 `expect` 而不是再造一个不可达的错误分支 —— 但**不**静默
    /// 回退到"某个默认边"（那会把发送增益写到别的通路上）。
    #[must_use]
    pub fn target(self, track_id: EntityId) -> AutomationTarget {
        match self.kind {
            LaneKind::TrackVolume => AutomationTarget::TrackVolume { track_id },
            LaneKind::TrackPan => AutomationTarget::TrackPan { track_id },
            LaneKind::SendGain => AutomationTarget::SendGain {
                track_id,
                edge_id: self
                    .edge_id
                    .expect("`SendGain` 的 `edgeId` 由 `parse` 强制存在"),
            },
            LaneKind::DeviceParam => AutomationTarget::DeviceParam {
                track_id,
                slot_index: self.slot_index,
                param_index: self.param_index,
            },
            LaneKind::Macro => AutomationTarget::Macro {
                track_id,
                macro_index: self.macro_index,
            },
            LaneKind::MidiCc => AutomationTarget::MidiCc {
                track_id,
                controller: self.controller,
                channel: None,
            },
        }
    }
}

/// 一个自动化点的**寻址**（`ops[].point` 的寻址那一半，恰好二选一）。
///
/// 两个变体逐一对应"怎么指名一个点"的两条路：文档里的**时间位置**（`tick`），
/// 或模型自己的**身份**（`pointId`，`yeban_edit_automation` 读侧 `lane.points[].id`
/// 报的就是它）。本形态**不允许两个同给**（见模块头的理由）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointAddress {
    /// 按 `tick` 寻址：**文档里恰好一个**落在该 tick 上的点
    /// （0 个 → `ENTITY_NOT_FOUND`；≥2 个 → 响亮拒绝，绝不挑一个）。
    Tick(u64),
    /// 按**显式身份**寻址（点不存在 → `ENTITY_NOT_FOUND`）。
    Id(EntityId),
}

/// 一次 `setAutomationLane` 的编译结果（目标的分量 + **替换后**的整条泳道，或"取走"）。
///
/// 单列一个类型（而不是在 [`NoteOp`] 里散着放）是为了让"取走"与"改成什么"
/// 在类型上互斥：`change` 一次只可能是其中之一。
#[derive(Clone, Debug, PartialEq)]
pub struct LaneEdit {
    /// 目标的分量（音轨身份由 [`compile`] 补上）。
    pub spec: LaneTargetSpec,
    /// 调用方给出的**属性覆盖**（`None` = 该键缺省 = 保留现值）。
    pub change: LaneChange,
}

/// `setAutomationLane` 真正要改的东西。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LaneChange {
    /// 把泳道替换成给定的属性组合（未给的键保留文档现值）。
    Set(LanePatch),
    /// 把泳道从文档里取走（[`Op::RemoveAutomationLane`]）。
    Remove,
}

/// 泳道属性的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
///
/// 三态刻意不折叠：`domain` 的 `Some(None)`（明写 `null` = 清掉覆盖）与 `None`
/// （缺省 = 保留现值）是两件不同的事。
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LanePatch {
    /// 读开关。
    pub read_enabled: Option<bool>,
    /// 写模式。
    pub write_mode: Option<AutomationWriteMode>,
    /// 取值域覆盖（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub domain: Option<Option<AutomationValueDomain>>,
}

impl LanePatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 替换结果必然等于文档现值，是一次无操作）。
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.read_enabled.is_none() && self.write_mode.is_none() && self.domain.is_none()
    }

    /// 把覆盖施加到一条**基础**泳道上（基础 = 文档现值，或没有泳道时的隐式默认）。
    ///
    /// 返回替换后的整条泳道。`points` **不在**覆盖范围内（采样点是
    /// [`Op::SetAutomationPoint`] 的载荷）：这里原样保留，因此本形态不可能
    /// 顺手丢掉既有采样点。
    #[must_use]
    pub fn apply_to(self, base: &AutomationLane) -> AutomationLane {
        let mut lane = base.clone();
        if let Some(read_enabled) = self.read_enabled {
            lane.read_enabled = read_enabled;
        }
        if let Some(write_mode) = self.write_mode {
            lane.write_mode = write_mode;
        }
        if let Some(domain) = self.domain {
            lane.domain = domain;
        }
        lane
    }
}

/// 一个场景的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
///
/// 三态刻意不折叠（与 [`LanePatch`] 逐条同口径）：`tempo` / `color` 的 `Some(None)`
/// （明写 `null` = 清掉覆盖）与 `None`（缺省 = 保留现值）是两件不同的事。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ScenePatch {
    /// 场景名（`None` = 保留现值）。
    pub name: Option<String>,
    /// 速度覆盖（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub tempo: Option<Option<f64>>,
    /// 界面色标（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub color: Option<Option<String>>,
}

impl ScenePatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 结果必然等于基础，是一次无操作）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.name.is_none() && self.tempo.is_none() && self.color.is_none()
    }

    /// 把覆盖施加到一条**基础**场景上（基础 = 文档现值，或新建时的空形状）。
    ///
    /// 返回替换后的整条场景。`id` **不在**覆盖范围内（它是寻址，由
    /// [`NoteOp::SetScene`] 的 `scene_id` 给出）：这里原样保留，因此本形态不可能
    /// 顺手改掉一个场景的身份。
    #[must_use]
    pub fn apply_to(&self, base: &SceneV3) -> SceneV3 {
        let mut scene = base.clone();
        if let Some(name) = &self.name {
            scene.name.clone_from(name);
        }
        if let Some(tempo) = self.tempo {
            scene.tempo = tempo;
        }
        if let Some(color) = &self.color {
            scene.color.clone_from(color);
        }
        scene
    }
}

/// 一个段落的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
///
/// 三态刻意不折叠（与 [`ScenePatch`] **逐条同口径**）：`color` 的 `Some(None)`
/// （明写 `null` = 清掉色标）与 `None`（缺省 = 保留现值）是两件不同的事。
/// `start_tick` / `end_tick` 同形 —— 它们**各自**可分，因此一次合并可以只移动起点。
///
/// ⚠ 区间约束（`end_tick > start_tick`）**不在这里**判：模型 `SectionV3::validate`
/// 是唯一事实源（`ZeroDuration`），它由提案模拟那一步报。本层只负责把四个属性
/// **如实合并**到基础上。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SectionPatch {
    /// 段落名（`None` = 保留现值）。
    pub name: Option<String>,
    /// 起始 tick（外层 `Option` = 调用方提没提；内层恒为 `Some` ⇒ 非空字段）。
    pub start_tick: Option<u64>,
    /// 结束 tick（同上）。
    pub end_tick: Option<u64>,
    /// 界面色标（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub color: Option<Option<String>>,
}

impl SectionPatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 结果必然等于基础，是一次无操作）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.start_tick.is_none()
            && self.end_tick.is_none()
            && self.color.is_none()
    }

    /// 把覆盖施加到一条**基础**段落上（基础 = 文档现值，或新建时的空形状）。
    ///
    /// 返回替换后的整条段落。`id` **不在**覆盖范围内（它是寻址，由
    /// [`NoteOp::SetSection`] 的 `section_id` 给出）：这里原样保留，因此本形态不可能
    /// 顺手改掉一个段落的身份。
    #[must_use]
    pub fn apply_to(&self, base: &SectionV3) -> SectionV3 {
        let mut section = base.clone();
        if let Some(name) = &self.name {
            section.name.clone_from(name);
        }
        if let Some(start) = self.start_tick {
            section.start_tick = start;
        }
        if let Some(end) = self.end_tick {
            section.end_tick = end;
        }
        if let Some(color) = &self.color {
            section.color.clone_from(color);
        }
        section
    }
}

/// 一个音符编辑操作。
#[derive(Clone, Debug, PartialEq)]
pub enum NoteOp {
    /// 插入音符。
    Add {
        /// 完整音符。
        note: Box<MidiNote>,
    },
    /// **一次插入一个和弦**（T-FIX-831：批量加音原语）。
    ///
    /// 同组音符**共享起点**：解析期逐条核对 `start_tick`，不齐 ⇒
    /// `INVALID_PARAMETER_RANGE`（`reason = "chordStartTickMismatch"`，
    /// `data` 点名 `opIndex` / `noteIndex` / 期望与实际起点）。
    /// [`compile`] 在**同一批**里把它展开成 N 条 `Op::AddNote`
    /// （N = 组内音符数），与 `add` 同一条撤销语义、同一批撤销。
    ///
    /// ⚠ **不是一个新的 `Op` 变体**：模型层早就有 `Op::AddNote`，缺的只是
    /// "一次写多音"这个**批量粒度** ⇒ 展开通道与整片段形态共用
    /// [`expand_clip_level_op`]，⛔ 第二份语义。
    AddChord {
        /// 同组音符（起点必须相同，见上）。
        notes: Vec<MidiNote>,
    },
    /// **一次插入一批音符**（T-FIX-831：批量加音原语）。
    ///
    /// 各音起点独立（旋律批量录入）；与 [`Self::AddChord`] 同一条展开通道，
    /// 只是**不**做"同组起点相同"那条校验。空数组 ⇒ 解析期响亮拒绝
    /// （`reason = "emptyNoteBatch"`）。
    AddNotes {
        /// 本批音符（起点各自独立）。
        notes: Vec<MidiNote>,
    },
    /// 删除音符。
    Delete {
        /// 音符身份。
        note_id: EntityId,
        /// ⭐ 第五份报告 B-4：操作自带的目标片段（可选）。
        ///
        /// 给了 ⇒ 本条不读工具顶层 `clipId`（顶层降为同批其它形态的缺省）；
        /// 没给 ⇒ 沿旧口径读顶层 `clipId`。寻址纪律与逐条 `trackId` 同族：
        /// 自带优先，顶层只是缺省。
        clip_id: Option<EntityId>,
    },
    /// 平移音符。
    Move {
        /// 音符身份。
        note_id: EntityId,
        /// tick 增量。
        delta_tick: i64,
        /// 半音增量。
        delta_pitch: i8,
    },
    /// **整片段移调**（[`ADR-0034`]）：把**顶层 `clipId` 那条 MIDI 片段里的每一个音符**
    /// 沿音高平移 `delta_pitch` 个半音（`delta_tick` 恒 `0`）。
    ///
    /// ⭐ **它不是一个新的 `Op` 变体**：模型层早就有 `Op::MoveNote`，缺的只是"整片段"
    /// 这个**寻址粒度** ⇒ [`compile`] 在**同一批**里把它展开成 N 条 `Op::MoveNote`
    /// （N = 该片段的音符数），逐条走与 `move` **完全相同**的越界算式与撤销语义。
    /// 因此：一次调用 = 一个批 = **一步撤销**；任一条越界 ⇒ **整批响亮拒绝**
    /// （`OUT_OF_RANGE`，⛔ 部分应用）。
    ///
    /// ⚠ **半音级（chromatic）_only**：⛔ 读谱调、⛔ 读 `key_signature` —— in-scale
    /// 转调是 `ADR-0034` D4 的**待人类裁决**项，本层不发明答案。
    /// ⚠ **空片段合法**：音符数 0 ⇒ 展开成空批 ⇒ `appliedOps: 0`（不是错误）。
    TransposeClip {
        /// 半音增量（`i8` 全值域；幅度上界就是类型本身，⛔ 另设常量）。
        delta_pitch: i8,
    },
    /// **整片段量化**：把顶层 `clipId` 片段里每个音符的起点吸到最近的
    /// `grid_ticks` 网格（`strength_permille` < 1000 时按比例靠近）。
    ///
    /// 与 [`Self::TransposeClip`] 同一先例：⛔ 不是新 `Op` 变体，[`compile`]
    /// 在**同一批**里展开成每音符至多两条 `Op`（起点变了 ⇒ `Op::SetNoteTiming`；
    /// 微时值按同一强度缩放后变了 ⇒ `Op::SetNoteExpression`，只改微时值），一步撤销。
    /// T-FIX-675：量化之前只动起点、不碰微时值 —— 人性化写入的微时值在量化后
    /// 仍生效；100% 强度时微时值清为 `None`，其余强度按比例缩放（算式见
    /// `yeban_model::clip_ops::quantize_micro_timing`，与宿主同一份）。
    QuantizeClip {
        /// 网格时值（tick，非零）。
        grid_ticks: u64,
        /// 量化强度千分比 `0..=1000`（`1000` = 完全贴格）。
        strength_permille: u16,
    },
    /// **整片段倒影**：每个音符的音高绕轴镜像（`p → 2·axis − p`）。
    ///
    /// `Op::MoveNote` 的 `delta_pitch` 是 `i8`（±127），倒影差值可到 ±254 ⇒
    /// **不能用 `move` 展开**；本形态展开成 per-note 的 `delete` + `add`
    /// 对（克隆 `MidiNote` 改 `pitch`，表现力字段原样保留）。
    InvertClip {
        /// 镜像轴音高 `0..=127`；`None` = 片段音域中点（min+max)/2。
        axis_pitch: Option<u8>,
    },
    /// **整片段逆行**：音符起点在 [minStart, maxEnd] 区间内首尾镜像
    /// （`new_start = max_end − (start + duration − min_start)`），时值不变。
    /// 展开成 N 条 `Op::SetNoteTiming`。
    RetrogradeClip,
    /// **整片段人性化**：对每个音符施加**确定性**微时值与力度抖动
    /// （`splitmix64` 从 `seed` + 轨身份派生有效种子，同（seed，轨）同结果，
    /// ⛔ 不引 RNG 依赖）。展开成 per-note 的 `Op::SetNoteExpression`
    /// （写 `micro_timing_ticks`）与 `Op::ModifyNoteVelocity` 对。
    ///
    /// 模型分两路：`model = "uniform"`（缺省）是旧均匀抖动，
    /// 只换种子派生（旧金向量按测试自带机制重钉，见判据）；
    /// `model = "structured"` 是 v3 结构化抖动（高斯 + AR(2) + HMM + fGn + 阻尼，
    /// 见 [`super::humanize`]）。
    HumanizeClip {
        /// 抖动种子（同（种子，轨）⇒ 同一份抖动）。
        seed: u64,
        /// 微时值抖动幅度（tick，±n；结果裁进 ±240）。
        time_jitter_ticks: u64,
        /// 力度抖动幅度（±n；结果裁进 1..=127）。
        velocity_jitter: u8,
        /// 抖动模型（缺省 `Uniform` = 旧均匀行为）。
        model: HumanizeModel,
        /// 结构化时值高斯 σ（tick；`None` = 幅度 / 3，最小 1；
        /// 仅 `Structured` 用）。
        timing_std_ticks: Option<u64>,
        /// 结构化力度高斯 σ（`None` = 幅度 / 3，最小 1；
        /// 仅 `Structured` 用）。
        velocity_std: Option<u64>,
        /// 自回归系数 α 千分比（0..=950；`None` = 800；
        /// 仅 `Structured` 用）。
        ar_alpha_permille: Option<u16>,
        /// HMM 自留概率 p 千分比（0..=990；`None` = 800；
        /// 仅 `Structured` 用）。
        hmm_stay_permille: Option<u16>,
        /// fGn Hurst 指数 H 千分比（500..=950；`None` = 810；
        /// 仅 `Structured` 用）。
        hurst_permille: Option<u16>,
        /// fGn 混合权重 w 千分比（0..=1000；`None` = 500，0 = 关掉第四层；
        /// 仅 `Structured` 用）。
        fgn_weight_permille: Option<u16>,
    },
    /// **整片段力度塑形**（ROI #2：批量力度 + 和弦声部加权）：
    /// 每个音符按声部/角色映进目标带（舒适区 65–95、重音 >100、幽灵音
    /// 35–50），再按强度内插、加 seed 驱动的带内抖动。
    ///
    /// 纯计算住在 [`yeban_model::clip_ops::shape_velocities`]（与
    /// `humanizeClip` / `quantizeClip` 同一口径：MCP 只做解析与展开包装）；
    /// 展开成 per-note 的 `Op::ModifyNoteVelocity`（力度不变的音符不产 op）。
    VelocityShapeClip {
        /// 塑形种子（同（种子，轨）⇒ 同一份塑形）。
        seed: u64,
        /// 舒适区下限（缺省 65）。
        comfort_min: u8,
        /// 舒适区上限（缺省 95）。
        comfort_max: u8,
        /// 重音下限（缺省 101）。
        accent_min: u8,
        /// 幽灵音下限（缺省 35）。
        ghost_min: u8,
        /// 幽灵音上限（缺省 50）。
        ghost_max: u8,
        /// 施加强度千分比 `0..=1000`（`1000` = 全额）。
        strength_permille: u16,
        /// 带内抖动幅度 ±n（缺省 3；seed 驱动、沿 tick 序阻尼）。
        jitter: u8,
    },
    /// **整片段和弦错开**（ROI #4）：同 `start_tick` 的和弦组内各音按方向
    /// 依次延迟（首音锚定 0，组内严格递增；每和弦实际步长 = 标称 ±25%，
    /// seed 决定）。
    ///
    /// 纯计算住在 [`yeban_model::clip_ops::stagger_micro_offsets`]；
    /// 展开成 per-note 的 `Op::SetNoteExpression`（只写 `micro_timing_ticks`，
    /// 其余表现力字段原样保留；单音组与微时值不变的音符不产 op）。
    ChordStaggerClip {
        /// 错开种子（同（种子，轨）⇒ 同一份错开）。
        seed: u64,
        /// 每步标称错开量（tick，1..=240）。
        stagger_ticks: u64,
        /// 错开方向（缺省 `Up` = 低音先、高音后）。
        direction: StaggerDirection,
        /// 每音附加抖动幅度 ±n tick（缺省 0）。
        jitter_ticks: u64,
    },
    /// **整片段复制**：克隆顶层 `clipId` 的池条目（MIDI 与音频片段均可），
    /// 可选地把新片段摆上 `track_id` 的 `start_tick`。
    ///
    /// 编译成**一条** `Op::Batch`（`AddClip` + 可选 `AddClipPlacement`），
    /// 一步撤销；目标身份缺省时由源身份确定性派生。
    DuplicateClip {
        /// 新片段身份；`None` = `deterministic_id("clip-copy:{src}:{name}")`。
        new_clip_id: Option<EntityId>,
        /// 新片段显示名；`None` = `"{源名} copy"`。
        name: Option<String>,
        /// 目标音轨；`None` = 只进池子不摆放。
        track_id: Option<EntityId>,
        /// 摆放起点 tick；`track_id` 在场时必填。
        start_tick: Option<u64>,
        /// 摆放时值；`None` = 源片段内容跨度（MIDI = max(start+dur)，音频 = 源摆放时值）。
        duration_ticks: Option<u64>,
    },
    /// 修改力度。
    Velocity {
        /// 音符身份。
        note_id: EntityId,
        /// 新力度 `0..=127`。
        velocity: u8,
    },
    /// 设置音符的**时间位置**（起点与时值），不改任何其他字段。
    ///
    /// 载荷只有**新值**：两个旧值由 [`compile`] 从当前文档读 —— 与
    /// [`Self::Delete`] / [`Self::Velocity`] 的撤销载荷同一条纪律（⛔ 不信调用方）。
    /// 模型层 [`Op::SetNoteTiming`] 的前置条件要求旧值**逐字段**对上，因此同一批里
    /// 对同一音符连写两次 `setNoteTiming` 会在模拟阶段被 `CONFLICT` 拒绝
    /// （与连写两次 `velocity` 同口径）。
    SetTiming {
        /// 音符身份。
        note_id: EntityId,
        /// 新起点（tick）。
        start_tick: u64,
        /// 新时值（tick，必须 ≥ 1；`0` 由模型拒绝）。
        duration_ticks: u64,
    },
    /// 设置音符的**三个表现力字段**（[`Op::SetNoteExpression`]）：触发概率 / 连击 /
    /// 微时序。
    ///
    /// ⭐ **本形态补上了什么**：三个字段此前**只在 `add` 的 `note` 对象里**能给一次，
    /// 之后**没有任何通路** ⇒ ⭐ **音符建得出、表情改不了**。改一个概率只能删 + 加，
    /// 而那会换掉音符身份（`MidiNote::triggers` 的确定性哈希只用 `id`）。
    ///
    /// ⚠ **整体替换而不是逐字段**（照 [`Self::SetTransportConfig`]）：三个值**全部必填**，
    /// `null` = 清空 = 模型的 `None`；缺键会被 [`reject_set_note_expression_fields`] 响亮
    /// 拒绝（⛔ 不把"没陈述"静默当成"清空"）。
    ///
    /// 载荷只有**新值**：三个旧值由 [`compile`] 从**当前文档**读（⛔ 不信调用方声明）。
    /// 值域照抄模型（`0.0..=1.0` 且有限 / `1..=16` / `-240..=240`）—— 越界在解析期就报
    /// `OUT_OF_RANGE`（与 `add.note.*` 同一份读数），模型侧再判一次同一区间。
    SetNoteExpression {
        /// 音符身份。
        note_id: EntityId,
        /// 新触发概率（`None` = 清空 = 必然触发）。
        new_probability: Option<f32>,
        /// 新连击次数（`None` = 清空 = 等价于 1）。
        new_ratchet: Option<u8>,
        /// 新微时值偏移（`None` = 清空 = 无偏移）。
        new_micro_timing_ticks: Option<i16>,
    },
    /// 设置音符的**音高形状**（[`Op::SetNotePitchShape`]）：弯音曲线 ＋ 滑音。
    ///
    /// ⭐ **本形态补上了什么**：`pitchBendCurve` / `slide` 此前**只在 `add` 的 `note`
    /// 对象里**能给一次，之后**没有任何通路** ⇒ 改形状只能删 + 加，而那会**换掉音符
    /// 身份**（`MidiNote::triggers` 的确定性哈希只用 `id`）。
    ///
    /// ⚠ **整体替换而不是逐字段**（照 [`Self::SetNoteExpression`] / [`Self::SetTransportConfig`]）：
    /// 两个新值**全部必填**；`slide` 的 `null` = 清空 = 模型的 `None`；弯音的"无"**只有**
    /// 空数组一种拼法（模型的 `pitch_bend_curve` 是 `Vec`，⛔ 不是 `Option`）。
    ///
    /// ⚠ **载荷只带新值**：两个旧值由 [`compile`] 从**当前文档**读（与
    /// [`Self::SetNoteExpression`] 同一条纪律），⛔ 不采信调用方声明。值域照抄模型
    /// （`slide.targetPitch` 0..=127、`slide.durationTicks` ≠ 0、弯音 tick 严格升序
    /// 先于 `cents` ±1200），模型侧再判一次同一份实现。
    SetNotePitchShape {
        /// 音符身份。
        note_id: EntityId,
        /// 新弯音曲线（空 `Vec` = 清空 = 无弯音）。
        new_bend: Vec<(u64, i16)>,
        /// 新滑音（`None` = 清空 = 无滑音）。
        new_slide: Option<SlideConfig>,
    },
    /// 增删改**单个**弯音点（[`Op::SetNotePitchBendPoint`]，ADR-0019）。
    ///
    /// ⭐ **本形态补上了什么**：`setNotePitchShape` 只能整条重写曲线 ⇒ 改一个点要
    /// 重传全部点、删一个点要先读回整条曲线。本形态只描述**这一个** tick。
    ///
    /// ⚠ `cents` 的 `null` = 删除该 tick 的点（缺键 ⛔ 不等于 `null`）；旧值由
    /// [`compile`] 从**当前文档**读（⛔ 不信调用方声明）。
    SetNotePitchBendPoint {
        /// 音符身份。
        note_id: EntityId,
        /// 弯音点所在的 tick（绝对 tick，与 `pitch_bend_curve` 的键同一坐标系）。
        tick: u64,
        /// 新的音分；`None` = 删除该 tick 的点。
        cents: Option<i16>,
    },
    /// 写**静态混音值**（[`Op::SetParam`]）：音轨音量 / 声相，或设备参数。
    ///
    /// 这是本枚举里第一个**音轨级**（而非音符级）的形态：它不读、不写任何音符，
    /// 目标音轨缺省由调用方的顶层 `trackId` 给出，`ops[].trackId` 可**逐条点名**
    /// 另一条音轨（见 [`compile`]）。值域判定在模型层
    /// （[`Op::SetParam`] 的 `apply` → `validate_param_value`）；设备参数的**寻址**
    /// 与**名字白名单**在 [`compile`] 里交给 `yeban_render::inserts::resolve_device_param`。
    SetParam {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`
        /// （旧调用一个字都不变）。给了就必须能在 `project.tracks` 里找到，
        /// 否则 [`compile`] 报 `TRACK_NOT_FOUND`。
        track_id: Option<EntityId>,
        /// 目标（"有静态值"的三个变体）。
        lane: StaticLane,
        /// 目标值；`TrackVolume` 单位 dB（有限值），`TrackPan` ∈ -1.0..=1.0，
        /// `DeviceParam` 由该设备参数的既有值域决定（模型 `SetParam` 不另设范围）。
        value: f32,
    },
    /// 写一个**音轨开关**（[`Op::SetTrackMute`] / [`Op::SetTrackSolo`] /
    /// [`Op::SetTrackPolarity`]）。
    ///
    /// 与 [`Self::SetParam`] 同族（音轨级、目标缺省由顶层 `trackId` 给出，
    /// `ops[].trackId` 可逐条覆盖），
    /// 但载荷是**布尔**：模型把 `mute` / `solo` / `invert_polarity` 从 `SetParam` 里分出去的理由
    /// （`f32` 写不了 `bool`）在工具面这一侧同样成立。撤销载荷 `old_*` 由
    /// [`TrackFlag::read`] 从**当前文档**读，不是调用方声明。
    SetTrackFlag {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 哪个开关。
        flag: TrackFlag,
        /// 目标态。
        value: bool,
    },
    /// 写一条音轨的**延时**（[`Op::SetTrackDelay`]，单位：采样）。
    ///
    /// 手动相位对齐第一层。与 [`Self::SetTrackFlag`] 同族（音轨级、目标缺省由顶层
    /// `trackId` 给出，`ops[].trackId` 可逐条覆盖），但载荷是**二选一的单位**：
    /// `delay_samples`（整数采样）或 `delay_ms`（毫秒数）恰好给一个 ——
    /// 毫秒在 [`compile`] 里用工程采样率换算、四舍五入，采样是唯一精确单位。
    /// 撤销载荷 `old_delay_samples` 由 [`compile`] 从**当前文档**读（`None` 视作 0），
    /// 不是调用方声明。
    SetTrackDelay {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 目标延时（采样；与 `delay_ms` 二选一，恰好一个为 `Some`）。
        delay_samples: Option<i32>,
        /// 目标延时（毫秒；与 `delay_samples` 二选一，恰好一个为 `Some`）。
        delay_ms: Option<f64>,
    },
    /// 写一条音轨的**调律偏移**（[`Op::SetTrackTune`]，单位：音分）。
    ///
    /// B8。与 [`Self::SetTrackDelay`] 同族（音轨级、目标缺省由顶层
    /// `trackId` 给出，`ops[].trackId` 可逐条覆盖），载荷是一个 `f64` 音分值
    /// （必填，有限且在 ±100 内；越界在 [`compile`] 里提前拒，
    /// 与 `SetTrackDelay` / `SetTempo` 的"提前拒"同口径）。
    /// 撤销载荷 `old_tune_cents` 由 [`compile`] 从**当前文档**读（`None` 视作 0.0），
    /// 不是调用方声明。
    SetTrackTune {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 修改前调律偏移（音分；占位，真值由 [`compile`] 从当前文档读）。
        old_tune_cents: f64,
        /// 修改后调律偏移（音分；必填，有限且在 ±100 内）。
        new_tune_cents: f64,
    },
    /// 设置**走带配置**（[`Op::SetTransportConfig`]）。
    ///
    /// 与 [`Self::SetTrackFlag`] 同族（不读不写音符），但载荷是**三个字段的整体**
    /// —— 模型那一条 `Op` 也是整体替换（理由见 `Op::SetTransportConfig` 的文档）。
    /// 撤销载荷 `old_config` 由 [`Self::read_transport`] 从**当前文档**读，
    /// 不是调用方声明。
    ///
    /// ⚠ **目标不是音轨**：本形态不查顶层 `trackId`（与 `removeTrack` 同类，
    /// 见 [`Self::is_track_entity_level`]）。
    /// 设置**速度**（[`Op::SetTempo`]，顶层 `bpm`）。
    ///
    /// 与 [`Self::SetTransportConfig`] / [`Self::SetAuthor`] 同族（**顶层文档字段**、
    /// 不读不写音符），载荷是一个 `f64`。
    ///
    /// ⚠ 模型的两条前置条件：① `new_bpm` **有限且在** `MIN_BPM..=MAX_BPM`
    /// （`20.0..=999.0`，否则 `BpmOutOfRange`）；② 文档现值**逐位**等于 `old_bpm`
    /// （否则 `OpStateMismatch`）。撤销载荷 `old_bpm` 由 [`compile`] 从**当前文档**读
    /// （`project.bpm`），⛔ 不信调用方声明。
    SetTempo {
        /// 修改前的速度（BPM，来自当前文档）。
        old_bpm: f64,
        /// 修改后的速度（BPM）。
        new_bpm: f64,
    },
    /// 设置**作者署名**（[`Op::SetAuthor`]，顶层 `author`）。
    ///
    /// 与 [`Self::SetTransportConfig`] / [`Self::SetTempo`] 同族（顶层文档字段），
    /// 但载荷是 **`String`**（⛔ 不是 `Copy`）。
    ///
    /// ⚠ 模型**只有**一条前置条件：文档现值必须**逐字节**等于 `old_author`
    /// （否则 `OpStateMismatch`）⇒ ⛔ **没有**空串/长度校验 ⇒ 本层也**不发明**它们
    /// （见 [`SET_AUTHOR_AUTHOR_FIELD`] 的文档）。撤销载荷 `old_author` 由 [`compile`]
    /// 从**当前文档**读（`project.author`）。
    SetAuthor {
        /// 修改前的署名（来自当前文档）。
        old_author: String,
        /// 修改后的署名。
        new_author: String,
    },
    /// 设置**作品标题**（[`Op::SetTitle`]，顶层 `title`）。
    ///
    /// 与 [`Self::SetTransportConfig`] / [`Self::SetTempo`] / [`Self::SetAuthor`] 同族
    /// （顶层文档字段），载荷是 **`String`**（⛔ 不是 `Copy`）。
    ///
    /// ⭐ **本形态补上了什么**：`title` 是**必需**的顶层字段，而工具面此前**没有任何
    /// 通路能改它** —— 它只在 `yeban_create_project` 里被写一次
    /// （`domain/project_create.rs:370`）⇒ ⭐ **工程建得出、标题改不了**。
    ///
    /// ⚠ 模型**只有**一条前置条件：文档现值必须**逐字节**等于 `old_title`
    /// （否则 `OpStateMismatch`）⇒ ⛔ **没有**空串/长度校验 ⇒ 本层也**不发明**它们
    /// （见 [`SET_TITLE_TITLE_FIELD`] 的文档）。撤销载荷 `old_title` 由 [`compile`]
    /// 从**当前文档**读（`project.title`）。
    SetTitle {
        /// 修改前的标题（来自当前文档）。
        old_title: String,
        /// 修改后的标题。
        new_title: String,
    },
    /// 整体替换**歌词时间轴**（[`Op::SetLyrics`]，顶层 `lyrics`）。
    ///
    /// 与 [`Self::SetTitle`] 同族（**顶层文档字段**，不读不写音符、不寻址音轨）。
    ///
    /// ⚠ **载荷只有新值**（与 [`Self::SetTitle`] 同口径）：线上没有旧值键 ——
    /// 旧表由 [`compile`] 从**当前文档**读（`project.lyrics`），⛔ 不信调用方声明。
    /// 把旧值写进载荷是**未知键**，由 [`reject_set_lyrics_fields`] 响亮拒绝
    /// （`unknownSetLyricsField`）。
    ///
    /// ⚠ 两种载荷形态**恰好二选一**：`lines`（行数组，解析期直接成表）或
    /// `lrcText`（LRC 文本，**编译期**才走模型 [`yeban_model::lyrics::parse_lrc`]
    /// —— 它需要工程的速度映射与采样率，解析期没有工程在手）。
    /// 新表的值域（空文本 / tick 严格升序）由模型
    /// [`yeban_model::lyrics::validate_lyrics`] 在编译期判，⛔ 本层不复制。
    SetLyrics {
        /// 修改前的歌词时间轴（**占位**：真值由 [`compile`] 从当前文档读）。
        old_lines: Vec<yeban_model::lyrics::LyricLine>,
        /// 修改后的歌词时间轴（`lines` 形态的解析产物；`lrcText` 形态为空，
        /// 真值由 [`compile`] 解析 `lrc_text` 得到）。
        new_lines: Vec<yeban_model::lyrics::LyricLine>,
        /// `lrcText` 形态的原文（`lines` 形态为 `None`）。
        lrc_text: Option<String>,
    },
    /// 设置**工程拍号**（[`Op::SetTimeSignature`]，顶层 `time_signature`）。
    ///
    /// 与 [`Self::SetTransportConfig`] / [`Self::SetTempo`] / [`Self::SetAuthor`] /
    /// [`Self::SetTitle`] 同族（**顶层文档字段**，不读不写音符、不寻址音轨）。
    ///
    /// ⭐ **本形态补上了什么**：`time_signature` 是模型层一等字段（`validate()` 真的判它，
    /// 引擎的节拍器 / 小节长度 / SMF 元事件都消费它），而工具面此前**唯一的写点**是
    /// `yeban_open_project` 的 `create:true` 实参 `timeSignature` ⇒ ⭐ **工程建得出、
    /// 拍号改不了**。本形态把同一个词接到 `yeban_edit_notes` 上。
    ///
    /// ⚠ **载荷只有新值**（与 [`Self::SetTempo`] / [`Self::SetTitle`] 同口径）：
    /// 线上**没有** `oldTimeSignature` 键 —— 旧值由 [`compile`] 从**当前文档**读
    /// （`project.time_signature`），⛔ 不信调用方声明。把旧值写进载荷是**未知键**，
    /// 由 [`reject_set_time_signature_fields`] 响亮拒绝。
    ///
    /// ⚠ **值域不在本层**：形状（`"N/D"` 文本或 `{numerator, denominator}` 对象）由
    /// [`parse_time_signature`] 判，取值由它
    /// 内部调用的模型 [`TimeSignature::validate`] 判 ⇒ ⛔ 本层不复制那张值域表
    /// （它只引用校验器，不重述分子/分母的合法集合）。
    SetTimeSignature {
        /// 修改前的拍号（来自当前文档）。
        old_time_signature: TimeSignature,
        /// 修改后的拍号（已过模型校验器）。
        new_time_signature: TimeSignature,
    },
    /// 设置**工程调号**（[`Op::SetKeySignature`]，顶层 `key_signature`）。
    ///
    /// 与 [`Self::SetTransportConfig`] / [`Self::SetTempo`] / [`Self::SetAuthor`] /
    /// [`Self::SetTitle`] / [`Self::SetTimeSignature`] 同族（**顶层文档字段**，不读不写音符、不寻址音轨）。
    ///
    /// 载荷只有新值：旧值由 [`compile`] 从当前文档读（`project.key_signature`），⛔ 不信调用方声明。
    /// 把旧值写进载荷是**未知键**，由 [`reject_set_key_signature_fields`] 响亮拒绝。
    SetKeySignature {
        /// 修改前的调号（来自当前文档）。
        old_key_signature: Option<KeySignature>,
        /// 修改后的调号（由 [`KeySignature::validate`] 判决，`None` 为清空）。
        new_key_signature: Option<KeySignature>,
    },
    /// 新增 / 修改 / 删除一个**速度映射点**（[`Op::SetTempoPoint`]，顶层 `tempo_map`）。
    ///
    /// 与 [`Self::SetTempo`] 同族（**顶层文档字段**、不读不写音符、不寻址音轨），
    /// 但目标是 `tempo_map` 里 `tick >= 1` 的一个映射点：
    /// `new_bpm: Some` = 新增 / 修改，`new_bpm: None`（载荷 `bpm: null`）= **删除**该点。
    ///
    /// ⚠ **tick 0 不在本形态**：tick 0 的时间点就是工程速度本身，由 [`Self::SetTempo`]
    /// 写（模型对 `tempo_map[0]` 报 `TempoMapZeroTick`）⇒ 本层在**解析期**响亮拒绝
    /// `tick == 0`（`tempoMapZeroTick`）。
    /// ⚠ 撤销载荷 `old_bpm` 是**占位**：真值由 [`compile`] 从**当前文档**读
    /// （`project.tempo_map.get(&tick)`），⛔ 不信调用方声明。
    SetTempoPoint {
        /// 映射点所在 tick（必须 ≥ 1）。
        tick: u64,
        /// 修改前的速度（**占位**：真值由 [`compile`] 从当前文档读）。
        old_bpm: Option<f64>,
        /// 修改后的速度（`None` = 删除该映射点）。
        new_bpm: Option<f64>,
    },
    /// 新增 / 修改 / 删除一个**拍号映射点**（[`Op::SetTimeSignaturePoint`]，顶层
    /// `time_signature_map`）。
    ///
    /// 与 [`Self::SetTempoPoint`] 同族（顶层文档字段的映射点、不读不写音符、不寻址音轨）：
    /// `new_time_signature: Some` = 新增 / 修改，`None`（载荷 `timeSignature: null`）=
    /// **删除**该映射点。⚠ tick 0 的拍号是**工程拍号**本身，由 [`Self::SetTimeSignature`] 写。
    /// ⚠ 撤销载荷 `old_time_signature` 是**占位**：真值由 [`compile`] 从**当前文档**读
    /// （`project.time_signature_map.get(&tick)`），⛔ 不信调用方声明。
    SetTimeSignaturePoint {
        /// 映射点所在 tick（必须 ≥ 1）。
        tick: u64,
        /// 修改前的拍号（**占位**：真值由 [`compile`] 从当前文档读）。
        old_time_signature: Option<TimeSignature>,
        /// 修改后的拍号（`None` = 删除该映射点）。
        new_time_signature: Option<TimeSignature>,
    },
    /// 设置**音轨名字**（[`Op::SetTrackName`]，寻址到一条音轨）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前工具面**只有 [建轨][Self::AddTrack] 时能给名字**
    /// ⇒ 改名只能"删轨 + 重建"，而那会**换掉 `track_id`** 并连带丢掉设备链 / 自动化 /
    /// 路由边。⚠ `name` 是**纯展示注记**（身份是 `track_id`）⇒ 改它不影响任何不变式。
    ///
    /// ⚠ 模型**只有**一条前置条件：文档现值必须**逐字节**等于 `old_name` ⇒ ⛔ 本层
    /// **不发明**空串/长度校验（见 [`SET_TRACK_NAME_NAME_FIELD`] 的文档）。
    /// 撤销载荷 `old_name` 由 [`compile`] 从**当前文档**读（`project.track(...)?.name`）。
    SetTrackName {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的名字（来自当前文档）。
        old_name: String,
        /// 修改后的名字。
        new_name: String,
    },
    /// 设置**走带配置**（[`Op::SetTransportConfig`]）。
    ///
    /// 与 [`Self::SetTrackFlag`] 同族（不读不写音符），但载荷是**三个字段的整体**
    /// —— 模型那一条 `Op` 也是整体替换（理由见 `Op::SetTransportConfig` 的文档）。
    /// 撤销载荷 `old_config` 由 [`Self::read_transport`] 从**当前文档**读，
    /// 不是调用方声明。
    ///
    /// 设置**片段池条目的显示名**（[`Op::SetClipName`]，寻址到一个 `clip_id`）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 `ClipPoolEntry::name` **没有**任何字段级通路
    /// ⇒ 改名只能"删 + 加"，⭐ 而模型 [`Op::RemoveClip`] 还要求**没有任何摆放引用它**
    /// ⇒ 调用方得先把该片段的每一处摆放拆掉、改完名再摆回去。
    ///
    /// ⚠ **为何安全**：⭐ 身份是 `ClipPoolEntry::id`（即 `clip_pool` 的**键**）⇒ 改 `name`
    /// **不动键**、⛔ 不让任何摆放悬空。撤销载荷 `old_name` 由 [`compile`] 从**当前文档**读
    /// （`project.clip_pool[clip_id].name`）⇒ ⛔ 不信调用方声明。⭐ 与 [`Self::SetTrackName`]
    /// 同口径：模型**只有**"陈旧载荷"一条校验 ⇒ ⛔ 本层不发明非空/长度校验。
    SetClipName {
        /// 目标片段身份。
        clip_id: EntityId,
        /// 修改前的显示名（来自当前文档）。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// 设置**音频片段增益**（[`Op::SetClipGain`]，寻址到一个 `clip_id`）。
    ///
    /// ⭐ **本形态补上了什么**：`ClipContent::Audio::gain_db` 此前**只在创建时**由
    /// `yeban_import_audio` 的 `gainDb` 写一次（`domain/import_audio.rs:396` / `:501`）
    /// ⇒ ⭐ **音频片段建得出、增益改不了**。改增益只能删片段 + 重新导入，而那会换掉
    /// `clip_id`、并让每一处摆放悬空。
    ///
    /// ⚠ **内容类型门是硬前置，不是礼貌**：`old_gain_db` 必须从**当前文档**读，而
    /// MIDI 片段**没有**这个字段 ⇒ 目标必须是 [`ClipContent::Audio`]，否则
    /// [`compile`] 在构造 `Op` **之前**就响亮拒绝（模型侧同一道门报
    /// `ClipContentKindMismatch`）。⛔ 不 panic、⛔ 不静默当作 0 dB。
    ///
    /// ⚠ **值域照抄现状**：模型只查有限性（`clip.audio.gain_db`），**没有** dB 范围
    /// ⇒ 本层也⛔ 不发明；非有限由 `read_number` 在**收窄到 `f32` 之后**拒
    /// （`nonFiniteValue`）。撤销载荷 `old_gain_db` 由 [`compile`] 从当前文档读。
    SetClipGain {
        /// 目标片段身份。
        clip_id: EntityId,
        /// 修改前的增益 (dB，来自当前文档)。
        old_gain_db: f32,
        /// 修改后的增益 (dB)。
        new_gain_db: f32,
    },
    /// 设置摆放**长度**（[`Op::SetClipPlacementDuration`]，寻址到一条音轨上的一个摆放）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 `ClipPlacement::duration_ticks` **只在创建时**能给
    /// ⇒ ⭐ **创建之后改不了长度**（修剪/拉伸都做不了）；⭐ `move` 形态**只写 `startTick`**。
    /// ⚠ ⭐ **与 `loopConfig` 的关系（已核实）**：⭐ **校验层解耦**（`loopConfig` 用自己的
    /// 摆放相对 tick 区间、⛔ 无"必须与长度一致"的校验）⇒ ⭐ 本形态⛔ 不动 `loopConfig`；
    /// ⚠ 但渲染器 `#241` 之后**真的展开**循环：`N = ceil((duration_ticks - start) / (end - start))`
    /// ⇒ ⭐ 改长度会改变重复遍数（⭐ 那是**长度本来就该决定的量**；区间落到新末端之外时
    /// 按"不重复"播放 —— 见 `yeban_model::ClipPlacement::loop_repeat`）。
    /// ⚠ **值域**：⭐ **必须 ≥ 1**（⭐ `0` 由模型 `ZeroDuration` 响亮拒绝）。
    /// ⚠ **为何完全可逆**：⭐ 长度只是**播放窗口**；⭐ 音符住在片段内容里，⭐ 引擎的裁剪发生在
    /// **快照构建期**、⛔ 不是在应用时截断 ⇒ ⭐ **改短再改长⛔ 不丢音符**。
    /// 撤销载荷 `old_duration_ticks` 由 [`compile`] 从**当前文档**读 ⇒ ⛔ 不信调用方。
    /// ⛔ 不碰 `clipId` / `startTick` / `muted` / `loopConfig`。
    SetClipPlacementDuration {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的长度（tick，来自当前文档）。
        old_duration_ticks: u64,
        /// 修改后的长度（tick，必须 ≥ 1）。
        new_duration_ticks: u64,
    },
    /// 设置一条摆放的**偏移**（[`Op::SetClipPlacementOffset`]，单位：采样）。
    ///
    /// 手动相位对齐第一层。与 [`Self::SetClipPlacementDuration`] 同族（寻址一条摆放，
    /// 只写一个采样字段），但改的是**采样粒度的平移量**、不是 tick 粒度的长度：
    /// 偏移在 tick→帧换算之后加，不动 `start_tick`、不动循环展开。
    /// ⚠ **值域**：±[`yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES`]
    /// （越界由模型 `ClipOffsetOutOfRange` 拒绝）。
    /// 撤销载荷 `old_offset_samples` 由 [`compile`] 从**当前文档**读（`None` 视作 0）
    /// ⇒ ⛔ 不信调用方。⛔ 不碰 `id` / `clip_id` / `start_tick` / `duration_ticks` /
    /// `muted` / `loop_config`。
    SetClipPlacementOffset {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的偏移（采样，来自当前文档；`None` 视作 0）。
        old_offset_samples: i32,
        /// 修改后的偏移（采样，必须在
        /// ±[`yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES`] 内）。
        new_offset_samples: i32,
    },
    /// **整体替换**一条摆放的淡入/淡出（[`Op::SetClipPlacementFade`]）。
    ///
    /// 补上的是“摆放建好之后改不了 fade”：`add` 能在创建时给，`move` 只写起点，
    /// `setClipPlacementDuration` 只写长度 ⇒ 微调 comp 接缝只能 `remove` + `add`，
    /// 那会换掉摆放身份、断掉选区与自动化引用。
    ///
    /// ⚠ **两个新值都必填**（`null` = 该端不淡）：本形态是整体替换，⛔ 不是逐字段合并。
    /// 旧值由 [`compile`] 从当前文档读，⛔ 不接受调用方声明。
    /// ⚠ **只适用于音频片段**：MIDI / 乐器片段的渲染路径不读 fade，给了就响亮拒绝。
    /// ⚠ 值域沿用 [`ClipPlacement::validate`]：`Some(0)` 非法，且
    /// `fade_in + fade_out <= duration_ticks`。
    SetClipPlacementFade {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的淡入（来自当前文档；`None` = 不淡入）。
        old_fade_in_ticks: Option<u64>,
        /// 修改前的淡出（来自当前文档；`None` = 不淡出）。
        old_fade_out_ticks: Option<u64>,
        /// 修改后的淡入（`None` = 不淡入）。
        new_fade_in_ticks: Option<u64>,
        /// 修改后的淡出（`None` = 不淡出）。
        new_fade_out_ticks: Option<u64>,
    },
    /// 设置**音轨色标**（[`Op::SetTrackColor`]，寻址到一条音轨）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 `TrackV3::color` **只能在建轨时给**
    /// （`addTrack` 的载荷）⇒ ⭐ 改色标只能删轨重建（⭐ 会换掉 `trackId`、丢掉设备/自动化/路由）。
    /// ⚠ ⭐ **`section` 与 `scene` 的色标 **已有通路****（⭐ 走它们各自的 patch）⇒
    /// ⭐ **只有音轨这一个是缺口**，⛔ 故本单只加这一个形态（⭐ ⛔ 不给另两个加重复通路）。
    ///
    /// ⚠ **`color` 必填**：⭐ `null` = **清除**（回退品牌分支 `#2C3A63`）、⭐ 非空字符串 = 设值
    /// ⇒ ⭐ **缺键 ⛔ 不等于清除**（⭐ 本形态是**单字段设值**、⛔ 不是合并式 patch）。
    /// ⚠ **为何安全**：色标是**纯展示注记**、身份是 `trackId`；⭐ `None` 是**一等状态**。
    /// 撤销载荷 `old_color` 由 [`compile`] 从**当前文档**读（`project.tracks[trackId].color`）
    /// ⇒ ⛔ 不信调用方。⛔ 不碰 `id` / `name` / `kind` / 集合 / 混音标量。
    SetTrackColor {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的色标（来自当前文档；`None` = 未设色；投影时回退品牌分支 `#2C3A63`）。
        old_color: Option<String>,
        /// 修改后的色标（`None` = 清除；回退品牌分支 `#2C3A63`）。
        new_color: Option<String>,
    },
    /// 给一条音轨**绑定采样器**（[`Op::SetTrackSampler`]，寻址到一条音轨）。
    ///
    /// ⭐ **本形态补上了什么**（`#221`，验收 `#220` 的缺陷 ①）：⭐ 在它之前
    /// `TrackV3::sampler` 在**工具面完全不可达** —— 模型里 `Op::SetTrackSampler` 早就
    /// 存在（`#76` / `crates/yeban-model/src/ops.rs`），`yeban-app` 侧也有构造先例
    /// （`bridge.rs` 的 `instrument_install_ops_on` ＋ `#210` 的 `--track-sampler`），
    /// 但 22 个工具 / 36 个 kind 里**一个 `sampler` 字段都没有** ⇒ 唯一能"设采样器"的
    /// 办法是删轨重建（会换掉 `EntityId`，连带丢掉设备链 / 自动化 / 路由边）。
    ///
    /// ⚠ **载荷是路径字符串 + 可空**：⭐ `null` = **解绑**（回"这条轨不用采样器"）；
    /// ⭐ **缺键 ⛔ 不等于解绑**（单字段设值、⛔ 不是合并式 patch）。
    /// ⚠ 本层⛔ **不发明路径语义**（不查存在性 / 不查扩展名 / 不规范化）—— 与
    /// [`SamplerBinding`] 的字段文档同口径；"这个路径读不到"由**渲染**响亮拒绝。
    /// 撤销载荷 `old_sampler` 由 [`compile`] 从**当前文档**读 ⇒ ⛔ 不信调用方。
    /// ⛔ 不碰 `id` / `name` / `kind` / `color` / `devices` / 混音标量 / 其它轨。
    SetTrackSampler {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的绑定（来自当前文档；`None` = 该轨本来不用采样器）。
        old_sampler: Option<SamplerBinding>,
        /// 修改后的绑定（`None` = 解绑）。
        new_sampler: Option<SamplerBinding>,
    },
    /// 切换**摆放静音**（[`Op::SetClipPlacementMuted`]，寻址到一条音轨上的一个摆放）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 `ClipPlacement::muted` **只在创建时**能给
    /// （`add` 形态的 `placement` 对象带它）⇒ ⭐ **创建之后改不了静音**；⭐ 而重建摆放会
    /// **换掉摆放身份**。⚠ `move` 形态**只写 `startTick`**。
    ///
    /// ⚠ **寻址用 `trackId` + `placementId`（两个身份）**：⭐ 摆放住在音轨里；⚠ 但本条
    /// **不必防下标移位** —— ⭐ `TrackV3::clips` 是 `BTreeMap`（键 = 摆放身份，稳定），
    /// ⭐ 与 `devices`（`Vec`）那处**不同**。
    /// ⚠ **为何安全（可逆）**：静音是布尔开关 ⇒ 切回去即复原；⚠ **但有行为重量** ——
    /// 四处下游按它**不发声/不导出**（引擎快照、`als`、`logic`、离线渲染）。
    /// ⛔ 不碰 `clipId` / `startTick` / `durationTicks` / `loopConfig`（⭐ 后两个是
    /// **有意不做**：改长度与"静音"不同类、`loopConfig` 是结构体要另议）。
    /// 撤销载荷 `old_muted` 由 [`compile`] 从**当前文档**读 ⇒ ⛔ 不信调用方。
    SetClipPlacementMuted {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的静音状态（来自当前文档）。
        old_muted: bool,
        /// 修改后的静音状态。
        new_muted: bool,
    },
    /// **整体替换**一条摆放的循环配置（[`Op::SetClipPlacementLoop`]，`#336`）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 [`ClipPlacement::loop_config`] **只在创建时**
    /// 能给（`placement` 的 `add` 形态带 `loopEnabled` / `loopStartTick` /
    /// `loopEndTick`）⇒ ⭐ **创建之后改不了循环**；⭐ 改一个已有摆放的循环此前只能
    /// "`placement.kind: "remove"` + 新的 `add`"，⭐ 而那会**换掉摆放身份**。
    /// `setClipPlacementDuration` 只写长度（文档逐字登记了它**有意**不碰
    /// `loop_config`），本形态就是那处"另议"。
    ///
    /// ⚠ **载荷只带新值**（三项全部必填）：⛔ 没有 `oldLoopConfig` / `oldEnabled` /
    /// 任何旧值键 —— 旧值由 [`compile`] 从**当前文档**读（与 `setNoteExpression` /
    /// `setNotePitchShape` 同一条纪律，见 `#334`）。⭐ 整体替换、⛔ 不是逐字段合并。
    ///
    /// ⚠ **合法性口径镜像 `add`**：模型侧调用的是 [`Op::AddClipPlacement`] 所调用的
    /// **同一个** [`LoopConfig::validate`] ⇒ ⛔ 本层不另立"什么是一个合法循环"，
    /// 也⛔ 不规范化任何值。`enabled == false` / `end_tick >= duration_ticks` 等
    /// 退化形态原样写进文档，由唯一一份展开语义（`ClipPlacement::loop_repeat`）
    /// 按"恰好一遍"处理。
    /// ⛔ 不碰 `clipId` / `startTick` / `durationTicks` / `muted`。
    SetClipPlacementLoop {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的**整份**循环配置（来自当前文档）。
        old_loop_config: LoopConfig,
        /// 修改后的**整份**循环配置（整体替换）。
        new_loop_config: LoopConfig,
    },
    /// 切换**设备旁通**（[`Op::SetDeviceBypassed`]，寻址到一条音轨上的一台设备）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 `DeviceDefinition::bypassed` **只能**在
    /// [`Self::InsertDevice`] 时由调用方给值 ⇒ ⭐ 今天**连一次"旁通这台设备"都做不出来**。
    ///
    /// ⚠ **为何安全（可逆）**：⭐ 旁通是**布尔开关** ⇒ 切回去即完全复原。
    /// ⚠ ⭐ **但它有真正的行为重量** —— 字段文档逐字写着「缺了它，一个被旁通的设备会被
    /// **静默接回信号链**」；下游确实读它（`yeban-engine` 的延迟汇总**跳过**旁通设备、
    /// `drums` **整体忽略**它们）。⭐ ⚠ **PDC 无需联动**：延迟表是从当前文档推导的**投影**
    /// ⇒ 改完文档后下次推导自然反映新旁通位。
    ///
    /// ⚠ **寻址用 `trackId` + `deviceId` 两个身份、⛔ 不用 `slotIndex`**（`devices` 是 `Vec`）。
    /// ⛔ 不碰 `id` / `name` / `kind` / `params` / `latencySamples`（延迟值照旧保留，
    /// 只是旁通期间不计入相位）。撤销载荷 `old_bypassed` 由 [`compile`] 从**当前文档**读
    /// （按 id 查设备）⇒ ⛔ 不信调用方。⚠ 设备缺失复用既有 `deviceNotFound` 形态。
    SetDeviceBypassed {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的旁通状态（来自当前文档）。
        old_bypassed: bool,
        /// 修改后的旁通状态。
        new_bypassed: bool,
    },
    /// 设置**设备显示名**（[`Op::SetDeviceName`]，寻址到一条音轨上的一台设备）。
    ///
    /// ⭐ **本形态补上了什么**：⭐ 在它之前 `DeviceDefinition::name` **没有**任何字段级通路
    /// ⇒ 改名只能"删 + 加"，⭐ 而 `TrackV3::devices` 是 `Vec` ⇒ 既有 `insertDevice` /
    /// `removeDevice` 用 `slotIndex` 寻址、增删还会**移位下标**，⭐ 调用方得自己重算。
    ///
    /// ⚠ **寻址用 `trackId` + `deviceId`（两个身份）、⛔ 不用下标** —— 正是为了不受移位影响。
    /// ⚠ **为何安全**：身份是 `DeviceDefinition::id` ⇒ 改 `name` ⛔ 不动身份/下标。
    /// ⛔ 不碰 `kind` / `params` / `latencySamples`，⭐ **也⛔ 不碰 `bypassed`** ——
    /// ⚠ **那是有意不做的**（它是**行为开关**，与 `soloSafe` 同类，⛔ 不属于"显示名"这一票）。
    /// 撤销载荷 `old_name` 由 [`compile`] 从**当前文档**读（按 id 查设备）⇒ ⛔ 不信调用方。
    /// ⚠ 设备缺失复用既有 `deviceNotFound` 形态（与 [`Self::RemoveDevice`] 同一条）。
    SetDeviceName {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的显示名（来自当前文档）。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// ⚠ **目标不是音轨**：本形态不查顶层 `trackId`（与 `removeTrack` 同类，
    /// 见 [`Self::is_track_entity_level`]）。
    SetTransportConfig {
        /// 目标态的三个字段。
        new_config: TransportConfig,
    },
    /// 写一条**自动化泳道自己的属性**（[`Op::SetAutomationLane`] /
    /// [`Op::RemoveAutomationLane`]）。
    ///
    /// 与 [`Self::SetParam`] / [`Self::SetTrackFlag`] 同族（音轨级、不读不写音符），
    /// 但目标不是整条音轨而是一条**泳道**，载荷也不是一个标量。目标与载荷都由
    /// [`LaneEdit`] 承载（自包含的 `lane` 对象）。
    SetLane {
        /// 目标与属性覆盖（或"取走"）。
        edit: LaneEdit,
    },
    /// 取走**一个自动化点**（[`Op::RemoveAutomationPoint`]）。
    ///
    /// 与 [`Self::SetLane`] 同族（音轨级、目标是一条泳道），但改的不是泳道自己的
    /// 属性而是**泳道里的一个点**：写侧只有 [`Op::SetAutomationPoint`]（同一
    /// `(目标, tick)` 是更新）⇒ 没有本形态，工具面写进去的点就**取不走**。
    RemovePoint {
        /// 目标的分量（音轨身份由 [`compile`] 补上）。
        spec: LaneTargetSpec,
        /// 要取走的那一个点（文档上的 `tick` 或点的显式身份，恰好一个）。
        address: PointAddress,
    },
    /// 取走**一个片段池条目**（[`Op::RemoveClip`]）。
    ///
    /// 这是本枚举里唯一的**池级**形态：它不读不写任何音符，也不碰任何摆放，目标就是
    /// 工具**顶层**的 `clipId`（与 [`Self::Add`] 之外的形态不同，它连音轨都不需要）。
    /// 载荷是**空**的：撤销载荷 `previous_clip` 由 [`compile`] 从**当前文档**读。
    ///
    /// 与 [`Self::Add`] 的镜像关系：`create: true` 走的是另一条入口（整批折成一条
    /// `Op::AddClip`），而"把池里那条材料取走"此前**没有任何形态**能表达。
    RemoveClip,
    /// 写一条**路由边**的静态增益（[`Op::SetRoutingGain`]）。
    ///
    /// 这是本枚举里唯一的**路由级**形态：它不读不写任何音符，也不碰音轨与片段，
    /// 目标由**自带的** `edgeId` 给出（顶层 `trackId` / `clipId` 与本形态无关）。
    ///
    /// 载荷是 `Option<f32>` 的**字面**形态（[`Option`] 这一层不可省）：
    /// `None` = **单位增益**，`Some(0.0)` = 0 dB —— 模型明文要求两者可区分，
    /// 因此撤销载荷 `old_gain_db` 由 [`compile`] 从**当前文档**读**原样**的
    /// `Option<f32>`（**不走**会把 `None` 折算成 `0.0` 的静态值入口）。
    SetRoutingGain {
        /// 路由边身份（本形态自带寻址）。
        edge_id: EntityId,
        /// 目标增益（dB）；`None` = 单位增益。
        gain_db: Option<f32>,
    },
    /// 断开**一条路由边**（[`Op::DisconnectRouting`]，即把这条边从
    /// `routing_graph.edges` 取走）。
    ///
    /// 与 [`Self::SetRoutingGain`] **同族**（路由级、目标由自带的 `edgeId` 给出、
    /// 与顶层 `trackId` / `clipId` 无关），但取走的不是边上的一个值而是**边本身**：
    /// 写侧只有 [`Op::ConnectRouting`]（本工具面只在 `yeban_propose_section` 的建批里
    /// 构造它）⇒ 没有本形态，工具面**造得出**的边**取不走**（`yeban_query_project`
    /// 的实体索引与 `routing_graph` 字段却一直在报它们的身份）。
    ///
    /// 载荷是**空**的：撤销载荷 `previous_edge` 由 [`compile`] 从**当前文档**读
    /// （模型的前置条件要求它逐字段等于文档现值，因此本层不采信调用方声明的旧状态）。
    /// 断开一条边**不会**动 `routing_graph.nodes`：模型 `YebanProjectV1::validate`
    /// 只要求主总线出现在 `nodes` 里（那条要求与本形态无关），而
    /// `RemoveRoutingNode` 有"没有任何边引用它"的前置条件 —— 想取走节点必须先断开
    /// 引用它的每一条边，两步各自成一次可审查的调用。
    DisconnectRouting {
        /// 路由边身份（本形态自带寻址）。
        edge_id: EntityId,
    },
    /// 新增**一条音轨**（[`Op::AddTrack`]，即把这条音轨加进 `project.tracks`）。
    ///
    /// ⚠ **本形态是"造音轨"的那一半**：此前工具面**删得到**音轨
    /// （[`Self::RemoveTrack`]）却 ⛔ **加不到** —— 加音轨只在 `yeban_create_project`
    /// 的建批与 `yeban_propose_section` 的配器骨架里发生 ⇒ 一个**已存在的**工程
    /// 无法被**逐步**扩展。本形态把那条通路补成"同一件事两种粒度"。
    ///
    /// ⚠⭐ **四个集合（`devices`/`macros`/`automation_lanes`/`clips`）与
    /// `folder_id`/`color` 以及五个混音标量都**不在**载荷里** —— 那是**决定**，
    /// ⛔ 不是疏漏：`ADR-0001 D43` 的必需性立法理由是"**缺键 = 静默清空既有内容**"，
    /// 而**创建**时没有内容可清 ⇒ 本层用**空形状**
    /// （`TrackV3 { id, name, kind, ..TrackV3::default() }`），与
    /// `project_create.rs:381` 和 `setScene` 的 create 分支**同一口径**。判据
    /// `add_track_lands_an_empty_track_and_leaves_the_mix_alone` 钉住这一点。
    ///
    /// 模型的前置条件是"音轨自校验通过 + `id` 不重复"：`compile` 提前报"这个身份
    /// 已经在 `tracks` 里"（`projectAlreadyExists`），与 [`Self::RemoveTrack`] 提前报
    /// `trackNotFound` 同一条口径。
    /// ⭐ **接线口径（2026-11-14 行为变更，推翻本变体此前的文档决定）**：模型
    /// `Op::AddTrack` 本身只 `insert_track`（**不改模型**：改它会让其逆操作
    /// `RemoveTrack` 留下孤儿节点）；但本形态的**编译**展开为一个批次
    /// ［`AddTrack`, `AddRoutingNode`, `ConnectRouting`(→ 主总线)］⇒ 经本形态
    /// 新建的轨**直接进路由图、直接可渲染**。此前"只建轨不接线"的口径让
    /// 未入图轨在母带里完全静默且无告警（实测报告 P0-①），故推翻。
    /// 边 kind 按轨 kind 分派（`Midi`/`Audio` ⇒ `TrackToBus`，`AuxReturn` ⇒
    /// `BusToMaster`，`Master` 不接线）；节点/边已存在时不重复发。
    /// ⚠ 因此 `addTrack` 之后**不要**再显式补 `addRoutingNode`：会撞
    /// `routingNodeAlreadyExists` 的响亮拒绝（预期行为）。
    ///
    /// ⭐ T-FIX-1731：`ops[].trackId` **可省略**。省略时解析期留占位、编译期按
    /// `(name, trackKind, 批内序号, 冲突递增序号)` 确定性派生；成功回执的
    /// `data.createdTrackIds` 点名实际身份。显式给出
    /// 且已在 `tracks` 里时仍是 `CONFLICT/trackAlreadyExists`（幂等拒绝）。
    AddTrack {
        /// 要新建的音轨（四个集合与两个可选字段已是空形状）。
        track: TrackV3,
        /// T-FIX-1731：`ops[].trackId` 省略时 = 批内序号，编译期据此确定性派生身份；
        /// 显式给了 `trackId` 时 = `None`（逐字保留，重复则响亮 `CONFLICT`）。
        derived_id_from_batch: Option<usize>,
    },
    /// 新建**一个路由节点**（[`Op::AddRoutingNode`]，即把这个身份加进
    /// `routing_graph.nodes`）。
    ///
    /// ⚠ **本形态是造节点的那一半**：此前工具面**造得出**节点的唯一通路是
    /// `yeban_propose_section` 的建批（它构造 `Op::AddRoutingNode`），而
    /// `yeban_edit_notes` 的目录里**没有**对应的 `kind` ⇒ 一张**空白**工程
    /// （还没有任何路由节点）无法被**逐步**搭起来。本形态把那条通路补成"同一件事
    /// 两种粒度"，⛔ 不去掉 propose 的建批。
    ///
    /// 与 [`Self::RemoveRoutingNode`] **严格互为逆**（`Op::invert` 把两者互换），
    /// 因此载荷也**只有**节点身份：模型那两条 `Op` **都没有撤销载荷**
    /// ⇒ 本形态既不读文档现值，也不接受调用方送来的旧状态
    /// （[`reject_add_routing_node_fields`] 只认 `kind` 与 `nodeId`）。
    ///
    /// ⚠ **本形态⛔ 不要求这个身份是一条真实音轨** —— 那是**决定**不是疏忽：
    /// 模型只做**数据层**的校验（[`RoutingGraph::validate`] 查节点重复、以及每条边的
    /// 两端**都在** `nodes` 里），它⛔ **不**要求节点能对应到 `project.tracks` 的条目。
    /// 同一族的先例: 模型 `Op::AddTrack` 同样只把一条新音轨加进 `tracks`
    ///（两份集合各有自己的 `Op`；`addTrack` 形态的**编译层**另行展开接线批次，
    /// 见 [`Self::AddTrack`]）。本层照抄模型口径 ⇒ 一个**拼错**的
    /// `nodeId` 会被接受并落地，且引擎侧看不到它所属的音轨 —— 这条边界**如实登记在
    /// 本变体的文档里**，⛔ 不在此处发明一条模型没有的前置条件。
    ///
    /// 模型的前置条件是"这个身份**不在** `nodes` 里"（`DuplicateEntityId`）：
    /// [`compile`] 提前报它（`routingNodeAlreadyExists`），与
    /// [`Self::RemoveRoutingNode`] 提前报 `routingNodeNotFound` 同一条口径。
    AddRoutingNode {
        /// 路由节点身份（本形态自带寻址）。
        node_id: EntityId,
    },
    /// 建立**一条路由边**（[`Op::ConnectRouting`]，即把这条边加进
    /// `routing_graph.edges`）。
    ///
    /// ⚠⭐ **本形态是路由图可用性的最后一环**：在它之前工具面**建得起节点、连不起边**
    /// —— `Op::ConnectRouting` 在 MCP 侧只在 `yeban_create_project` 的建批与
    /// `yeban_propose_section` 的声部连接里被构造 ⇒ 一个**已存在的**工程无法自己接线。
    /// 它与 [`Self::DisconnectRouting`] **严格互为逆**。
    ///
    /// ⚠ **平铺形状**（⛔ 不嵌套 `edge: {...}`）：与 [`Self::AddRoutingNode`] /
    /// [`Self::DisconnectRouting`] 同一条形状（同族形态都平铺）。
    ///
    /// 模型那条 `Op` **自带全部载荷**（撤销靠 `invert` 换成 `DisconnectRouting`，
    /// 而后者也自带 `previous_edge`）⇒ 本形态**既不读文档现值、也不接受调用方声明的
    /// 旧状态**（与 `removeSection` 那类"撤销载荷从当前文档读"的形态**不同**）。
    ///
    /// 模型的三条前置条件：① `edge.validate()`（增益必须有限）；② **两端都必须在
    /// `routing_graph.nodes` 里**（`RoutingNodeNotFound`）；③ `edge.id` **不在**
    /// `routing_graph.edges` 里（`DuplicateEntityId`）。
    /// ⚠ 模型**没有**"节点类型与 `edgeKind` 必须匹配"这条约束（例如 `TrackToBus`
    /// 的两端可以是任意身份）⇒ 本层⛔ **不发明**它，只提前报 ②③
    /// （`routingNodeNotFound` / `routingEdgeAlreadyExists`），与
    /// [`Self::RemoveRoutingNode`] 提前报 `routingNodeNotFound` 同一条纪律。
    ConnectRouting {
        /// 边身份（本形态自带寻址）。
        edge_id: EntityId,
        /// 源节点（必须已在 `routing_graph.nodes` 里）。
        source_node: EntityId,
        /// 目标节点（必须已在 `routing_graph.nodes` 里）。
        destination_node: EntityId,
        /// 路由类型。
        kind: RoutingKind,
        /// 该边的增益（dB）；`None` = 单位增益。
        gain_db: Option<f32>,
    },
    /// 取走**一个路由节点**（[`Op::RemoveRoutingNode`]，即把这个身份从
    /// `routing_graph.nodes` 取走）。
    ///
    /// 与 [`Self::DisconnectRouting`] **同族**（路由级、目标由自带的 `nodeId` 给出、
    /// 与顶层 `trackId` / `clipId` 无关），但取走的不是一条边而是**一个节点**：
    /// 写侧只有 `AddRoutingNode`（本工具面只在 `yeban_propose_section` 的建批里
    /// 构造它）⇒ 没有本形态，工具面**造得出**的节点**取不走**
    /// （`yeban_query_project` 的 `routing_graph.nodes` 数组却一直在报它们的身份，
    /// 而 `disconnectRouting` 的名字说了它不动节点）。
    ///
    /// 载荷是**空**的：只有寻址。`RemoveRoutingNode` 在模型里**没有撤销载荷**
    /// （[`Op::invert`] 把它换成 `AddRoutingNode`，两条载荷都只有节点身份），
    /// 因此本形态既不读文档现值，也不接受调用方送来的旧状态
    /// （[`reject_remove_routing_node_fields`] 只认 `kind` 与 `nodeId`）。
    ///
    /// 模型的两条前置条件中，"没有任何边引用它"由 `Op::validate` 报
    /// （`RoutingNodeInUse`，带 `edge_count`）；"节点存在"由 [`compile`] 提前报
    /// （`routingNodeNotFound`），"这个节点是主总线"同样由 [`compile`] 提前报
    /// （`masterBusNodeCannotBeRemoved`）—— 那两条在模型里分别是
    /// `RoutingNodeNotFound` 与 `YebanProjectV1::validate` 的主总线不变量。
    RemoveRoutingNode {
        /// 路由节点身份（音轨或总线；本形态自带寻址）。
        node_id: EntityId,
    },
    /// 取走**一个曲式段落**（[`Op::RemoveSection`]，即把这个身份从
    /// `project.sections` 取走）。
    ///
    /// 这是本枚举里唯一的**段落级**形态：它不读不写任何音符，也不碰音轨、片段池与
    /// 路由图，目标由**自带的** `sectionId` 给出（顶层 `trackId` / `clipId` 与本形态
    /// 无关）。
    ///
    /// 写侧只有 [`Op::SetSection`]（本工具面只在 `yeban_propose_section` 的建批里
    /// 构造它）⇒ 没有本形态，工具面**造得出**的段落**取不走**
    /// （`yeban_query_project` 的 `entities[]` 里 `kind == "section"` 的条目却一直在
    /// 报它们的身份）。`RemoveSection` 与 `SetSection { old_section: None }` 互为逆
    /// 操作（见 `docs/adr/ADR-0001` 的 D12），因此它是"新建段落"的**唯一**逆操作。
    ///
    /// 载荷是**空**的：只有寻址。撤销载荷 `previous_section` 由 [`compile`] 从
    /// **当前文档**读（模型的前置条件要求它逐字段等于文档现值，因此本层不采信
    /// 调用方声明的旧状态），[`reject_remove_section_fields`] 只认 `kind`、
    /// `sectionId` 与 `sectionName`（后两者二选一，见 [`SECTION_NAME_REF_FIELD`]）。
    RemoveSection {
        /// 曲式段落身份（本形态自带寻址）。
        section_id: EntityId,
        /// ⭐ T-FIX-563：按名寻址的段落名（`sectionName`，与 `section_id` 二选一）。
        ///
        /// 解析期它还挂在身上（`section_id` 此时是占位）；`plan_edit_notes` 在规划期
        /// 把它解析成身份、写进 `section_id`、再把它取走 ⇒ `compile` 只认已解析的身份，
        /// 名字还挂在身上进编译是防御性错误。
        section_name: Option<String>,
    },
    /// 取走**一个场景**（[`Op::RemoveScene`]，即把这个身份从 `project.scenes` 取走）。
    ///
    /// 这是本枚举里唯一的**场景级**形态：它不读不写任何音符，也不碰音轨、片段池、
    /// 路由图与曲式段落，目标由**自带的** `sceneId` 给出（顶层 `trackId` / `clipId`
    /// 与本形态无关）。
    ///
    /// ⚠ 写侧在本形态之前**一处都没有**：`Op::SetScene` 与 `Op::RemoveScene` 在
    /// `crates/yeban-mcp/src` 里的构造点实测都是 0（口径与读数见模块头"场景取走形态"
    /// 一节）⇒ 工具面**既建不出**场景、也取不走场景，而
    /// `yeban_query_project` 的 `entities[]` 一直把 `kind == "scene"` 的身份报给客户端。
    /// 本形态关闭的是"看得见、取不走"的那一半。`RemoveScene` 与
    /// `SetScene { old_scene: None }` 互为逆操作（见 `docs/adr/ADR-0001` 的 D12），
    /// 语义由那一步的逆定义，**没有自由度**。
    ///
    /// 载荷是**空**的：只有寻址。撤销载荷 `previous_scene` 由 [`compile`] 从
    /// **当前文档**读（模型的前置条件要求它逐字段等于文档现值，因此本层不采信
    /// 调用方声明的旧状态），[`reject_remove_scene_fields`] 只认 `kind` 与
    /// `sceneId`。
    RemoveScene {
        /// 场景身份（本形态自带寻址）。
        scene_id: EntityId,
    },
    /// **写入一个曲式段落**（[`Op::SetSection`]，`project.sections`）：新建
    /// （`create` 为真）或更新（合并）。
    ///
    /// ⚠⭐ **本形态补的是"段落建得出、删得掉、⛔ 改不了"** —— 在它之前
    /// [`Op::SetSection`] 在 MCP 侧的**唯一**构造点是 `yeban_propose_section` 的
    /// 内部建批（`section_build.rs`），而工具面只有 [`Self::RemoveSection`]
    /// ⇒ 一个**已存在的**工程无法改段落名 / 区间 / 色标，也无法**逐个**加段落。
    ///
    /// 与 [`Self::SetScene`] **逐条同口径**：`create` 显式区分新建与更新
    /// （⛔ 不靠"文档里没有这个身份就当作新建"）；`old_section` 由 [`compile`] 从
    /// **当前文档**读（新建时 `None`），⛔ 不信调用方声明；载荷是一个
    /// [`SectionPatch`]，四个属性键**各自可选**、按**合并**语义施加。
    ///
    /// ⚠ 区间约束（`end_tick > start_tick`）**不在这里**复制：模型
    /// `SectionV3::validate` 是唯一事实源（`ZeroDuration`）。
    SetSection {
        /// 段落身份（本形态自带寻址；新建与更新都必须给出）。
        section_id: EntityId,
        /// `true` = 新建（身份必须**不在**文档里，否则 `CONFLICT`）；
        /// `false` = 更新（身份必须**在**文档里，否则 `ENTITY_NOT_FOUND`）。
        create: bool,
        /// 属性覆盖（合并语义）。
        patch: SectionPatch,
    },
    /// **改一条资产索引项**（[`Op::SetAsset`]，**更新**语义；`old_asset` 为 `Some`）。
    ///
    /// ⚠⭐ 本形态补的是"**建得出、改不了**"：在它之前 [`Op::SetAsset`] 在 MCP 侧的
    /// 唯一构造点写死 `old_asset: None`（创建），而"同哈希换个 `license` 重导"被
    /// `yeban_import_audio` 当**冲突**拒（那是**有意**的 —— ⛔ 不许靠重导**静默**改写
    /// 许可留痕）。本形态给出一条**正门**：用户**明说**要改。
    ///
    /// ⚠ **可改字段有明文**（模型 `Op::SetAsset` 的文档逐字："之后同哈希再声明就是
    /// **更新（改许可/原路径）**"）：只有 `license` 与 `original_path`。
    /// `hash`（内容身份）／`byte_len`（内容事实）／`media_kind`（按内容判定）
    /// **不可改** —— 因此本形态⛔ 不可能把一条索引项改成"另一个资产"。
    ///
    /// ⚠ 自带寻址（`ops[].assetHash`，与 [`Self::RemoveAsset`] 同因）。
    /// 撤销载荷 `old_asset` 由 [`compile`] 从**当前文档**读（整条），⛔ 不信调用方声明。
    /// 至少给出一个可改字段（否则是一次无操作 ⇒ 响亮拒绝）。
    SetAsset {
        /// 资产身份（内容寻址的 CAS 键，本形态自带寻址）。
        asset_hash: AssetHash,
        /// 逐键覆盖（只含可改字段）。
        patch: AssetPatch,
    },
    /// **取走一条资产索引项**（[`Op::RemoveAsset`]，`project.assets` 里那一格）。
    ///
    /// ⚠⭐ **资产唯一的显式删除通路**。在它之前 [`Op::RemoveAsset`] 只由模型的
    /// `structural_inverse` 产出（`SetAsset { old_asset: None }` 的逆）⇒ 用户**只能靠
    /// 撤销那次导入**取走索引项，没有一个"删掉这个资产"的形态 —— 与 [`Self::RemoveScene`]
    /// 补齐之前"建得出、删不掉"的形状同族。
    ///
    /// ⚠ **自带寻址**（`ops[].assetHash`）：`yeban_edit_notes` **没有**顶层 `assetHash`
    /// 实参，因此本形态⛔ 不能像 [`Self::RemoveTrack`] 那样借顶层实参（那个形态的
    /// `trackId` 是工具签名的一部分）。
    ///
    /// ⚠ 撤销载荷 `previous_asset` 由 [`compile`] 从**当前文档**读（整条索引项，
    /// 逐字段比较），⛔ 不信调用方声明。
    ///
    /// ⚠ **被引用则拒**：`project.assets` 是 `clip_pool` 里 `ClipContent::Audio` 的
    /// **许可留痕** ⇒ 还有片段引用该哈希时取走它，会留下**指向不存在资产的片段**
    /// （`YebanProjectV1::validate` **不查**这条 ⇒ 模型⛔ 不会替我们拦）⇒ 本层自己拒
    /// （`assetInUse`，与 `removeClip` 报模型 `ClipInUse` 同一条纪律）。
    RemoveAsset {
        /// 资产身份（内容寻址的 CAS 键，本形态自带寻址）。
        asset_hash: AssetHash,
    },
    /// **写入一个场景**（[`Op::SetScene`]）：新建（`create` 为真）或更新（合并）。
    ///
    /// 与 [`Self::RemoveScene`] **同族**（场景级、目标由自带的 `sceneId` 给出、
    /// 与顶层 `trackId` / `clipId` 无关），但动作相反：它是"建/改"的那一半。
    /// ⚠ 在它之前，工具面**既建不出**场景、也取不走场景；上一个形态关掉了"取走"
    /// 那一半，本形态关掉"建/改"那一半 —— 于是 [`Op::SetScene`] 与
    /// [`Op::RemoveScene`] 这一对互逆操作在工具面上都可达。
    ///
    /// 载荷（除寻址外）是一个 [`ScenePatch`]：三个属性键**各自可选**，缺省 = 保留
    /// 文档现值（是**合并**不是整体替换），显式 `null` = 清空可空的那两个。
    /// 撤销载荷 `old_scene` 由 [`compile`] 从**当前文档**读（新建时 `None`，
    /// 更新时整条现值的克隆）—— 模型的前置条件要求它逐字等于文档现值，因此本层
    /// 不采信调用方声明的旧状态。
    ///
    /// `create` 显式区分新建与更新（缺省 `false` = 更新，身份必须已在
    /// `project.scenes` 里，否则 `ENTITY_NOT_FOUND`）：靠"文档里没有就当作新建"
    /// 会让打错的 `sceneId` 静默建出一个新场景。
    SetScene {
        /// 场景身份（本形态自带寻址；新建与更新都必须给出）。
        scene_id: EntityId,
        /// `true` = 新建（身份必须**不在**文档里，否则 `CONFLICT`）；
        /// `false` = 更新（身份必须**在**文档里，否则 `ENTITY_NOT_FOUND`）。
        create: bool,
        /// 属性覆盖（合并语义）。
        patch: ScenePatch,
    },
    /// 取走**一条音轨**（[`Op::RemoveTrack`]，即把这个身份从 `project.tracks` 取走）。
    ///
    /// 这是本枚举里唯一的**音轨实体级**形态：它取走的是音轨**本身**（连带它自己的
    /// `clips` 摆放与 `automation_lanes`），而不是音轨上的某个属性
    /// —— 属性由 [`Self::SetParam`] / [`Self::SetTrackFlag`] / [`Self::SetLane`] 写
    /// （见 [`Self::is_track_entity_level`] 与 [`Self::is_note_level`] 的分工）。
    ///
    /// ⚠ 写侧在它之前**一处都没有**：`Op::AddTrack` 在工具面上由
    /// `yeban_open_project` 的 `create: true` 与 `yeban_propose_section` 的骨架**真的**
    /// 构造（`domain/project_create.rs` / `domain/section_build.rs`），而
    /// `Op::RemoveTrack` 在 `crates/yeban-mcp/src` 里的构造点实测是 0 ⇒ 工具面
    /// **建得出**音轨、**取不走**音轨（唯一出路是 `yeban_undo`，而那会连带回退
    /// 同一提交里的其它一切）。读侧却一直在报音轨身份
    /// （`yeban_query_project` 的 `tracks`）。
    ///
    /// 目标由**自带的** `trackId` 给出（[`REMOVE_TRACK_FIELD`]），与顶层 `trackId` /
    /// `clipId` 无关 —— 后者是"目标片段所在的音轨"（[`compile`] 的入口用它查音轨与
    /// 片段池）。与三个路由级形态、段落形态、场景形态同一纪律。
    ///
    /// 载荷是**空**的：只有寻址。撤销载荷 `previous_track` 由 [`compile`] 从
    /// **当前文档**读（模型的前置条件要求它逐字段等于文档现值，因此本层不采信
    /// 调用方声明的旧状态），[`reject_remove_track_fields`] 只认 `kind` 与 `trackId`。
    ///
    /// 模型的两条前置条件：主总线**不能**被取走（`Op::validate` 报
    /// `OpStateMismatch`）—— 那一条由 [`compile`] 提前报（`masterBusTrackCannotBeRemoved`，
    /// 与 `removeRoutingNode` 的主总线拒绝同一口径）；音轨必须**存在**
    /// （`TrackNotFound`）—— 同样提前报（`trackNotFound`）。
    RemoveTrack {
        /// 音轨身份（本形态自带寻址）。
        track_id: EntityId,
    },
    /// 在一条音轨的设备链里**插入**一台设备（[`Op::InsertDevice`]）。
    ///
    /// 这是本枚举里第一个**设备级**形态。写侧在它之前**一处都没有**：`Op::InsertDevice`
    /// 与 `Op::RemoveDevice` 在 `crates/yeban-mcp/src` 里的**构造点**实测是 **0**
    /// （两口径普查见本文件的模块头表）⇒ 工具面能**看见**设备链
    /// （`yeban_query_engine_state` 的 `tracks[].devices[]`，含 `slotIndex` /
    /// `deviceId` / `latencySamples`）却**造不出、也取不走**任何一台设备。
    ///
    /// 为什么这不是"可有可无的补充"：`DeviceDefinition::latency_samples` 是 PDC 的
    /// **唯一**延迟来源（`ARCH-PDC-001`，见 `domain/render.rs` 的 `track_latencies`），
    /// 而一台延迟非零的外部设备只能在文档里表示、不能在工具面里表示 ⇒ 外部设备的
    /// 相位对齐在 MCP 会话里**无法被表达**。
    ///
    /// 目标音轨由 [`DEVICE_TRACK_FIELD`] 给出（`Some` = 本操作逐条点名）；
    /// ⭐ T-FIX-652：省略（`None`）= 回退到工具顶层 `trackId`，与
    /// `setParam` / `setTrackMute` 的逐条 `trackId` 同一口径。顶层与逐条都缺
    /// ⇒ `domain::plan_edit_notes` 在取顶层身份之前响亮拒绝，错误点名
    /// `ops[i].trackId`。本形态一个音符都不读，也不要求片段是 MIDI。
    ///
    /// 载荷是 [`DeviceDefinition`]，字段与 [`DEVICE_FIELDS`] 逐条对应；`slot_index`
    /// 是 [`Option`]：`None` = **追加到链尾**（模型允许 `slot_index == devices.len()`），
    /// `Some(n)` 的 `n > devices.len()` 是响亮失败（不夹紧）。
    InsertDevice {
        /// 目标音轨身份；`None` = 回退到工具顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 插槽下标；`None` = 追加到链尾。
        slot_index: Option<usize>,
        /// 被插入的完整设备定义。
        device: DeviceDefinition,
        /// T-FIX-732：`None` = 调用方显式给了 `deviceId`（逐字保留）；
        /// `Some(batch_index)` = 省略时确定性派生的初值及其批内序号 ——
        /// `compile` 按目标轨既有身份冲突递增重派，⛔ 不用随机身份。
        derive_device_id_from_batch: Option<usize>,
    },
    /// 从一条音轨的设备链里**取走**一台设备（[`Op::RemoveDevice`]）。
    ///
    /// 与 [`Self::InsertDevice`] 同族。按**身份**寻址（[`DEVICE_ID_FIELD`]）而不是按
    /// 下标：模型在**同一条音轨上**拒绝重复的设备身份，因此 `(trackId, deviceId)`
    /// 唯一确定一格；下标会随同批的其它插入 / 取走而漂移，身份不会。
    ///
    /// 撤销载荷 `previous_device` 由 [`compile`] 从**当前文档**读（模型的前置条件
    /// 要求它逐字段等于文档现值，因此本层不采信调用方声明的旧状态）。
    RemoveDevice {
        /// 目标音轨身份；`None` = 回退到工具顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 被取走的设备身份。
        device_id: EntityId,
    },
    /// 在设备链内**原子移动**一台设备（[`Op::MoveDevice`]）。
    ///
    /// `from_slot` / `to_slot` 都是**移动前**的槽位下标，越界由模型响亮拒绝。
    /// 与 [`Self::RemoveDevice`] 一样自带音轨寻址，不读顶层 `trackId` / `clipId`。
    MoveDevice {
        /// 目标音轨身份（本形态自带寻址）。
        track_id: EntityId,
        /// 移动前的槽位下标。
        from_slot: usize,
        /// 移动后的槽位下标（必须 `<` 设备链长度）。
        to_slot: usize,
    },
}

impl NoteOp {
    /// 该操作在 `arguments.ops[].kind` 里的字面名字（错误信息与判据共用同一份真相）。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::AddChord { .. } => ADD_CHORD_KIND,
            Self::AddNotes { .. } => ADD_NOTES_KIND,
            Self::Delete { .. } => "delete",
            Self::Move { .. } => "move",
            Self::TransposeClip { .. } => TRANSPOSE_CLIP_KIND,
            Self::QuantizeClip { .. } => QUANTIZE_CLIP_KIND,
            Self::InvertClip { .. } => INVERT_CLIP_KIND,
            Self::RetrogradeClip => RETROGRADE_CLIP_KIND,
            Self::HumanizeClip { .. } => HUMANIZE_CLIP_KIND,
            Self::VelocityShapeClip { .. } => VELOCITY_SHAPE_CLIP_KIND,
            Self::ChordStaggerClip { .. } => CHORD_STAGGER_CLIP_KIND,
            Self::DuplicateClip { .. } => DUPLICATE_CLIP_KIND,
            Self::Velocity { .. } => "velocity",
            Self::SetTiming { .. } => SET_NOTE_TIMING_KIND,
            Self::SetNoteExpression { .. } => SET_NOTE_EXPRESSION_KIND,
            Self::SetNotePitchShape { .. } => SET_NOTE_PITCH_SHAPE_KIND,
            Self::SetNotePitchBendPoint { .. } => SET_PITCH_BEND_POINT_KIND,
            Self::SetParam { .. } => SET_PARAM_KIND,
            Self::SetTrackFlag { flag, .. } => flag.kind_name(),
            Self::SetTrackDelay { .. } => SET_TRACK_DELAY_KIND,
            Self::SetTrackTune { .. } => SET_TRACK_TUNE_KIND,
            Self::SetTransportConfig { .. } => SET_TRANSPORT_CONFIG_KIND,
            Self::SetTempo { .. } => SET_TEMPO_KIND,
            Self::SetAuthor { .. } => SET_AUTHOR_KIND,
            Self::SetTitle { .. } => SET_TITLE_KIND,
            Self::SetLyrics { .. } => SET_LYRICS_KIND,
            Self::SetTimeSignature { .. } => SET_TIME_SIGNATURE_KIND,
            Self::SetKeySignature { .. } => SET_KEY_SIGNATURE_KIND,
            Self::SetTempoPoint { .. } => SET_TEMPO_POINT_KIND,
            Self::SetTimeSignaturePoint { .. } => SET_TIME_SIGNATURE_POINT_KIND,
            Self::SetTrackName { .. } => SET_TRACK_NAME_KIND,
            Self::SetClipName { .. } => SET_CLIP_NAME_KIND,
            Self::SetClipGain { .. } => SET_CLIP_GAIN_KIND,
            Self::SetDeviceName { .. } => SET_DEVICE_NAME_KIND,
            Self::SetDeviceBypassed { .. } => SET_DEVICE_BYPASSED_KIND,
            Self::SetClipPlacementMuted { .. } => SET_CLIP_PLACEMENT_MUTED_KIND,
            Self::SetClipPlacementLoop { .. } => SET_CLIP_PLACEMENT_LOOP_KIND,
            Self::SetTrackColor { .. } => SET_TRACK_COLOR_KIND,
            Self::SetTrackSampler { .. } => SET_TRACK_SAMPLER_KIND,
            Self::SetClipPlacementDuration { .. } => SET_CLIP_PLACEMENT_DURATION_KIND,
            Self::SetClipPlacementOffset { .. } => SET_CLIP_PLACEMENT_OFFSET_KIND,
            Self::SetClipPlacementFade { .. } => SET_CLIP_PLACEMENT_FADE_KIND,
            Self::SetLane { .. } => SET_AUTOMATION_LANE_KIND,
            Self::RemovePoint { .. } => REMOVE_AUTOMATION_POINT_KIND,
            Self::RemoveClip => REMOVE_CLIP_KIND,
            Self::SetRoutingGain { .. } => SET_ROUTING_GAIN_KIND,
            Self::ConnectRouting { .. } => CONNECT_ROUTING_KIND,
            Self::DisconnectRouting { .. } => DISCONNECT_ROUTING_KIND,
            Self::AddTrack { .. } => ADD_TRACK_KIND,
            Self::AddRoutingNode { .. } => ADD_ROUTING_NODE_KIND,
            Self::RemoveRoutingNode { .. } => REMOVE_ROUTING_NODE_KIND,
            Self::RemoveSection { .. } => REMOVE_SECTION_KIND,
            Self::SetAsset { .. } => SET_ASSET_KIND,
            Self::RemoveAsset { .. } => REMOVE_ASSET_KIND,
            Self::RemoveScene { .. } => REMOVE_SCENE_KIND,
            Self::SetSection { .. } => SET_SECTION_KIND,
            Self::SetScene { .. } => SET_SCENE_KIND,
            Self::RemoveTrack { .. } => REMOVE_TRACK_KIND,
            Self::InsertDevice { .. } => INSERT_DEVICE_KIND,
            Self::RemoveDevice { .. } => REMOVE_DEVICE_KIND,
            Self::MoveDevice { .. } => MOVE_DEVICE_KIND,
        }
    }

    /// 该形态是否**读/写音符**（即是否必须真的施加在一条带音符的 MIDI 片段上）。
    ///
    /// ⭐ `#179`：本谓词收窄到**音符号形态**（`add` / `delete` / `move` /
    /// `velocity` / `setNoteTiming`）—— 它们恰好是 [`ENVELOPE_CLIP_KINDS`] 去掉
    /// 池级 `removeClip` 之后的五个（与 [`NOTE_LEVEL_KINDS`] 同一份真相）。
    /// 其余 **32** 个形态一个音符
    /// 都不读：音轨属性级（`setParam` / `setTrackFlag` / `setLane` / `removePoint`）、
    /// 设备级（`insertDevice` / `removeDevice` / `setDeviceName` /
    /// `setDeviceBypassed`）、摆放属性级（`setClipPlacementMuted` /
    /// `setClipPlacementDuration`）、片段名 / 音轨名 / 音轨色（`setClipName` /
    /// `setTrackName` / `setTrackColor`）、池级（`removeClip`）、路由级、段落级、
    /// 场景级、资产级、文档级与音轨实体级。
    ///
    /// ⚠ `#177` 之后 [`compile`] 只在批里真有形态读顶层 `clipId` 时才查片段池，而
    /// "必须是 MIDI 片段"那条断言挂在 `entry` 上 ⇒ 那 32 个形态里**读 `clipId` 的
    /// 只有 `removeClip`**，其余 31 个此前虽然 `is_note_level() == true`（反选清单
    /// 漏掉了它们），断言也**不可达**。本票把谓词改成与**语义**一致：它们从来不该
    /// 被算作音符级 ⇒ `domain::plan_edit_notes` 的提案描述也不再把这些属性写入报成
    /// "音符编辑"（它们落到"音轨级编辑"桶里，与 `setParam` 同口径）。
    ///
    /// 旧行为逐字节不变：五个音符形态在 MIDI 片段上的编译产物仍是
    /// `Op::{AddNote, DeleteNote, MoveNote, ModifyNoteVelocity, SetNoteTiming}`。
    #[must_use]
    pub const fn is_note_level(&self) -> bool {
        matches!(
            self,
            Self::Add { .. }
                | Self::AddChord { .. }
                | Self::AddNotes { .. }
                | Self::Delete { .. }
                | Self::Move { .. }
                | Self::Velocity { .. }
                | Self::SetTiming { .. }
                | Self::SetNoteExpression { .. }
                | Self::SetNotePitchShape { .. }
                | Self::SetNotePitchBendPoint { .. }
                | Self::TransposeClip { .. }
                | Self::QuantizeClip { .. }
                | Self::InvertClip { .. }
                | Self::RetrogradeClip
                | Self::HumanizeClip { .. }
                | Self::VelocityShapeClip { .. }
                | Self::ChordStaggerClip { .. }
        )
    }

    /// 该形态取走的是**一整条音轨实体**（而不是音轨上的一个属性 / 音符 / 摆放）。
    ///
    /// 与**音轨属性级**形态（`setParam` / `setTrackMute` / `setTrackSolo` /
    /// `setAutomationLane` / `removeAutomationPoint`）**不是**同一件事：那五个写的是
    /// 一条音轨**属性**，目标由工具顶层的 `trackId` 给出；本形态取走音轨**本身**
    /// （连带它自己的摆放与泳道），目标由操作对象**自带**的 `trackId` 给出。
    /// 两者必须在提案标题里分得开 —— 一次"取走音轨"不能被报成"音轨级编辑"
    /// （见 `domain::plan_edit_notes`）。
    #[must_use]
    pub const fn is_track_entity_level(&self) -> bool {
        matches!(self, Self::RemoveTrack { .. })
    }

    /// 该形态改的是**一条音轨的设备链**（而不是音符 / 片段池 / 摆放 / 路由图 / 段落 /
    /// 场景 / 音轨属性）。
    ///
    /// 与 [`Self::is_routing_level`] 同因（`domain::plan_edit_notes` 的分类）：
    /// 设备链不是音轨属性，一次纯 `insertDevice` 的调用不能被报成"音轨级编辑"
    /// （那是不同的对象 —— 属性级形态的目标是工具顶层的 `trackId`，本形态的目标是
    /// 操作对象**自带**的 `trackId`）。
    #[must_use]
    pub const fn is_device_level(&self) -> bool {
        matches!(
            self,
            Self::InsertDevice { .. } | Self::RemoveDevice { .. } | Self::MoveDevice { .. }
        )
    }

    /// 该形态的寻址**全部**在操作对象自己身上（不读工具顶层的 `trackId` / `clipId`）。
    ///
    /// 音轨实体级（[`Self::RemoveTrack`]）**永远**自带 `trackId`；设备级
    /// （[`Self::InsertDevice`] / [`Self::RemoveDevice`]）**仅当**逐条给了
    /// `ops[].trackId` 时自带（T-FIX-652：省略 = 回退顶层 `trackId`）。
    /// 自带时 [`compile`] 与 `domain::plan_edit_notes` **不必**先取顶层那两个身份，
    /// 也不必要求片段是 MIDI；没自带时按顶层回退路走。
    ///
    /// ⚠ 与 [`Self::is_self_addressed`] 的**区别**要写清：路由级 / 段落级 / 场景级形态
    /// 的寻址**也**在操作对象里（`edgeId` / `nodeId` / `sectionId` / `sceneId`）。
    /// T-FIX-708 起**路由级**形态经 [`Self::all_ops_address_their_own_track`] 进入
    /// "整批不读顶层 `trackId`"那条路（它们的载荷只有节点/边身份，一个音轨引用都没有）；
    /// 段落级 / 场景级仍按原口径要求顶层身份。
    #[must_use]
    pub const fn is_self_addressed(&self) -> bool {
        self.is_track_entity_level()
            || matches!(
                self,
                Self::InsertDevice {
                    track_id: Some(_),
                    ..
                } | Self::RemoveDevice {
                    track_id: Some(_),
                    ..
                }
            )
    }

    /// 批内**每一条**都是音轨实体级形态（[`Op::RemoveTrack`] 的写侧）。
    ///
    /// 这一问只用于[`compile`]（以及它上游的 `domain::plan_edit_notes`）决定
    /// "要不要先取顶层 `trackId` / `clipId`"：本形态一个音符都不读、也不碰片段池，
    /// 因此它的寻址是**自带**的 `trackId`。**空批不算**（`false`）—— 空 `ops` 本来
    /// 就被 [`parse_ops`] 挡掉，把它算成"全是"会让一条错误路径变成另一条。
    ///
    /// ⚠ 混批（取走音轨 + 别的形态）在 [`reject_remove_track_conflicts`] 里**响亮拒绝**，
    /// 因此本方法在合法输入上的取值与"批里有没有 `removeTrack`"是同一个答案。
    #[must_use]
    pub fn all_track_entity_level(ops: &[Self]) -> bool {
        !ops.is_empty() && ops.iter().all(Self::is_track_entity_level)
    }

    /// 批内第一条**设备形态但没给** `ops[].trackId` 的下标（T-FIX-652）。
    ///
    /// 这些 op 的音轨寻址只能回退到工具顶层 `trackId`。顶层也没给时，
    /// `domain::plan_edit_notes` 用它把错误点名到 `ops[i].trackId`，
    /// 而不是笼统地说"缺少 `trackId`"。
    #[must_use]
    pub fn first_device_without_track(ops: &[Self]) -> Option<usize> {
        ops.iter().position(|op| {
            matches!(
                op,
                Self::InsertDevice { track_id: None, .. }
                    | Self::RemoveDevice { track_id: None, .. }
            )
        })
    }

    /// 批内**每一条**的寻址都在操作对象自己身上（[`Self::is_self_addressed`]）。
    ///
    /// 这一问只用于 [`compile`]（以及它上游的 `domain::plan_edit_notes`）决定
    /// "要不要先取顶层 `trackId` / `clipId`"。它对**两种**形态为真：取走音轨，以及
    /// 设备链形态（`insertDevice` / `removeDevice` —— 它们的寻址是自带的 `trackId`）。
    /// **空批不算**（`false`）—— 与 [`Self::all_track_entity_level`] 同一理由：
    /// 空 `ops` 本来就被 [`parse_ops`] 挡掉，把它算成"全是"会让一条错误路径变成另一条。
    ///
    /// ⚠ 混批（取走音轨 + 别的形态）在 [`reject_remove_track_conflicts`] 里**响亮拒绝**，
    /// 因此"全是音轨实体级"与"批里只有一条 `removeTrack`"是同一个答案；设备形态之间
    /// （以及 `insertDevice` + `removeDevice` 的混批）**允许**同批 —— 换一台设备本来
    /// 就是两条操作。
    #[must_use]
    pub fn all_self_addressed(ops: &[Self]) -> bool {
        !ops.is_empty() && ops.iter().all(Self::is_self_addressed)
    }

    /// 该形态**本条**是否自带了目标音轨（`ops[].trackId` 给了值）。
    ///
    /// 对四个音轨属性形态（[`Self::SetParam`] / [`Self::SetTrackFlag`] /
    /// [`Self::SetTrackDelay`] / [`Self::SetTrackTune`]）与两个设备形态
    /// （[`Self::InsertDevice`] / [`Self::RemoveDevice`]）为真，且**仅当**
    /// `track_id` 为 `Some` —— 省略时它们照旧回退到顶层 `trackId`。
    /// 两个纯音轨元数据形态（[`Self::SetTrackName`] / [`Self::SetTrackColor`]）
    /// 也为真：解析期它们的 `ops[].trackId` 是必填（`read_id`），因此没有
    /// "省略回退顶层"这一问 —— 逐条点名是唯一写法，顶层 `trackId` 对它们可省。
    #[must_use]
    pub const fn addresses_own_track(&self) -> bool {
        matches!(
            self,
            Self::SetParam {
                track_id: Some(_),
                ..
            } | Self::SetTrackFlag {
                track_id: Some(_),
                ..
            } | Self::SetTrackDelay {
                track_id: Some(_),
                ..
            } | Self::SetTrackTune {
                track_id: Some(_),
                ..
            } | Self::InsertDevice {
                track_id: Some(_),
                ..
            } | Self::RemoveDevice {
                track_id: Some(_),
                ..
            } | Self::SetTrackName { .. }
                | Self::SetTrackColor { .. }
        )
    }

    /// 批内**每一条**的音轨寻址都在操作对象自己身上（自带 `trackId`）。
    ///
    /// 这是 [`Self::all_self_addressed`] 的**加宽版**：除了原有的音轨实体级
    /// 与**逐条给了** `trackId` 的设备形态，`setParam` / `setTrackMute` /
    /// `setTrackSolo` 在**逐条给了** `trackId` 时也算自带，路由级形态
    /// （`addRoutingNode` / `connectRouting` / `disconnectRouting` /
    /// `setRoutingGain` / `removeRoutingNode`）的寻址全在操作对象里、从不读顶层
    /// `trackId`，因此也计入；纯音轨元数据形态（`setTrackName` /
    /// `setTrackColor`）经 [`Self::addresses_own_track`] 进入 —— 解析期
    /// `ops[].trackId` 必填，逐条点名是唯一写法 —— 于是"一次调用对多条音轨
    /// 静音/独奏/调音"成立，顶层 `trackId` 对本批不被读取（可为占位身份，
    /// 与 `removeTrack` / 设备形态同一条路）。**`addTrack` 也算**：它只建新轨，
    /// 身份就是操作对象自带的 `trackId`，顶层 `trackId` 一个字节都不读
    /// （[`compile`] 的 `AddTrack` 臂只读操作对象自己的 `track`）；把它漏在外面，
    /// 纯新建一批反而要一个根本不存在的顶层音轨 —— 判据
    /// `per_op_track_id_batches_target_each_track_and_fall_back_to_the_envelope`
    /// 的 ⑤ 钉住这条。
    ///
    /// ⚠ **向后兼容**：这三条形态**没给** `trackId` 时本方法为 `false` ⇒ 顶层
    /// `trackId` 照旧必填、照旧是唯一目标（旧调用逐字节不变）。**空批不算**（`false`），
    /// 与 [`Self::all_self_addressed`] 同一理由。`addTrack` 进本方法**不**进
    /// [`Self::all_self_addressed`]：后者是 MCP 占位路 ① 的门（无摆放/新建守卫），
    /// `addTrack` + 摆放的组合必须走 ② 那条带守卫的路，顶层身份照旧被查。
    #[must_use]
    pub fn all_ops_address_their_own_track(ops: &[Self]) -> bool {
        !ops.is_empty()
            && ops.iter().all(|op| {
                op.is_self_addressed()
                    || op.addresses_own_track()
                    || op.is_routing_level()
                    || matches!(op, Self::AddTrack { .. })
            })
    }

    /// 该形态**读**工具顶层的 `clipId`（`#177` 坑④：`clipId` 从无条件必填改成条件必需）。
    ///
    /// 只有音符形态（[`NOTE_LEVEL_KINDS`] 全集）与池级取走读它 —— 它们正是
    /// [`compile`] 里 `clip_id` 的**全部**消费者（音符级形态的载荷与
    /// `RemoveClip` 的载荷，以及"片段池里必须有它"那次查找）。
    /// ⚠ 与 [`Self::is_self_addressed`] **不是**同一问：音轨属性级 / 路由级 / 段落级 /
    /// 场景级 / 资产级 / 文档级形态的寻址也在操作对象里，但它们只读顶层 `trackId`
    /// （或什么都不读），**不读** `clipId`（`addTrack` 连 `trackId` 都不读）。
    ///
    /// 本谓词是"顶层 `clipId` 是否必需"的**唯一**真相：
    /// `domain::plan_edit_notes` 的缺参守卫、[`compile`] 的片段池查找、以及
    /// `crate::op_schema::ops_items` 广播给 `tools/list` 的逐 kind 标记都从它派生。
    #[must_use]
    pub const fn reads_envelope_clip(&self) -> bool {
        // ⭐ 第五份报告 B-4：`delete` 自带 `clipId` 时不读顶层（逐条判定，
        // 不是 kind 级判定 —— 没给 `clipId` 的 `delete` 照旧读顶层）。
        if let Self::Delete { clip_id, .. } = self {
            return clip_id.is_none();
        }
        matches!(
            self,
            Self::Add { .. }
                | Self::AddChord { .. }
                | Self::AddNotes { .. }
                | Self::Delete { .. }
                | Self::Move { .. }
                | Self::Velocity { .. }
                | Self::SetTiming { .. }
                | Self::SetNoteExpression { .. }
                | Self::SetNotePitchShape { .. }
                | Self::SetNotePitchBendPoint { .. }
                | Self::TransposeClip { .. }
                | Self::QuantizeClip { .. }
                | Self::InvertClip { .. }
                | Self::RetrogradeClip
                | Self::HumanizeClip { .. }
                | Self::VelocityShapeClip { .. }
                | Self::ChordStaggerClip { .. }
                | Self::DuplicateClip { .. }
                | Self::RemoveClip
        )
    }

    /// 批内**有没有**形态读顶层 `clipId`。
    #[must_use]
    pub fn envelope_clip_required(ops: &[Self]) -> bool {
        ops.iter().any(Self::reads_envelope_clip)
    }

    /// 本批里**读**顶层 `clipId` 的 kind（按出现顺序、去重）——
    /// 缺参报文用 `requiredByKinds` 点名"到底哪一条需要"。
    #[must_use]
    pub fn envelope_clip_kinds(ops: &[Self]) -> Vec<&'static str> {
        let mut kinds: Vec<&'static str> = Vec::new();
        for kind in ops
            .iter()
            .filter(|op| op.reads_envelope_clip())
            .map(Self::kind_name)
        {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// 该形态**读**工具顶层的 `trackId`。
    ///
    /// 与 [`Self::all_ops_address_their_own_track`] 同一份真相的**逐条版**：
    /// 自带寻址（[`Self::is_self_addressed`]）、逐条给了 `trackId`
    /// （[`Self::addresses_own_track`]）、路由级（[`Self::is_routing_level`]）、
    /// 只建新轨（[`Self::AddTrack`]）与池级取走（[`Self::RemoveClip`]，只读顶层
    /// `clipId` 与片段池）都不读顶层 `trackId`；其余形态读它。
    /// `domain::plan_edit_notes` 的缺参守卫用它把错误点名到具体 op。
    #[must_use]
    pub fn reads_envelope_track(&self) -> bool {
        !(self.is_self_addressed()
            || self.addresses_own_track()
            || self.is_routing_level()
            || matches!(self, Self::AddTrack { .. } | Self::RemoveClip))
    }

    /// 批内**读**顶层 `trackId` 的 kind（按出现顺序、去重）——
    /// 缺参报文用 `requiredByKinds` 点名"到底哪一条需要"。
    #[must_use]
    pub fn envelope_track_kinds(ops: &[Self]) -> Vec<&'static str> {
        let mut kinds: Vec<&'static str> = Vec::new();
        for kind in ops
            .iter()
            .filter(|op| op.reads_envelope_track())
            .map(Self::kind_name)
        {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// 批内第一条读顶层 `trackId` 的 op 下标（缺参报文用 `opIndex` 点名）。
    #[must_use]
    pub fn first_op_needing_envelope_track(ops: &[Self]) -> Option<usize> {
        ops.iter().position(Self::reads_envelope_track)
    }

    /// 该形态改的是**路由图**（而不是音符 / 音轨 / 泳道 / 片段池 / 段落）。
    ///
    /// 只用于把提案标题写成**实际内容**（`domain::plan_edit_notes` 的分类）：
    /// 一次纯 `setRoutingGain` / 纯 `disconnectRouting` / 纯 `removeRoutingNode`
    /// 的调用不能被报成"音轨级编辑"（那是不同的对象）。
    #[must_use]
    pub const fn is_routing_level(&self) -> bool {
        matches!(
            self,
            Self::SetRoutingGain { .. }
                | Self::ConnectRouting { .. }
                | Self::DisconnectRouting { .. }
                | Self::AddRoutingNode { .. }
                | Self::RemoveRoutingNode { .. }
        )
    }

    /// 该形态改的是**曲式段落**（而不是音符 / 音轨 / 泳道 / 片段池 / 路由图）。
    ///
    /// 与 [`Self::is_routing_level`] 同因（`domain::plan_edit_notes` 的分类）：
    /// 段落不是音轨，一次纯 `removeSection` 的调用不能被报成"音轨级编辑"
    /// —— 本形态**不是**音轨级（[`Self::is_note_level`] 为 `false`，
    /// [`Self::is_routing_level`] 也为 `false`），因此必须有自己的桶。
    #[must_use]
    pub const fn is_section_level(&self) -> bool {
        matches!(self, Self::RemoveSection { .. } | Self::SetSection { .. })
    }

    /// 该形态改的是**场景**（而不是音符 / 音轨 / 泳道 / 片段池 / 路由图 / 曲式段落）。
    ///
    /// 与 [`Self::is_section_level`] 同因（`domain::plan_edit_notes` 的分类）：
    /// 场景不是段落，一次纯 `removeScene` / 纯 `setScene` 的调用不能被报成
    /// "段落级编辑" —— 两个形态都**不是**音轨级（[`Self::is_note_level`] 为 `false`），
    /// 也不是路由级、不是段落级，因此共用同一个桶。
    #[must_use]
    pub const fn is_scene_level(&self) -> bool {
        matches!(self, Self::RemoveScene { .. } | Self::SetScene { .. })
    }

    /// 该形态改的是**工程资产索引**（而不是音符 / 音轨 / 泳道 / 片段池 / 路由图 /
    /// 曲式段落 / 场景）。
    ///
    /// 与 [`Self::is_scene_level`] / [`Self::is_section_level`] 同因
    /// （`domain::plan_edit_notes` 的分类）：资产不是上面任何一个 ⇒ 它需要自己的桶，
    /// ⛔ 否则一次纯 `removeAsset` 的调用会被报成别的层级的编辑。
    #[must_use]
    pub const fn is_asset_level(&self) -> bool {
        matches!(self, Self::RemoveAsset { .. } | Self::SetAsset { .. })
    }
}

/// 解析 `arguments.ops`。
///
/// 支持的 `kind`（本地定义，见模块头）：
///
/// ```json
/// {"kind":"add","note":{"id":"<可选 26 字符 ULID>","startTick":0,"pitch":60,
///                       "durationTicks":480,"velocity":100,"probability":0.5,
///                       "ratchet":4,"microTimingTicks":-12}}
/// {"kind":"delete","noteId":"<ULID>"}
/// {"kind":"move","noteId":"<ULID>","deltaTick":960,"deltaPitch":12}
/// {"kind":"velocity","noteId":"<ULID>","velocity":80}
/// {"kind":"setParam","lane":"TrackVolume","value":-6.0}
/// {"kind":"setParam","lane":"TrackPan","value":-0.25}
/// {"kind":"setTrackMute","value":true}
/// {"kind":"setTrackSolo","value":false}
/// {"kind":"setAutomationLane","lane":{"lane":"TrackVolume","readEnabled":false}}
/// {"kind":"setAutomationLane","lane":{"lane":"TrackPan","remove":true}}
/// {"kind":"removeAutomationPoint","point":{"lane":"TrackVolume","tick":3840}}
/// {"kind":"removeAutomationPoint","point":{"lane":"Macro","macroIndex":0,
///                                          "pointId":"<ULID>"}}
/// {"kind":"removeClip"}
/// {"kind":"removeTrack","trackId":"<ULID>"}
/// {"kind":"setRoutingGain","edgeId":"<ULID>","value":-6.0}
/// {"kind":"setRoutingGain","edgeId":"<ULID>","value":null}
/// {"kind":"disconnectRouting","edgeId":"<ULID>"}
/// {"kind":"removeRoutingNode","nodeId":"<ULID>"}
/// {"kind":"removeSection","sectionId":"<ULID>"}
/// {"kind":"removeScene","sceneId":"<ULID>"}
/// {"kind":"setScene","scene":{"create":true,"sceneId":"<ULID>","name":"Verse",
///                             "tempo":128.0,"color":"#22AA88"}}
/// {"kind":"setScene","scene":{"sceneId":"<ULID>","name":"Verse 2","tempo":null}}
/// ```
///
/// `note.probability` / `note.ratchet` / `note.microTimingTicks` 是**可选**字段
/// （缺省逐字节等于旧行为）：给了就是 [`MidiNote`] 对应字段的字面值，语义与判定入口
/// 见 [`PROBABILITY_FIELD`] / [`RATCHET_FIELD`] / [`MICRO_TIMING_FIELD`]。
/// `note` 里 [`NOTE_FIELDS`] 之外的键一律**响亮拒绝**，不静默丢弃。
///
/// `setParam` / `setTrackMute` / `setTrackSolo` / `setAutomationLane` /
/// `removeAutomationPoint` 是**音轨级**形态
/// （见 [`NoteOp::is_note_level`]）：`setParam` 的 `lane` 只认 [`StaticLane::NAMES`]，
/// 另外两个自动化目标名（`SendGain` / `Macro`）与未知名字都是**响亮失败**
/// （`INVALID_PARAMETER_RANGE`，`data.allowed` 给出全集）；`lane == "DeviceParam"`
/// 时 `slotIndex` / `paramIndex` 必填，越界与名字不在白名单同样响亮失败。
/// 值的范围判定**不在本层**（见 [`compile`]）；两个开关形态的 `value` 只收 JSON 布尔。
/// `setParam` / `setTrackMute` / `setTrackSolo` 三个形态都接受**可选**的 `ops[].trackId`
/// （逐条点名目标音轨；缺省 = 回退到顶层 `trackId`，旧调用逐字节不变，
/// 见 [`NoteOp::addresses_own_track`]）。
/// `setAutomationLane` 的**载荷**是 `lane` 对象（见 [`parse_lane_edit`]），
/// 三个属性键各自可选（缺省 = 保留文档现值）；`removeAutomationPoint` 的**载荷**是
/// `point` 对象（见 [`parse_point_removal`]），`tick` 与 `pointId` 恰好给一个。
///
/// `removeClip` 是唯一的**池级**形态（见 [`NoteOp::RemoveClip`]）：载荷是**空**的，
/// 目标片段是工具顶层的 `clipId`；对象里 [`REMOVE_CLIP_FIELDS`] 之外的键一律响亮拒绝。
///
/// `setRoutingGain` 是**写路由边上一个值**的路由级形态（见 [`NoteOp::SetRoutingGain`]）：
/// 目标由对象里**自带的** `edgeId` 给出（顶层 `trackId` / `clipId` 都与它无关），
/// `value` 是 `Option<f32>` 的字面形态（`null` = 单位增益 = 模型的 `None`），
/// 对象里 [`SET_ROUTING_GAIN_FIELDS`] 之外的键一律响亮拒绝。
///
/// `setRoutingGain` 与 `disconnectRouting` 是**两个**路由级形态
/// （见 [`NoteOp::is_routing_level`]）：前者写边上的一个值，后者把边**本身**取走
/// （见 [`NoteOp::DisconnectRouting`]）。两者都用 [`ROUTING_EDGE_FIELD`] 寻址，
/// 因此 `disconnectRouting` 对象里 [`DISCONNECT_ROUTING_FIELDS`] 之外的键一律响亮拒绝。
///
/// `removeRoutingNode` 是**第三个**路由级形态
/// （见 [`NoteOp::RemoveRoutingNode`]）：它把 `nodeId` 那个**节点**从
/// `routing_graph.nodes` 取走，用 [`ROUTING_NODE_FIELD`] 寻址（与边**不同的**实体），
/// 对象里 [`REMOVE_ROUTING_NODE_FIELDS`] 之外的键一律响亮拒绝。
///
/// `removeSection` 是**唯一的段落级**形态（见 [`NoteOp::RemoveSection`]，
/// [`NoteOp::is_section_level`]）：它把 `sectionId` 那个**曲式段落**从
/// `project.sections` 取走（[`Op::RemoveSection`]），用 [`SECTION_FIELD`] 寻址
/// （与节点 / 边 / 片段都是**不同的**实体），撤销载荷 `previous_section` 从当前文档读，
/// 对象里 [`REMOVE_SECTION_FIELDS`] 之外的键一律响亮拒绝。
///
/// `removeScene` 是**唯一的场景级取走**形态（见 [`NoteOp::RemoveScene`]，
/// [`NoteOp::is_scene_level`]）：它把 `sceneId` 那个**场景**从 `project.scenes` 取走
/// （[`Op::RemoveScene`]），用 [`SCENE_FIELD`] 寻址（与段落 / 节点 / 边 / 片段都是
/// **不同的**实体），撤销载荷 `previous_scene` 从当前文档读，
/// 对象里 [`REMOVE_SCENE_FIELDS`] 之外的键一律响亮拒绝。
///
/// `setScene` 是**场景级写入**形态（见 [`NoteOp::SetScene`]，
/// [`NoteOp::is_scene_level`]）：载荷是自包含的 `scene` 对象（[`SET_SCENE_FIELDS`]），
/// `create: true` 表示新建（身份必须**不在**文档里，且 `name` 必填），缺省表示更新
/// （身份必须**在**文档里，三个属性按**合并**语义施加，显式 `null` 清空可空的那两个），
/// 撤销载荷 `old_scene` 从当前文档读，操作对象里 [`SET_SCENE_OP_FIELDS`] 之外的键
/// 一律响亮拒绝。
///
/// `removeTrack` 是**唯一的音轨实体级**形态（见 [`NoteOp::RemoveTrack`]，
/// [`NoteOp::is_track_entity_level`]）：它把 `trackId` 那条**音轨本身**从
/// `project.tracks` 取走（[`Op::RemoveTrack`]，连带它自己的 `clips` 摆放与
/// `automation_lanes`），用 [`REMOVE_TRACK_FIELD`] 寻址（与节点 / 边 / 段落 / 场景 /
/// 片段都是**不同的**实体），撤销载荷 `previous_track` 从当前文档读，
/// 对象里 [`REMOVE_TRACK_FIELDS`] 之外的键一律响亮拒绝。⚠ 它与五个**音轨属性级**
/// 形态不是一层：那五个写一条音轨的属性，目标由工具顶层的 `trackId` 给出；
/// 本形态取走音轨本身，目标由本对象自带的 `trackId` 给出。
///
/// # Errors
///
/// - `ops` 不是数组 / 元素不是对象 / 缺字段 / 字段类型不对 / `note` 里有未知键 /
///   开关对象里有 [`TRACK_FLAG_FIELDS`] 之外的键 / `lane` 对象里有
///   [`SET_AUTOMATION_LANE_FIELDS`] 之外的键 / 路由边增益对象里有
///   [`SET_ROUTING_GAIN_FIELDS`] 之外的键 / 断开路由边对象里有
///   [`DISCONNECT_ROUTING_FIELDS`] 之外的键 / 取走路由节点对象里有
///   [`REMOVE_ROUTING_NODE_FIELDS`] 之外的键 / 取走段落对象里有
///   [`REMOVE_SECTION_FIELDS`] 之外的键 / 取走场景对象里有
///   [`REMOVE_SCENE_FIELDS`] 之外的键 / 取走音轨对象里有
///   [`REMOVE_TRACK_FIELDS`] 之外的键 / 写入场景的操作对象里有
///   [`SET_SCENE_OP_FIELDS`] 之外的键 / 写入场景的 `scene` 对象里有
///   [`SET_SCENE_FIELDS`] 之外的键 / `name` 或 `color` 是空串 / `create: true` 而没给
///   `name` →
///   `INVALID_PARAMETER_RANGE`（含未知 `kind`、未知 `lane`、不可写 `lane`、
///   非布尔开关值、未知写模式、既不是数字也不是 `null` 的增益值或速度）；
/// - 音高、力度、时值、概率、连击、微时序越界 → `OUT_OF_RANGE`；
/// - 身份文本不是合法 ULID → `INVALID_PARAMETER_RANGE`。
pub fn parse_ops(value: &Value) -> Result<Vec<NoteOp>, Fault> {
    let Value::Array(items) = value else {
        return Err(Fault::invalid_param_msg("`ops` 必须是数组"));
    };
    if items.is_empty() {
        return Err(Fault::invalid_param_msg(
            "`ops` 不得为空数组（空操作不是一次编辑请求）",
        ));
    }
    let mut parsed = Vec::with_capacity(items.len());
    let mut failures: Vec<(usize, Fault)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match parse_one(item, index) {
            Ok(op) => parsed.push(op),
            Err(fault) => failures.push((index, fault)),
        }
    }
    if failures.is_empty() {
        return Ok(parsed);
    }
    // 单条错误保持既有形状/消息（旧判据逐字依赖）；两条以上才聚合，
    // 一次报全所有可定位错误，并带 0 基 `opIndex`。
    if failures.len() == 1 {
        return Err(failures.pop().expect("刚检查过长度").1);
    }
    Err(ops_validation_failed(failures))
}

/// 把多条 `ops[i]` 失败合成一个**可一次修正**的载荷。
fn ops_validation_failed(failures: Vec<(usize, Fault)>) -> Fault {
    let mut errors: Vec<Value> = Vec::with_capacity(failures.len());
    for (index, fault) in failures {
        let mut detail = Map::new();
        detail.insert("opIndex".to_owned(), Value::from(index));
        match fault {
            Fault::Domain {
                code,
                message,
                data,
            } => {
                detail.insert("code".to_owned(), Value::from(code.as_str()));
                detail.insert("message".to_owned(), Value::from(message));
                if let Some(Value::Object(data)) = data {
                    for key in ["reason", "field", "received", "expected", "accepted"] {
                        if let Some(value) = data.get(key) {
                            detail.insert(key.to_owned(), value.clone());
                        }
                    }
                }
            }
            Fault::Impl { error } => {
                detail.insert("code".to_owned(), Value::from(error.code));
                detail.insert("message".to_owned(), Value::from(error.message));
            }
        }
        if !detail.contains_key("path") {
            let path = detail.get("field").and_then(Value::as_str).map_or_else(
                || format!("ops[{index}]"),
                |field| format!("ops[{index}].{field}"),
            );
            detail.insert("path".to_owned(), Value::from(path));
        }
        errors.push(Value::Object(detail));
    }
    let count = errors.len();
    fault_json!(invalid_param, format!("ops 有 {count} 处可定位错误；按 errors[] 逐条修正后重试"), "reason": "opsValidationFailed",
            "field": "ops",
            "path": "ops",
            "errorCount": count,
            "errors": errors,
            "stateChanged": false,
            "retryable": false,)
}

/// 缺 `kind` 的错误：裸音符对象（含有音符字段却没有 `kind`）要**指名包装形态**。
///
/// T-FIX-863：`create:true` 的描述称 `ops` 只允许 `add`，诱使调用方直接传裸音符
/// 对象；旧错误只说"缺少 `kind`"、不指向包装要求，调用方无从修正（上报人首跑
/// 浪费 5 次 create + 25 次级联 `CLIP_NOT_FOUND`）。裸音符的判定只看三个核心
/// 音符键（`startTick` / `pitch` / `durationTicks`）中有其一 —— 其它无 `kind`
/// 对象仍走统一的缺字段错误。**不自动包装**：解析口径一贯是响亮拒绝、绝不静默
/// 改写（未知键、缺字段、类型错误一律拒）；自动包装会把"忘写 kind"的其它误操作
/// （例如本想 `delete`/`move` 却漏了 kind）静默变成新建音符 —— 一次错写比一次
/// 响亮失败更糟。失败模式本就是"发现不了包装形态"，指名形态的错误在失败点上
/// 正好补上这一课；`create` 参数描述里的显式示例则从源头预防。
fn missing_kind(object: &Map<String, Value>) -> Fault {
    const BARE_NOTE_KEYS: [&str; 3] = ["startTick", "pitch", "durationTicks"];
    if BARE_NOTE_KEYS.iter().any(|key| object.contains_key(*key)) {
        return fault_json!(invalid_param, "ops 元素缺少 `kind`：该对象含有音符字段（startTick/pitch/durationTicks），看起来是裸音符对象；音符须包成 `{\"kind\":\"add\",\"note\":{\"startTick\":0,\"pitch\":60,\"durationTicks\":480}}` 再传，裸音符对象不是合法的操作形态", "reason": "bareNoteNeedsAddWrapper",
                "hint": "把裸音符包成 {\"kind\":\"add\",\"note\":{...}} 再传",);
    }
    missing("kind", "字符串")
}

/// 解析单个操作。`index` 是批内序号（T-FIX-732 确定性身份派生的输入之一）。
fn parse_one(item: &Value, index: usize) -> Result<NoteOp, Fault> {
    let object = item.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`ops` 的元素必须是对象, 实际收到 {item}"))
    })?;
    let kind = match object.get("kind").and_then(Value::as_str) {
        Some(kind) => kind,
        // T-FIX-863：裸音符对象（只有音符字段、没有 `kind`）要**指名包装形态**，
        // 不能只说"缺少 kind"——见 [`missing_kind`]。
        None => return Err(missing_kind(object)),
    };
    match kind {
        "add" => {
            let note = object
                .get("note")
                .and_then(Value::as_object)
                .ok_or_else(|| missing("note", "对象"))?;
            Ok(NoteOp::Add {
                note: Box::new(parse_note(note)?),
            })
        }
        ADD_CHORD_KIND => {
            reject_unknown_keys(
                object,
                &ADD_CHORD_FIELDS,
                ADD_CHORD_KIND,
                "unknownAddChordField",
            )?;
            Ok(NoteOp::AddChord {
                notes: parse_note_batch(object, ADD_CHORD_KIND, index, true)?,
            })
        }
        ADD_NOTES_KIND => {
            reject_unknown_keys(
                object,
                &ADD_NOTES_FIELDS,
                ADD_NOTES_KIND,
                "unknownAddNotesField",
            )?;
            Ok(NoteOp::AddNotes {
                notes: parse_note_batch(object, ADD_NOTES_KIND, index, false)?,
            })
        }
        "delete" => Ok(NoteOp::Delete {
            note_id: read_id(object, "noteId")?,
            // ⭐ 第五份报告 B-4：可选的自带片段寻址（缺省 = 读顶层 `clipId`）。
            clip_id: read_optional_id(object, "clipId")?,
        }),
        "move" => Ok(NoteOp::Move {
            note_id: read_id(object, "noteId")?,
            delta_tick: read_i64(object, "deltaTick")?,
            delta_pitch: read_i8(object, "deltaPitch")?,
        }),
        TRANSPOSE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &TRANSPOSE_CLIP_FIELDS,
                TRANSPOSE_CLIP_KIND,
                "unknownTransposeClipField",
            )?;
            Ok(NoteOp::TransposeClip {
                delta_pitch: read_i8(object, TRANSPOSE_CLIP_DELTA_FIELD)?,
            })
        }
        QUANTIZE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &QUANTIZE_CLIP_FIELDS,
                QUANTIZE_CLIP_KIND,
                "unknownQuantizeClipField",
            )?;
            let grid_ticks = read_u64(object, QUANTIZE_CLIP_GRID_FIELD)?;
            if grid_ticks == 0 {
                return Err(
                    fault_json!(invalid_param, format!("`{QUANTIZE_CLIP_GRID_FIELD}` 必须非零 (0 网格不是网格)"), "reason": "quantizeGridMustBeNonZero",
                        "field": QUANTIZE_CLIP_GRID_FIELD,),
                );
            }
            let strength = match read_optional_u64(object, QUANTIZE_CLIP_STRENGTH_FIELD)? {
                None => 1000u16,
                Some(value) if value <= 1000 => u16::try_from(value).unwrap_or(1000),
                Some(value) => {
                    return Err(
                        fault_json!(out_of_range, format!("`{QUANTIZE_CLIP_STRENGTH_FIELD}` 越界: {value} 不在 0..=1000"), "field": QUANTIZE_CLIP_STRENGTH_FIELD,
                            "value": value,
                            "min": 0,
                            "max": 1000,),
                    );
                }
            };
            Ok(NoteOp::QuantizeClip {
                grid_ticks,
                strength_permille: strength,
            })
        }
        INVERT_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &INVERT_CLIP_FIELDS,
                INVERT_CLIP_KIND,
                "unknownInvertClipField",
            )?;
            let axis_pitch = match read_optional_u64(object, INVERT_CLIP_AXIS_FIELD)? {
                None => None,
                Some(value) if value <= u64::from(MIDI_PITCH_MAX) => {
                    Some(u8::try_from(value).unwrap_or(MIDI_PITCH_MAX))
                }
                Some(value) => {
                    return Err(fault_json!(out_of_range, format!(
                            "`{INVERT_CLIP_AXIS_FIELD}` 越界: {value} 不在 0..={MIDI_PITCH_MAX}"
                        ), "field": INVERT_CLIP_AXIS_FIELD,
                            "value": value,
                            "min": 0,
                            "max": MIDI_PITCH_MAX,));
                }
            };
            Ok(NoteOp::InvertClip { axis_pitch })
        }
        RETROGRADE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &RETROGRADE_CLIP_FIELDS,
                RETROGRADE_CLIP_KIND,
                "unknownRetrogradeClipField",
            )?;
            Ok(NoteOp::RetrogradeClip)
        }
        HUMANIZE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &HUMANIZE_CLIP_FIELDS,
                HUMANIZE_CLIP_KIND,
                "unknownHumanizeClipField",
            )?;
            // `model` 缺省 = 旧均匀；未知值响亮拒绝（不引新 reason 字串）。
            let model = match read_optional_string(object, HUMANIZE_CLIP_MODEL_FIELD)? {
                None => HumanizeModel::Uniform,
                Some(value) => HumanizeModel::parse(&value).ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`model` 必须是 \"uniform\" 或 \"structured\", 实际收到 \"{value}\""
                    ))
                })?,
            };
            // 千分比字段：α 0..=950、HMM 自留 0..=990、Hurst 500..=950、
            // fGn 权重 0..=1000；越界用 `OutOfRange` + 字段数据。
            let ar_alpha_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_AR_ALPHA_FIELD,
                0,
                humanize::MAX_AR_ALPHA_PERMILLE,
            )?;
            let hmm_stay_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_HMM_STAY_FIELD,
                0,
                humanize::MAX_HMM_STAY_PERMILLE,
            )?;
            let hurst_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_HURST_FIELD,
                humanize::MIN_HURST_PERMILLE,
                humanize::MAX_HURST_PERMILLE,
            )?;
            let fgn_weight_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_FGN_WEIGHT_FIELD,
                0,
                humanize::MAX_FGN_WEIGHT_PERMILLE,
            )?;
            Ok(NoteOp::HumanizeClip {
                seed: read_u64(object, HUMANIZE_CLIP_SEED_FIELD)?,
                // T-FIX-866：schema 广播两字段**可选、缺省 0** ⇒ 解析必须同口径；
                // 省略与显式 0 是同一形态（判据 `humanize_clip_optional_jitters_default_to_zero`）。
                time_jitter_ticks: read_optional_u64(object, HUMANIZE_CLIP_TIME_FIELD)?
                    .unwrap_or(0),
                velocity_jitter: read_optional_u16_bounded(
                    object,
                    HUMANIZE_CLIP_VELOCITY_FIELD,
                    0,
                    u16::from(MIDI_VELOCITY_MAX),
                )?
                .map_or(0, |value| u8::try_from(value).unwrap_or(MIDI_VELOCITY_MAX)),
                model,
                timing_std_ticks: read_optional_u64(object, HUMANIZE_CLIP_TIMING_STD_FIELD)?,
                velocity_std: read_optional_u64(object, HUMANIZE_CLIP_VELOCITY_STD_FIELD)?,
                ar_alpha_permille,
                hmm_stay_permille,
                hurst_permille,
                fgn_weight_permille,
            })
        }
        VELOCITY_SHAPE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &VELOCITY_SHAPE_CLIP_FIELDS,
                VELOCITY_SHAPE_CLIP_KIND,
                "unknownVelocityShapeClipField",
            )?;
            // 五个带端各自只判 0..=127；带顺序由 `VelocityShapeParams::validate`
            // 一次判（交叉字段，不造新 reason 字串）。
            let defaults = VelocityShapeParams::default();
            let band = |field: &str, default: u8| -> Result<u8, Fault> {
                match read_optional_u64(object, field)? {
                    None => Ok(default),
                    Some(value) if value <= u64::from(MIDI_VELOCITY_MAX) => {
                        Ok(u8::try_from(value).unwrap_or(MIDI_VELOCITY_MAX))
                    }
                    Some(value) => Err(
                        fault_json!(out_of_range, format!("`{field}` 越界: {value} 不在 0..={MIDI_VELOCITY_MAX}"), "field": field,
                            "value": value,
                            "min": 0,
                            "max": MIDI_VELOCITY_MAX,),
                    ),
                }
            };
            let strength_permille =
                match read_optional_u64(object, VELOCITY_SHAPE_CLIP_STRENGTH_FIELD)? {
                    None => 1000u16,
                    Some(value) if value <= 1000 => u16::try_from(value).unwrap_or(1000),
                    Some(value) => {
                        return Err(fault_json!(out_of_range, format!(
                                "`{}` 越界: {value} 不在 0..=1000",
                                VELOCITY_SHAPE_CLIP_STRENGTH_FIELD
                            ), "field": VELOCITY_SHAPE_CLIP_STRENGTH_FIELD,
                                "value": value,
                                "min": 0,
                                "max": 1000,));
                    }
                };
            let jitter = match read_optional_u64(object, VELOCITY_SHAPE_CLIP_JITTER_FIELD)? {
                None => defaults.jitter,
                Some(value) if value <= u64::from(yeban_model::clip_ops::MAX_SHAPE_JITTER) => {
                    u8::try_from(value).unwrap_or(yeban_model::clip_ops::MAX_SHAPE_JITTER)
                }
                Some(value) => {
                    return Err(fault_json!(out_of_range, format!(
                            "`{}` 越界: {value} 不在 0..={}",
                            VELOCITY_SHAPE_CLIP_JITTER_FIELD,
                            yeban_model::clip_ops::MAX_SHAPE_JITTER
                        ), "field": VELOCITY_SHAPE_CLIP_JITTER_FIELD,
                            "value": value,
                            "min": 0,
                            "max": yeban_model::clip_ops::MAX_SHAPE_JITTER,));
                }
            };
            let params = VelocityShapeParams {
                comfort_min: band(VELOCITY_SHAPE_CLIP_COMFORT_MIN_FIELD, defaults.comfort_min)?,
                comfort_max: band(VELOCITY_SHAPE_CLIP_COMFORT_MAX_FIELD, defaults.comfort_max)?,
                accent_min: band(VELOCITY_SHAPE_CLIP_ACCENT_MIN_FIELD, defaults.accent_min)?,
                ghost_min: band(VELOCITY_SHAPE_CLIP_GHOST_MIN_FIELD, defaults.ghost_min)?,
                ghost_max: band(VELOCITY_SHAPE_CLIP_GHOST_MAX_FIELD, defaults.ghost_max)?,
                strength_permille,
                jitter,
            };
            params
                .validate()
                .map_err(|message| Fault::invalid_param_msg(message.to_owned()))?;
            Ok(NoteOp::VelocityShapeClip {
                seed: read_u64(object, VELOCITY_SHAPE_CLIP_SEED_FIELD)?,
                comfort_min: params.comfort_min,
                comfort_max: params.comfort_max,
                accent_min: params.accent_min,
                ghost_min: params.ghost_min,
                ghost_max: params.ghost_max,
                strength_permille: params.strength_permille,
                jitter: params.jitter,
            })
        }
        CHORD_STAGGER_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &CHORD_STAGGER_CLIP_FIELDS,
                CHORD_STAGGER_CLIP_KIND,
                "unknownChordStaggerClipField",
            )?;
            let stagger_ticks = read_u64(object, CHORD_STAGGER_CLIP_STAGGER_FIELD)?;
            if !(1..=yeban_model::clip_ops::MAX_STAGGER_TICKS).contains(&stagger_ticks) {
                return Err(fault_json!(out_of_range, format!(
                        "`{}` 越界: {stagger_ticks} 不在 1..={}",
                        CHORD_STAGGER_CLIP_STAGGER_FIELD,
                        yeban_model::clip_ops::MAX_STAGGER_TICKS
                    ), "field": CHORD_STAGGER_CLIP_STAGGER_FIELD,
                        "value": stagger_ticks,
                        "min": 1,
                        "max": yeban_model::clip_ops::MAX_STAGGER_TICKS,));
            }
            let direction = match read_optional_string(object, CHORD_STAGGER_CLIP_DIRECTION_FIELD)?
            {
                None => StaggerDirection::Up,
                Some(value) => StaggerDirection::parse(&value).ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`direction` 必须是 \"up\" 或 \"down\", 实际收到 \"{value}\""
                    ))
                })?,
            };
            let jitter_ticks = match read_optional_u64(object, CHORD_STAGGER_CLIP_JITTER_FIELD)? {
                None => 0,
                Some(value) if value <= MICRO_TIMING_MAX_ABS as u64 => value,
                Some(value) => {
                    return Err(fault_json!(out_of_range, format!(
                            "`{}` 越界: {value} 不在 0..={MICRO_TIMING_MAX_ABS}",
                            CHORD_STAGGER_CLIP_JITTER_FIELD
                        ), "field": CHORD_STAGGER_CLIP_JITTER_FIELD,
                            "value": value,
                            "min": 0,
                            "max": MICRO_TIMING_MAX_ABS,));
                }
            };
            let params = ChordStaggerParams {
                stagger_ticks,
                direction,
                jitter_ticks,
            };
            params
                .validate()
                .map_err(|message| Fault::invalid_param_msg(message.to_owned()))?;
            Ok(NoteOp::ChordStaggerClip {
                seed: read_u64(object, CHORD_STAGGER_CLIP_SEED_FIELD)?,
                stagger_ticks: params.stagger_ticks,
                direction: params.direction,
                jitter_ticks: params.jitter_ticks,
            })
        }
        DUPLICATE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &DUPLICATE_CLIP_FIELDS,
                DUPLICATE_CLIP_KIND,
                "unknownDuplicateClipField",
            )?;
            let new_clip_id = read_optional_id(object, DUPLICATE_CLIP_NEW_ID_FIELD)?;
            let name = match object.get(DUPLICATE_CLIP_NAME_FIELD) {
                None | Some(Value::Null) => None,
                Some(value) => Some(read_non_empty_string(
                    DUPLICATE_CLIP_KIND,
                    value,
                    DUPLICATE_CLIP_NAME_FIELD,
                    "duplicateClipNameMustBeNonEmptyString",
                )?),
            };
            let track_id = read_optional_id(object, DUPLICATE_CLIP_TRACK_FIELD)?;
            let start_tick = read_optional_u64(object, DUPLICATE_CLIP_START_FIELD)?;
            let duration_ticks = read_optional_u64(object, DUPLICATE_CLIP_DURATION_FIELD)?;
            // 摆放是二元组：只给 `trackId` 或只给 `startTick` 都撑不起一条摆放。
            if track_id.is_some() != start_tick.is_some() {
                return Err(fault_json!(invalid_param, format!(
                        "`{DUPLICATE_CLIP_KIND}` 的摆放需要 `{DUPLICATE_CLIP_TRACK_FIELD}` 与 \
                         `{DUPLICATE_CLIP_START_FIELD}` **同时**给出 (只给一个无法摆放)"
                    ), "reason": "duplicateClipPlacementPairRequired",
                        "trackId": track_id.is_some(),
                        "startTick": start_tick.is_some(),));
            }
            Ok(NoteOp::DuplicateClip {
                new_clip_id,
                name,
                track_id,
                start_tick,
                duration_ticks,
            })
        }
        "velocity" => Ok(NoteOp::Velocity {
            note_id: read_id(object, "noteId")?,
            velocity: read_range(object, "velocity", 0, MIDI_VELOCITY_MAX)?,
        }),
        SET_NOTE_TIMING_KIND => {
            reject_set_note_timing_fields(object)?;
            Ok(NoteOp::SetTiming {
                note_id: read_id(object, SET_NOTE_TIMING_NOTE_FIELD)?,
                start_tick: read_required_u64(object, SET_NOTE_TIMING_START_FIELD)?,
                duration_ticks: read_required_u64(object, SET_NOTE_TIMING_DURATION_FIELD)?,
            })
        }
        SET_NOTE_EXPRESSION_KIND => {
            reject_set_note_expression_fields(object)?;
            Ok(NoteOp::SetNoteExpression {
                note_id: read_id(object, SET_NOTE_EXPRESSION_NOTE_FIELD)?,
                // ⚠ 三个值**必填、可为 null**（`null` = 清空 = 模型的 `None`）；
                // 缺键是响亮失败（整体替换没有"保留现值"语义）。
                new_probability: read_required_nullable(
                    object,
                    SET_NOTE_EXPRESSION_PROBABILITY_FIELD,
                    read_probability,
                )?,
                new_ratchet: read_required_nullable(
                    object,
                    SET_NOTE_EXPRESSION_RATCHET_FIELD,
                    read_ratchet,
                )?,
                new_micro_timing_ticks: read_required_nullable(
                    object,
                    SET_NOTE_EXPRESSION_MICRO_TIMING_FIELD,
                    read_micro_timing,
                )?,
            })
        }
        SET_NOTE_PITCH_SHAPE_KIND => {
            // ⚠ 未知键拒绝**先**跑：旧值（`oldPitchBendCurve` / `oldSlide`）不在
            // 载荷里 —— 它们由 `compile` 从当前文档读（与 `setNoteExpression` 同口径）。
            reject_set_note_pitch_shape_fields(object)?;
            Ok(NoteOp::SetNotePitchShape {
                note_id: read_id(object, SET_NOTE_PITCH_SHAPE_NOTE_FIELD)?,
                // 弯音在滑音之前（解析顺序，与模型"先滑音后弯音"的值域顺序是两件事）。
                new_bend: read_required_pitch_bend_curve(
                    object,
                    SET_NOTE_PITCH_SHAPE_NEW_BEND_FIELD,
                )?,
                new_slide: read_required_nullable_slide(
                    object,
                    SET_NOTE_PITCH_SHAPE_NEW_SLIDE_FIELD,
                )?,
            })
        }
        SET_PITCH_BEND_POINT_KIND => {
            reject_unknown_keys(
                object,
                &SET_PITCH_BEND_POINT_FIELDS,
                SET_PITCH_BEND_POINT_KIND,
                "unknownSetPitchBendPointField",
            )?;
            Ok(NoteOp::SetNotePitchBendPoint {
                note_id: read_id(object, SET_PITCH_BEND_POINT_NOTE_FIELD)?,
                tick: read_required_u64(object, SET_PITCH_BEND_POINT_TICK_FIELD)?,
                // ⚠ 必填、可为 `null`（`null` = 删除该点；缺键 ⛔ 不等于 `null`）。
                cents: read_required_pitch_bend_cents(object, SET_PITCH_BEND_POINT_CENTS_FIELD)?,
            })
        }
        SET_PARAM_KIND => {
            // ⚠ 未知键拒绝**先**跑：拼错的 `paramNmae` / `laneName` 等必须响亮失败，
            // ⛔ 不能被静默忽略后回退到顶层或缺省值。
            reject_unknown_keys(
                object,
                &SET_PARAM_FIELDS,
                SET_PARAM_KIND,
                "unknownSetParamField",
            )?;
            Ok(NoteOp::SetParam {
                lane: parse_static_lane(object)?,
                value: read_number(object, SET_PARAM_VALUE_FIELD)?,
                // 可选的逐条目标音轨：缺键 = `None` = 回退到顶层 `trackId`（旧调用逐字节不变）。
                track_id: read_optional_id(object, SET_PARAM_TRACK_FIELD)?,
            })
        }
        SET_TRACK_MUTE_KIND => {
            // 先跑未知键拒绝 + 读值（[`parse_track_flag_value`] 的刻意顺序），
            // 再读**可选**的逐条目标音轨。
            let value = parse_track_flag_value(
                object,
                index,
                SET_TRACK_MUTE_KIND,
                TRACK_FLAG_MUTE_ALIAS_FIELD,
            )?;
            Ok(NoteOp::SetTrackFlag {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                flag: TrackFlag::Mute,
                value,
            })
        }
        SET_TRACK_SOLO_KIND => {
            let value = parse_track_flag_value(
                object,
                index,
                SET_TRACK_SOLO_KIND,
                TRACK_FLAG_SOLO_ALIAS_FIELD,
            )?;
            Ok(NoteOp::SetTrackFlag {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                flag: TrackFlag::Solo,
                value,
            })
        }
        SET_TRACK_POLARITY_KIND => {
            let value = parse_track_flag_value(
                object,
                index,
                SET_TRACK_POLARITY_KIND,
                TRACK_FLAG_POLARITY_ALIAS_FIELD,
            )?;
            Ok(NoteOp::SetTrackFlag {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                flag: TrackFlag::Polarity,
                value,
            })
        }
        SET_TRACK_DELAY_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_DELAY_FIELDS,
                SET_TRACK_DELAY_KIND,
                "unknownSetTrackDelayField",
            )?;
            let delay_samples = read_optional_i32(object, SET_TRACK_DELAY_SAMPLES_FIELD)?;
            let delay_ms = read_optional_finite_f64(object, SET_TRACK_DELAY_MS_FIELD)?;
            // ⚠ 两个单位**二选一**：与 `removeAutomationPoint` 的 `pointAddressIsAmbiguous` /
            // `pointAddressRequired` 同一口径（⛔ 不猜调用方想要哪个单位）。
            let (delay_samples, delay_ms) = match (delay_samples, delay_ms) {
                (Some(_), Some(_)) => {
                    return Err(
                        fault_json!(invalid_param, "`delaySamples` 与 `delayMs` 只能给一个（两个单位二选一）".to_owned(), "field": SET_TRACK_DELAY_KIND,
                            "reason": "delayUnitAmbiguous",
                            "unitFields": [SET_TRACK_DELAY_SAMPLES_FIELD, SET_TRACK_DELAY_MS_FIELD],),
                    );
                }
                (None, None) => {
                    return Err(
                        fault_json!(invalid_param, "`delaySamples` 与 `delayMs` 必须给一个（两个单位二选一）".to_owned(), "field": SET_TRACK_DELAY_KIND,
                            "reason": "delayUnitRequired",
                            "unitFields": [SET_TRACK_DELAY_SAMPLES_FIELD, SET_TRACK_DELAY_MS_FIELD],),
                    );
                }
                pair => pair,
            };
            Ok(NoteOp::SetTrackDelay {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                delay_samples,
                delay_ms,
            })
        }
        SET_TRACK_TUNE_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_TUNE_FIELDS,
                SET_TRACK_TUNE_KIND,
                "unknownSetTrackTuneField",
            )?;
            Ok(NoteOp::SetTrackTune {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                // ⚠ `old_tune_cents` 是**占位**：真值由 `compile` 从当前文档读（⛔ 不信调用方）。
                old_tune_cents: 0.0,
                new_tune_cents: read_required_finite_f64(object, SET_TRACK_TUNE_CENTS_FIELD)?,
            })
        }
        SET_TEMPO_KIND => {
            reject_unknown_keys(
                object,
                &SET_TEMPO_FIELDS,
                SET_TEMPO_KIND,
                "unknownSetTempoField",
            )?;
            Ok(NoteOp::SetTempo {
                // ⚠ `old_bpm` 是**占位**：真值由 `compile` 从当前文档读（⛔ 不信调用方）。
                old_bpm: 0.0,
                new_bpm: read_required_finite_f64(object, SET_TEMPO_BPM_FIELD)?,
            })
        }
        SET_CLIP_PLACEMENT_DURATION_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_DURATION_FIELDS,
                SET_CLIP_PLACEMENT_DURATION_KIND,
                "unknownSetClipPlacementDurationField",
            )?;
            Ok(NoteOp::SetClipPlacementDuration {
                track_id: read_id(object, SET_CLIP_PLACEMENT_DURATION_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_DURATION_PLACEMENT_FIELD)?,
                // ⚠ `old_duration_ticks` 是**占位**：真值由 `compile` 从当前文档读。
                old_duration_ticks: 0,
                new_duration_ticks: read_required_u64(
                    object,
                    SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD,
                )?,
            })
        }
        SET_CLIP_PLACEMENT_OFFSET_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_OFFSET_FIELDS,
                SET_CLIP_PLACEMENT_OFFSET_KIND,
                "unknownSetClipPlacementOffsetField",
            )?;
            Ok(NoteOp::SetClipPlacementOffset {
                track_id: read_id(object, SET_CLIP_PLACEMENT_OFFSET_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_OFFSET_PLACEMENT_FIELD)?,
                // ⚠ `old_offset_samples` 是**占位**：真值由 `compile` 从当前文档读。
                old_offset_samples: 0,
                new_offset_samples: read_required_i32(
                    object,
                    SET_CLIP_PLACEMENT_OFFSET_OFFSET_FIELD,
                )?,
            })
        }
        SET_CLIP_PLACEMENT_FADE_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_FADE_FIELDS,
                SET_CLIP_PLACEMENT_FADE_KIND,
                "unknownSetClipPlacementFadeField",
            )?;
            Ok(NoteOp::SetClipPlacementFade {
                track_id: read_id(object, SET_CLIP_PLACEMENT_FADE_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_FADE_PLACEMENT_FIELD)?,
                // ⚠ 旧值是**占位**：真值由 `compile` 从当前文档读（⛔ 载荷只带新值）。
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: read_required_optional_u64(object, FADE_IN_TICKS_FIELD)?,
                new_fade_out_ticks: read_required_optional_u64(object, FADE_OUT_TICKS_FIELD)?,
            })
        }
        SET_TRACK_COLOR_KIND => {
            reject_set_track_color_fields(object)?;
            Ok(NoteOp::SetTrackColor {
                track_id: read_id(object, SET_TRACK_COLOR_TRACK_FIELD)?,
                // ⚠ `old_color` 是**占位**：真值由 `compile` 从当前文档读。
                old_color: None,
                new_color: match object.get(SET_TRACK_COLOR_COLOR_FIELD) {
                    // ⚠ **缺键 ≠ 清除**：本形态是单字段设值 ⇒ 缺键响亮拒绝。
                    None => {
                        return Err(missing(
                            SET_TRACK_COLOR_COLOR_FIELD,
                            "非空字符串或 null（null 表示清除、回退品牌分支 `#2C3A63`）",
                        ));
                    }
                    Some(Value::Null) => None,
                    Some(value) => Some(read_non_empty_string(
                        SET_TRACK_COLOR_KIND,
                        value,
                        SET_TRACK_COLOR_COLOR_FIELD,
                        "trackColorMustBeNonEmptyString",
                    )?),
                },
            })
        }
        SET_TRACK_SAMPLER_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_SAMPLER_FIELDS,
                SET_TRACK_SAMPLER_KIND,
                "unknownSetTrackSamplerField",
            )?;
            Ok(NoteOp::SetTrackSampler {
                track_id: read_id(object, SET_TRACK_SAMPLER_TRACK_FIELD)?,
                // ⚠ `old_sampler` 是**占位**：真值由 `compile` 从当前文档读。
                old_sampler: None,
                new_sampler: match object.get(SET_TRACK_SAMPLER_SAMPLER_FIELD) {
                    // ⚠ **缺键 ≠ 解绑**：本形态是单字段设值 ⇒ 缺键响亮拒绝。
                    None => {
                        return Err(missing(
                            SET_TRACK_SAMPLER_SAMPLER_FIELD,
                            "非空字符串、{path, noteOctaveOverride?} 对象或 null（null 表示解绑、这条轨回到不用采样器）",
                        ));
                    }
                    Some(value) => read_sampler_binding(value)?,
                },
            })
        }
        SET_CLIP_PLACEMENT_MUTED_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_MUTED_FIELDS,
                SET_CLIP_PLACEMENT_MUTED_KIND,
                "unknownSetClipPlacementMutedField",
            )?;
            Ok(NoteOp::SetClipPlacementMuted {
                track_id: read_id(object, SET_CLIP_PLACEMENT_MUTED_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_MUTED_PLACEMENT_FIELD)?,
                // ⚠ `old_muted` 是**占位**：真值由 `compile` 从当前文档读。
                old_muted: false,
                new_muted: read_required_bool(object, SET_CLIP_PLACEMENT_MUTED_MUTED_FIELD)?,
            })
        }
        SET_CLIP_PLACEMENT_LOOP_KIND => {
            reject_set_clip_placement_loop_fields(object)?;
            Ok(NoteOp::SetClipPlacementLoop {
                track_id: read_id(object, SET_CLIP_PLACEMENT_LOOP_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_LOOP_PLACEMENT_FIELD)?,
                // ⚠ `old_loop_config` 是**占位**：真值由 `compile` 从当前文档读
                // （⛔ 载荷只带新值；旧值键会被 `reject_set_clip_placement_loop_fields`
                // 当作未知键响亮拒绝）。
                old_loop_config: LoopConfig::default(),
                new_loop_config: LoopConfig {
                    // ⚠ 三个键**全部必填**（整体替换，⛔ 不是合并式 patch）。
                    enabled: read_required_bool(object, LOOP_ENABLED_FIELD)?,
                    start_tick: read_required_u64(object, LOOP_START_TICK_FIELD)?,
                    end_tick: read_required_u64(object, LOOP_END_TICK_FIELD)?,
                },
            })
        }
        SET_DEVICE_BYPASSED_KIND => {
            reject_unknown_keys(
                object,
                &SET_DEVICE_BYPASSED_FIELDS,
                SET_DEVICE_BYPASSED_KIND,
                "unknownSetDeviceBypassedField",
            )?;
            Ok(NoteOp::SetDeviceBypassed {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
                // ⚠ `old_bypassed` 是**占位**：真值由 `compile` 从当前文档读。
                old_bypassed: false,
                new_bypassed: read_required_bool(object, SET_DEVICE_BYPASSED_BYPASSED_FIELD)?,
            })
        }
        SET_DEVICE_NAME_KIND => {
            reject_unknown_keys(
                object,
                &SET_DEVICE_NAME_FIELDS,
                SET_DEVICE_NAME_KIND,
                "unknownSetDeviceNameField",
            )?;
            Ok(NoteOp::SetDeviceName {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
                // ⚠ `old_name` 是**占位**：真值由 `compile` 从当前文档读。
                old_name: String::new(),
                new_name: read_required_string(object, SET_DEVICE_NAME_NAME_FIELD)?,
            })
        }
        SET_CLIP_NAME_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_NAME_FIELDS,
                SET_CLIP_NAME_KIND,
                "unknownSetClipNameField",
            )?;
            Ok(NoteOp::SetClipName {
                clip_id: read_id(object, SET_CLIP_NAME_CLIP_FIELD)?,
                // ⚠ `old_name` 是**占位**：真值由 `compile` 从当前文档读。
                old_name: String::new(),
                new_name: read_required_string(object, SET_CLIP_NAME_NAME_FIELD)?,
            })
        }
        SET_CLIP_GAIN_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_GAIN_FIELDS,
                SET_CLIP_GAIN_KIND,
                "unknownSetClipGainField",
            )?;
            Ok(NoteOp::SetClipGain {
                clip_id: read_id(object, SET_CLIP_GAIN_CLIP_FIELD)?,
                // ⚠ `old_gain_db` 是**占位**：真值由 `compile` 从当前文档读
                // （MIDI 片段读不到它 ⇒ compile 必须**先**做内容类型门）。
                old_gain_db: 0.0,
                // `read_number` 在**收窄到 f32 之后**判有限性（`1e300 ⇒ inf` 也被拒）。
                new_gain_db: read_number(object, SET_CLIP_GAIN_GAIN_FIELD)?,
            })
        }
        SET_TRACK_NAME_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_NAME_FIELDS,
                SET_TRACK_NAME_KIND,
                "unknownSetTrackNameField",
            )?;
            Ok(NoteOp::SetTrackName {
                track_id: read_id(object, SET_TRACK_NAME_TRACK_FIELD)?,
                // ⚠ `old_name` 是**占位**：真值由 `compile` 从当前文档读。
                old_name: String::new(),
                new_name: read_required_string(object, SET_TRACK_NAME_NAME_FIELD)?,
            })
        }
        SET_AUTHOR_KIND => {
            reject_unknown_keys(
                object,
                &SET_AUTHOR_FIELDS,
                SET_AUTHOR_KIND,
                "unknownSetAuthorField",
            )?;
            Ok(NoteOp::SetAuthor {
                // ⚠ `old_author` 是**占位**：真值由 `compile` 从当前文档读。
                old_author: String::new(),
                new_author: read_required_string(object, SET_AUTHOR_AUTHOR_FIELD)?,
            })
        }
        SET_TITLE_KIND => {
            reject_unknown_keys(
                object,
                &SET_TITLE_FIELDS,
                SET_TITLE_KIND,
                "unknownSetTitleField",
            )?;
            Ok(NoteOp::SetTitle {
                // ⚠ `old_title` 是**占位**：真值由 `compile` 从当前文档读。
                old_title: String::new(),
                new_title: read_required_string(object, SET_TITLE_TITLE_FIELD)?,
            })
        }
        SET_LYRICS_KIND => {
            reject_set_lyrics_fields(object)?;
            match (
                object.get(SET_LYRICS_LINES_FIELD),
                object.get(SET_LYRICS_LRC_FIELD),
            ) {
                (Some(_), Some(_)) => Err(fault_json!(invalid_param, format!(
                        "`{SET_LYRICS_LINES_FIELD}` 与 `{SET_LYRICS_LRC_FIELD}` 必须**恰好给一个**（两个都给了）"
                    ), "reason": "lyricsFormAmbiguous")),
                (None, None) => Err(fault_json!(invalid_param, format!(
                        "`{SET_LYRICS_LINES_FIELD}` 与 `{SET_LYRICS_LRC_FIELD}` 必须**恰好给一个**（两个都没给）"
                    ), "reason": "lyricsFormRequired")),
                (Some(lines), None) => Ok(NoteOp::SetLyrics {
                    // ⚠ `old_lines` 是**占位**：真值由 `compile` 从当前文档读。
                    old_lines: Vec::new(),
                    new_lines: parse_lyric_lines(lines)?,
                    lrc_text: None,
                }),
                (None, Some(_)) => Ok(NoteOp::SetLyrics {
                    old_lines: Vec::new(),
                    new_lines: Vec::new(),
                    lrc_text: Some(read_required_string(object, SET_LYRICS_LRC_FIELD)?),
                }),
            }
        }
        SET_TIME_SIGNATURE_KIND => {
            reject_set_time_signature_fields(object)?;
            // ⚠ **缺键 ⛔ 不等于"用默认 4/4"**：`parse_time_signature(None)` 的缺省语义
            // 只属于 `create:true` 的**可选**实参；本形态是**单字段设值** ⇒ 缺键响亮拒绝
            // （与 `setTempo` 缺 `bpm` 同口径）。
            let value = object.get(SET_TIME_SIGNATURE_FIELD).ok_or_else(|| {
                missing(
                    SET_TIME_SIGNATURE_FIELD,
                    "\"N/D\" 文本 (例: \"3/4\"、\"6/8\") 或对象 {\"numerator\":3,\"denominator\":4}",
                )
            })?;
            Ok(NoteOp::SetTimeSignature {
                // ⚠ `old_time_signature` 是**占位**：真值由 `compile` 从当前文档读。
                old_time_signature: TimeSignature::default(),
                // ⭐ 形状 + 取值都走 `create:true` 用的**同一个**解析器
                // （内部唯一判定 = `TimeSignature::validate`）⇒ ⛔ 没有第二张值域表。
                new_time_signature: parse_time_signature(Some(value))?,
            })
        }
        SET_KEY_SIGNATURE_KIND => {
            reject_set_key_signature_fields(object)?;
            let value = object.get(SET_KEY_SIGNATURE_FIELD).ok_or_else(|| {
                missing(
                    SET_KEY_SIGNATURE_FIELD,
                    "调号对象 ({\"sharpsFlats\": -7..=7, \"isMinor\": bool}) 或 null",
                )
            })?;
            Ok(NoteOp::SetKeySignature {
                old_key_signature: None,
                new_key_signature: parse_key_signature(value)?,
            })
        }
        SET_TEMPO_POINT_KIND => {
            reject_set_tempo_point_fields(object)?;
            let tick = read_required_u64_at_least_one(object, SET_TEMPO_POINT_TICK_FIELD)?;
            let new_bpm = match object.get(SET_TEMPO_POINT_BPM_FIELD) {
                // ⚠ **缺键 ≠ 删除**：`null` 是"删除该映射点"的唯一拼法 ⇒ 缺键响亮拒绝
                // （与 `setTempo` 缺 `bpm` 同口径）。
                None => {
                    return Err(missing(
                        SET_TEMPO_POINT_BPM_FIELD,
                        "数字 (20.0..=999.0) 或 null（null = 删除该速度映射点）",
                    ));
                }
                Some(Value::Null) => None,
                Some(_) => {
                    let bpm = read_required_finite_f64(object, SET_TEMPO_POINT_BPM_FIELD)?;
                    // ⚠ 区间在**解析期**提前拒（模型 `Op::SetTempoPoint` 的前置条件也拒
                    // 同一区间）：与 `setTempo` 同源，⛔ 不抄第二张表。
                    if !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM)
                        .contains(&bpm)
                    {
                        return Err(fault_json!(invalid_param, format!(
                                "速度映射点必须在 {}..={} BPM, 实际收到 {bpm}",
                                yeban_model::project::MIN_BPM,
                                yeban_model::project::MAX_BPM
                            ), "reason": "bpmOutOfRange",
                                "received": bpm,
                                "min": yeban_model::project::MIN_BPM,
                                "max": yeban_model::project::MAX_BPM,));
                    }
                    Some(bpm)
                }
            };
            Ok(NoteOp::SetTempoPoint {
                tick,
                // ⚠ `old_bpm` 是**占位**：真值由 `compile` 从当前文档读（⛔ 不信调用方）。
                old_bpm: None,
                new_bpm,
            })
        }
        SET_TIME_SIGNATURE_POINT_KIND => {
            reject_unknown_keys(
                object,
                &SET_TIME_SIGNATURE_POINT_FIELDS,
                SET_TIME_SIGNATURE_POINT_KIND,
                "unknownSetTimeSignaturePointField",
            )?;
            let tick = read_required_u64_at_least_one(object, SET_TIME_SIGNATURE_POINT_TICK_FIELD)?;
            let value = object
                .get(SET_TIME_SIGNATURE_POINT_TS_FIELD)
                .ok_or_else(|| {
                    missing(
                        SET_TIME_SIGNATURE_POINT_TS_FIELD,
                        "\"N/D\" 文本 (例: \"3/4\"、\"6/8\") 或对象 {\"numerator\":3,\"denominator\":4}，或 null（null = 删除该拍号映射点）",
                    )
                })?;
            let new_time_signature = if value.is_null() {
                // ⚠ **缺键 ≠ 删除**（上面已响亮拒绝）；`null` 是"删除该映射点"的唯一拼法。
                None
            } else {
                // ⭐ 形状 + 取值都走 `create:true` 用的**同一个**解析器
                // （内部唯一判定 = `TimeSignature::validate`）⇒ ⛔ 没有第二张值域表。
                Some(parse_time_signature(Some(value))?)
            };
            Ok(NoteOp::SetTimeSignaturePoint {
                tick,
                // ⚠ `old_time_signature` 是**占位**：真值由 `compile` 从当前文档读。
                old_time_signature: None,
                new_time_signature,
            })
        }
        SET_TRANSPORT_CONFIG_KIND => Ok(NoteOp::SetTransportConfig {
            new_config: parse_transport_config(object)?,
        }),
        SET_AUTOMATION_LANE_KIND => Ok(NoteOp::SetLane {
            edit: parse_lane_edit(object)?,
        }),
        REMOVE_AUTOMATION_POINT_KIND => {
            let (spec, address) = parse_point_removal(object)?;
            Ok(NoteOp::RemovePoint { spec, address })
        }
        SET_ASSET_KIND => {
            reject_set_asset_fields(object)?;
            let asset_hash = AssetHash::parse(
                object
                    .get(REMOVE_ASSET_HASH_FIELD)
                    .and_then(Value::as_str)
                    .ok_or_else(|| missing(REMOVE_ASSET_HASH_FIELD, "SHA-256 十六进制"))?,
            )
            .map_err(|error| {
                fault_json!(invalid_param, format!("`{REMOVE_ASSET_HASH_FIELD}` 不是合法 SHA-256: {error}"), "field": REMOVE_ASSET_HASH_FIELD)
            })?;
            let license = match object.get(SET_ASSET_LICENSE_FIELD) {
                None => None,
                Some(value) => Some(read_non_empty_string(
                    SET_ASSET_KIND,
                    value,
                    SET_ASSET_LICENSE_FIELD,
                    "assetLicenseMustBeNonEmptyString",
                )?),
            };
            let original_path = match object.get(SET_ASSET_ORIGINAL_PATH_FIELD) {
                None => None,
                Some(value) => Some(read_non_empty_string(
                    SET_ASSET_KIND,
                    value,
                    SET_ASSET_ORIGINAL_PATH_FIELD,
                    "assetOriginalPathMustBeNonEmptyString",
                )?),
            };
            let patch = AssetPatch {
                license,
                original_path,
            };
            // ⚠ 至少给一个可改字段：一个字段都不给是一次**无操作** ⇒ 响亮拒绝
            // （与 `setScene` 的 `sceneNameRequiredWhenCreating` 同一条纪律：
            //  让"我以为我改了"在编译期就变成错误）。
            if patch.is_empty() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_ASSET_KIND}` 至少要给一个可改字段 \
                         (`{SET_ASSET_LICENSE_FIELD}` 或 `{SET_ASSET_ORIGINAL_PATH_FIELD}`)"
                    ), "reason": "assetPatchIsEmpty",
                        "mutableFields": [
                            SET_ASSET_LICENSE_FIELD,
                            SET_ASSET_ORIGINAL_PATH_FIELD,
                        ],
                        "hint": "`hash`/`byteLen`/`mediaKind` 是**内容身份或内容事实**, \
                                 ⛔ 不可改; 只想改许可就给 `license`",));
            }
            Ok(NoteOp::SetAsset { asset_hash, patch })
        }
        REMOVE_ASSET_KIND => {
            reject_remove_asset_fields(object)?;
            Ok(NoteOp::RemoveAsset {
                asset_hash: AssetHash::parse(
                    object
                        .get(REMOVE_ASSET_HASH_FIELD)
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing(REMOVE_ASSET_HASH_FIELD, "SHA-256 十六进制"))?,
                )
                .map_err(|error| {
                    fault_json!(invalid_param, format!("`{REMOVE_ASSET_HASH_FIELD}` 不是合法 SHA-256: {error}"), "field": REMOVE_ASSET_HASH_FIELD)
                })?,
            })
        }
        REMOVE_CLIP_KIND => {
            reject_remove_clip_fields(object)?;
            Ok(NoteOp::RemoveClip)
        }
        REMOVE_TRACK_KIND => {
            reject_remove_track_fields(object)?;
            Ok(NoteOp::RemoveTrack {
                track_id: read_id(object, REMOVE_TRACK_FIELD)?,
            })
        }
        INSERT_DEVICE_KIND => {
            reject_insert_device_fields(object)?;
            let track_id = read_optional_id(object, DEVICE_TRACK_FIELD)?;
            let payload = object
                .get(DEVICE_PAYLOAD_FIELD)
                .and_then(Value::as_object)
                .ok_or_else(|| missing(DEVICE_PAYLOAD_FIELD, "对象"))?;
            let (device, derived_batch) = parse_device(
                payload,
                track_id.as_ref().unwrap_or(&EntityId::default()),
                index,
            )?;
            let slot_index = match object.get(DEVICE_SLOT_FIELD) {
                None => None,
                Some(_) => Some(read_usize(object, DEVICE_SLOT_FIELD)?),
            };
            Ok(NoteOp::InsertDevice {
                // T-FIX-652：省略 = 回退顶层 `trackId`（由 `compile` 解析）。
                track_id,
                slot_index,
                device,
                derive_device_id_from_batch: derived_batch.then_some(index),
            })
        }
        REMOVE_DEVICE_KIND => {
            reject_remove_device_fields(object)?;
            Ok(NoteOp::RemoveDevice {
                // T-FIX-652：省略 = 回退顶层 `trackId`（由 `compile` 解析）。
                track_id: read_optional_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
            })
        }
        MOVE_DEVICE_KIND => {
            reject_move_device_fields(object)?;
            Ok(NoteOp::MoveDevice {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                from_slot: read_usize(object, "fromSlot")?,
                to_slot: read_usize(object, "toSlot")?,
            })
        }
        SET_ROUTING_GAIN_KIND => {
            reject_routing_gain_fields(object)?;
            Ok(NoteOp::SetRoutingGain {
                edge_id: read_id(object, SET_ROUTING_GAIN_EDGE_FIELD)?,
                gain_db: read_routing_gain(object)?,
            })
        }
        CONNECT_ROUTING_KIND => {
            reject_connect_routing_fields(object)?;
            Ok(NoteOp::ConnectRouting {
                edge_id: read_id(object, CONNECT_EDGE_FIELD)?,
                source_node: read_id(object, CONNECT_SOURCE_FIELD)?,
                destination_node: read_id(object, CONNECT_DESTINATION_FIELD)?,
                kind: read_required_routing_kind(object, CONNECT_EDGE_KIND_FIELD)?,
                gain_db: read_optional_finite_f32(object, CONNECT_GAIN_FIELD)?,
            })
        }
        DISCONNECT_ROUTING_KIND => {
            reject_disconnect_routing_fields(object)?;
            Ok(NoteOp::DisconnectRouting {
                edge_id: read_id(object, ROUTING_EDGE_FIELD)?,
            })
        }
        ADD_TRACK_KIND => {
            let (track, derived_id_from_batch) = parse_new_track(object, index)?;
            Ok(NoteOp::AddTrack {
                track,
                derived_id_from_batch,
            })
        }
        ADD_ROUTING_NODE_KIND => {
            reject_add_routing_node_fields(object)?;
            Ok(NoteOp::AddRoutingNode {
                node_id: read_id(object, ROUTING_NODE_FIELD)?,
            })
        }
        REMOVE_ROUTING_NODE_KIND => {
            reject_remove_routing_node_fields(object)?;
            Ok(NoteOp::RemoveRoutingNode {
                node_id: read_id(object, ROUTING_NODE_FIELD)?,
            })
        }
        REMOVE_SECTION_KIND => {
            reject_remove_section_fields(object)?;
            // ⭐ T-FIX-563：`sectionId` / `sectionName` 二选一（并存时响亮拒绝，不猜；
            // 都不给响亮缺参）。`sectionName` 在 `plan_edit_notes` 里解析成身份，
            // 解析后 `section_name` 被取走、只剩 `section_id`。
            let has_id = !matches!(object.get(SECTION_FIELD), None | Some(Value::Null));
            let section_name = match object.get(SECTION_NAME_REF_FIELD) {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) => Some(name.clone()),
                Some(_) => {
                    return Err(Fault::invalid_param_msg(
                        "`removeSection.sectionName` 必须是字符串".to_owned(),
                    ));
                }
            };
            if has_id && section_name.is_some() {
                return Err(
                    fault_json!(invalid_param, "`removeSection` 只能给 `sectionId` 与 `sectionName` 其中一个（并存时不猜）"
                        .to_owned(), "reason": "sectionRefConflict",
                        "hint": "只给一个，或确认它们指向同一段落",),
                );
            }
            let section_id = if has_id {
                read_id(object, SECTION_FIELD)?
            } else if section_name.is_none() {
                return Err(Fault::invalid_param_msg(
                    "缺少必填参数 `sectionId`（或 `sectionName`，按名取走段落）".to_owned(),
                ));
            } else {
                EntityId::default()
            };
            Ok(NoteOp::RemoveSection {
                section_id,
                section_name,
            })
        }
        REMOVE_SCENE_KIND => {
            reject_remove_scene_fields(object)?;
            Ok(NoteOp::RemoveScene {
                scene_id: read_id(object, SCENE_FIELD)?,
            })
        }
        SET_SECTION_KIND => {
            reject_unknown_keys(
                object,
                &SET_SECTION_OP_FIELDS,
                SET_SECTION_KIND,
                "unknownSetSectionOpField",
            )?;
            let payload = object
                .get(SECTION_PAYLOAD_FIELD)
                .and_then(Value::as_object)
                .ok_or_else(|| missing(SECTION_PAYLOAD_FIELD, "对象"))?;
            reject_set_section_fields(payload)?;
            let section_id = read_id(payload, SECTION_FIELD)?;
            let create = read_optional_scene_bool(payload, SECTION_CREATE_FIELD)?.unwrap_or(false);
            let patch = parse_section_patch(payload)?;
            // 与 `setScene` 的 `create` 分支**同一条理由**：模型的 `SectionV3::name`
            // 没有校验, 空名会静默落盘 (而段落名是用户在编曲视图里唯一能读到的标签)。
            if create && patch.name.is_none() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_SECTION_KIND}` 且 `{SECTION_CREATE_FIELD}: true` 时必须给出 \
                         `{SECTION_NAME_FIELD}`: 模型的 `SectionV3::name` 没有校验, \
                         空名会静默落盘"
                    ), "field": format!("{SECTION_PAYLOAD_FIELD}.{SECTION_NAME_FIELD}"),
                        "reason": "sectionNameRequiredWhenCreating",
                        "hint": "新建段落必须有名 (`name` 是非空字符串); \
                                 只想改名字/区间/色标就不要给 `create: true`",));
            }
            Ok(NoteOp::SetSection {
                section_id,
                create,
                patch,
            })
        }
        SET_SCENE_KIND => {
            reject_set_scene_op_fields(object)?;
            let payload = object
                .get(SCENE_PAYLOAD_FIELD)
                .and_then(Value::as_object)
                .ok_or_else(|| missing(SCENE_PAYLOAD_FIELD, "对象"))?;
            reject_set_scene_fields(payload)?;
            let scene_id = read_id(payload, SCENE_FIELD)?;
            let create = read_optional_scene_bool(payload, SCENE_CREATE_FIELD)?.unwrap_or(false);
            let patch = parse_scene_patch(payload)?;
            if create && patch.name.is_none() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_SCENE_KIND}` 且 `{SCENE_CREATE_FIELD}: true` 时必须给出 \
                         `{SCENE_NAME_FIELD}`: 模型的 `SceneV3::name` 没有校验, \
                         空名会静默落盘"
                    ), "field": format!("{SCENE_PAYLOAD_FIELD}.{SCENE_NAME_FIELD}"),
                        "reason": "sceneNameRequiredWhenCreating",
                        "hint": "新建场景必须有名 (`name` 是非空字符串); \
                                 只想改名字/速度/色标就不要给 `create: true`",));
            }
            Ok(NoteOp::SetScene {
                scene_id,
                create,
                patch,
            })
        }
        other => Err(
            fault_json!(invalid_param, format!("未知 `kind`: `{other}`"), "supportedKinds": OP_KINDS),
        ),
    }
}

/// 非音频片段用 `setClipPlacementFade` 改淡值时的结构化拒绝。
///
/// 复用既有 `placementFieldNotApplicable`（“字段已知、但这个目标上不适用”）：
/// MIDI / 乐器片段的排程路径不读 `fade_in_ticks` / `fade_out_ticks`，接了只会持久化
/// 一个永远不生效的旋钮。⛔ 不新增 `reason` 名。
fn reject_set_clip_placement_fade_on_non_audio(clip_id: &EntityId) -> Fault {
    fault_json!(invalid_param, format!(
            "`{SET_CLIP_PLACEMENT_FADE_KIND}` 只适用于**音频**片段: 片段 {clip_id} 是 MIDI/乐器内容，渲染路径不使用淡入淡出"
        ), "reason": "placementFieldNotApplicable",
            "field": FADE_IN_TICKS_FIELD,
            "placementKind": SET_CLIP_PLACEMENT_FADE_KIND,
            "clipId": clip_id.to_canonical_string(),
            "clipContent": "midi",
            "hint": "MIDI 片段没有可淡的音频包络；要淡入淡出就把音频片段摆上来，或改用音频片段",)
}

/// 解析 `addChord` / `addNotes` 的 `notes` 数组（T-FIX-831）。
///
/// 每个元素都是 [`parse_note`] 的完整音符形状；空数组 ⇒ `emptyNoteBatch`；
/// 同一批里两个音符的 `(startTick, pitch, durationTicks)` 完全相同 ⇒
/// `duplicateNoteInBatch`（它们会派生出**同一个**确定性音符身份，第二个会把
/// 第一个静默顶掉 —— 默认不能静默，解析期就响亮拒绝）。
/// `chord == true`（`addChord`）时再核对同组起点：首音的 `start_tick` 是锚，
/// 之后任一音起点不同 ⇒ `chordStartTickMismatch`，`data` 点名
/// `opIndex`（第几组）/ `noteIndex` / 期望与实际起点。
fn parse_note_batch(
    object: &Map<String, Value>,
    kind: &str,
    op_index: usize,
    chord: bool,
) -> Result<Vec<MidiNote>, Fault> {
    let field = if chord {
        ADD_CHORD_NOTES_FIELD
    } else {
        ADD_NOTES_NOTES_FIELD
    };
    let array = object
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| missing(field, "数组"))?;
    if array.is_empty() {
        return Err(
            fault_json!(invalid_param, format!("`{kind}` 的 `{field}` 不得为空数组（空操作不是一次编辑请求）"), "reason": "emptyNoteBatch",
                "kind": kind,
                "opIndex": op_index,),
        );
    }
    let mut notes = Vec::with_capacity(array.len());
    for (note_index, item) in array.iter().enumerate() {
        let note_object = item.as_object().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`{kind}` 的 `{field}[{note_index}]` 必须是对象"))
        })?;
        notes.push(parse_note(note_object)?);
    }
    // 同批里两个音符派生出同一个确定性身份 ⇒ 第二个会把第一个静默顶掉。
    for (index, note) in notes.iter().enumerate() {
        if notes[..index].iter().any(|other| {
            other.start_tick == note.start_tick
                && other.pitch == note.pitch
                && other.duration_ticks == note.duration_ticks
        }) {
            return Err(fault_json!(invalid_param, format!(
                    "`{kind}` 的 `{field}[{index}]` 与同批另一音符的 \
                     (startTick, pitch, durationTicks) 完全相同，会派生出同一个音符身份"
                ), "reason": "duplicateNoteInBatch",
                    "kind": kind,
                    "opIndex": op_index,
                    "noteIndex": index,
                    "startTick": note.start_tick,
                    "pitch": note.pitch,
                    "durationTicks": note.duration_ticks,));
        }
    }
    if chord {
        let anchor = notes[0].start_tick;
        for (note_index, note) in notes.iter().enumerate() {
            if note.start_tick != anchor {
                return Err(fault_json!(invalid_param, format!(
                        "`{kind}` 第 {op_index} 组（ops[{op_index}]）的起点不齐：\
                         第 {note_index} 个音符起点 {} ≠ 同组起点 {anchor}",
                        note.start_tick
                    ), "reason": "chordStartTickMismatch",
                        "kind": kind,
                        "opIndex": op_index,
                        "noteIndex": note_index,
                        "chordStartTick": anchor,
                        "startTick": note.start_tick,));
            }
        }
    }
    Ok(notes)
}

/// 读 `setTrackSampler` 的 `sampler` 值 ⇒ 模型绑定（`None` = 解绑）。
///
/// 三种形状（见 [`SET_TRACK_SAMPLER_SAMPLER_FIELD`] 文档）：字符串（只给
/// 路径、八度覆盖恒 `None`）、对象（路径 + 可选八度覆盖 (c)）、`null`
/// （解绑）。对象内未知键、缺 `path`、非八度步的覆盖值一律响亮拒绝 ——
/// ⛔ 不许静默忽略用户写错的键（默认不能静默）。
///
/// # Errors
///
/// 对象含未知键 → `unknownSamplerBindingField`；对象缺 `path` → 缺键
/// 拒绝；`path` 非非空字符串 → `trackSamplerMustBeNonEmptyString`；
/// 覆盖值非法 → `samplerOctaveOverrideMustBeOctaveStep`。
fn read_sampler_binding(value: &Value) -> Result<Option<SamplerBinding>, Fault> {
    match value {
        Value::Null => Ok(None),
        Value::Object(binding) => {
            reject_unknown_keys(
                binding,
                &SET_TRACK_SAMPLER_OBJECT_FIELDS,
                SET_TRACK_SAMPLER_KIND,
                "unknownSamplerBindingField",
            )?;
            let path = match binding.get(SET_TRACK_SAMPLER_PATH_FIELD) {
                None => {
                    return Err(missing(
                        "sampler.path",
                        "非空字符串（对象形 sampler 必须给 path）",
                    ));
                }
                Some(path_value) => read_non_empty_string(
                    SET_TRACK_SAMPLER_SAMPLER_FIELD,
                    path_value,
                    SET_TRACK_SAMPLER_PATH_FIELD,
                    "trackSamplerMustBeNonEmptyString",
                )?,
            };
            Ok(Some(SamplerBinding {
                note_octave_override: read_sampler_octave_override(binding)?,
                path,
            }))
        }
        _ => Ok(Some(SamplerBinding {
            note_octave_override: None,
            path: read_non_empty_string(
                SET_TRACK_SAMPLER_KIND,
                value,
                SET_TRACK_SAMPLER_SAMPLER_FIELD,
                "trackSamplerMustBeNonEmptyString",
            )?,
        })),
    }
}

/// 读对象形 `sampler` 的八度覆盖 (c)：缺键 / `null` ⇒ `None`（不设覆盖、
/// 走自动检测 (b)）；整数且是八度步 ⇒ `Some(step)`；其余（非整数如
/// `12.5`、字符串、非八度步如 `13`）⇒ 响亮拒绝，⛔ 不取整、不钳位。
fn read_sampler_octave_override(binding: &Map<String, Value>) -> Result<Option<i32>, Fault> {
    let value = some_or_return!(
        binding.get(SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD),
        Ok(None)
    );
    if value.is_null() {
        return Ok(None);
    }
    let step = value.as_i64().and_then(|raw| i32::try_from(raw).ok());
    match step {
        Some(step) if SamplerBinding::is_valid_octave_override(step) => Ok(Some(step)),
        _ => Err(fault_json!(invalid_param, format!(
                "`setTrackSampler.sampler.noteOctaveOverride` 必须是八度步整数（-24/-12/0/12/24）或 null, 实际收到 {value}"
            ), "field": "sampler.noteOctaveOverride",
                "reason": "samplerOctaveOverrideMustBeOctaveStep",
                "received": value,)),
    }
}

/// 解析 `setLyrics` 的 `lines` 数组（每行 `{startTick, text}`，整体替换）。
///
/// 本层只判**形状**（数组 / 对象 / 键集合 / 字段类型）；值域（空文本、
/// tick 严格升序）由模型 [`yeban_model::lyrics::validate_lyrics`] 在
/// [`compile`] 里判，⛔ 不在这里复制。
fn parse_lyric_lines(raw: &Value) -> Result<Vec<yeban_model::lyrics::LyricLine>, Fault> {
    let items = raw.as_array().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{SET_LYRICS_LINES_FIELD}` 必须是数组, 实际收到 {raw}"), "field": SET_LYRICS_LINES_FIELD,
                "reason": "lyricsLinesMustBeArray",)
    })?;
    let mut lines = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object().ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SET_LYRICS_LINES_FIELD}` 的每一行必须是对象, 实际收到 {item}"), "field": SET_LYRICS_LINES_FIELD,
                    "reason": "lyricLineMustBeObject",)
        })?;
        reject_unknown_keys(
            object,
            &LYRIC_LINE_FIELDS,
            SET_LYRICS_KIND,
            "unknownSetLyricsField",
        )?;
        lines.push(yeban_model::lyrics::LyricLine {
            start_tick: read_required_u64(object, LYRIC_LINE_START_TICK_FIELD)?,
            text: read_required_string(object, LYRIC_LINE_TEXT_FIELD)?,
        });
    }
    Ok(lines)
}

/// 解析 `setKeySignature` 的 `keySignature` 字段。
///
/// 接受 `null`（清空调号 ⇒ `None`）或 `{ "sharpsFlats": i8 (-7..=7), "isMinor": bool }`。
fn parse_key_signature(value: &Value) -> Result<Option<KeySignature>, Fault> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{SET_KEY_SIGNATURE_FIELD}` 必须是对象或 null, 实际收到 {value}"
        ))
    })?;
    reject_unknown_keys(
        object,
        &KEY_SIGNATURE_FIELDS,
        SET_KEY_SIGNATURE_KIND,
        "unknownKeySignatureField",
    )?;
    let sf_val = object
        .get(KEY_SIGNATURE_SHARPS_FLATS_FIELD)
        .ok_or_else(|| missing(KEY_SIGNATURE_SHARPS_FLATS_FIELD, "整数 (-7..=7)"))?;
    let sf = sf_val.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{KEY_SIGNATURE_SHARPS_FLATS_FIELD}` 必须是整数, 实际收到 {sf_val}"
        ))
    })?;
    if !(-7..=7).contains(&sf) {
        return Err(
            fault_json!(out_of_range, format!("`{KEY_SIGNATURE_SHARPS_FLATS_FIELD}` 越界: {sf} 不在 -7..=7"), "field": KEY_SIGNATURE_SHARPS_FLATS_FIELD,
                "value": sf,
                "min": -7,
                "max": 7,),
        );
    }
    let is_minor_val = object
        .get(KEY_SIGNATURE_IS_MINOR_FIELD)
        .ok_or_else(|| missing(KEY_SIGNATURE_IS_MINOR_FIELD, "布尔值"))?;
    let is_minor = is_minor_val.as_bool().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{KEY_SIGNATURE_IS_MINOR_FIELD}` 必须是布尔值, 实际收到 {is_minor_val}"
        ))
    })?;
    let ks = KeySignature {
        sharps_flats: sf as i8,
        is_minor,
    };
    ks.validate().map_err(|e| from_model("调号校验", &e))?;
    Ok(Some(ks))
}

/// 通用的"只认这几个键"检查（⛔ 多写一个键不静默丢弃）。
fn reject_unknown_keys_full(
    object: &Map<String, Value>,
    allowed: &[&str],
    kind: &str,
    reason: &str,
    supported_key: &str,
    hint: Option<&str>,
) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let mut data = Map::new();
    data.insert("reason".to_owned(), Value::from(reason));
    data.insert("unsupportedFields".to_owned(), serde_json::json!(unknown));
    data.insert(supported_key.to_owned(), serde_json::json!(allowed));
    if let Some(h) = hint {
        data.insert("hint".to_owned(), Value::from(h));
    }
    Err(Fault::invalid_param(
        format!(
            "`{kind}` 操作里有不支持的键: {} (支持集合只有 {allowed:?})",
            unknown.join(", ")
        ),
        Value::Object(data),
    ))
}

fn reject_unknown_keys(
    object: &Map<String, Value>,
    allowed: &[&str],
    kind: &str,
    reason: &str,
) -> Result<(), Fault> {
    reject_unknown_keys_full(object, allowed, kind, reason, "supportedFields", None)
}

macro_rules! define_key_rejectors {
    ($(($name:ident, $allowed:expr, $kind:expr, $reason:expr);)*) => {
        $(
            fn $name(object: &Map<String, Value>) -> Result<(), Fault> {
                reject_unknown_keys(object, $allowed, $kind, $reason)
            }
        )*
    };
    (full $(($name:ident, $allowed:expr, $kind:expr, $reason:expr, $supported_key:expr, $hint:expr);)*) => {
        $(
            fn $name(object: &Map<String, Value>) -> Result<(), Fault> {
                reject_unknown_keys_full(object, $allowed, $kind, $reason, $supported_key, $hint)
            }
        )*
    };
}

define_key_rejectors! {
    (reject_set_note_timing_fields, &SET_NOTE_TIMING_FIELDS,
        SET_NOTE_TIMING_KIND,
        "unknownSetNoteTimingField");
    (reject_set_note_expression_fields, &SET_NOTE_EXPRESSION_FIELDS,
        SET_NOTE_EXPRESSION_KIND,
        "unknownSetNoteExpressionField");
    (reject_set_note_pitch_shape_fields, &SET_NOTE_PITCH_SHAPE_FIELDS,
        SET_NOTE_PITCH_SHAPE_KIND,
        "unknownSetNotePitchShapeField");
    (reject_set_track_color_fields, &SET_TRACK_COLOR_FIELDS,
        SET_TRACK_COLOR_KIND,
        "unknownSetTrackColorField");
    (reject_set_clip_placement_loop_fields, &SET_CLIP_PLACEMENT_LOOP_FIELDS,
        SET_CLIP_PLACEMENT_LOOP_KIND,
        "unknownSetClipPlacementLoopField");
    (reject_set_lyrics_fields, &SET_LYRICS_FIELDS,
        SET_LYRICS_KIND,
        "unknownSetLyricsField");
    (reject_set_time_signature_fields, &SET_TIME_SIGNATURE_FIELDS,
        SET_TIME_SIGNATURE_KIND,
        "unknownSetTimeSignatureField");
    (reject_set_key_signature_fields, &SET_KEY_SIGNATURE_FIELDS,
        SET_KEY_SIGNATURE_KIND,
        "unknownSetKeySignatureField");
    (reject_set_tempo_point_fields, &SET_TEMPO_POINT_FIELDS,
        SET_TEMPO_POINT_KIND,
        "unknownSetTempoPointField");
    (reject_set_section_fields, &SET_SECTION_FIELDS,
        SET_SECTION_KIND,
        "unknownSetSectionField");
}

define_key_rejectors! { full
    (reject_routing_gain_fields, &SET_ROUTING_GAIN_FIELDS,
        SET_ROUTING_GAIN_KIND,
        "unknownRoutingGainField",
        "supportedRoutingGainFields",
        Some(
            "增益字段是 `value` (不是 `gainDb`); 路由边由操作对象自带的 \
                     `edgeId` 寻址, 嵌套的 `trackId` 不会被读取",
        ));
    (reject_disconnect_routing_fields, &DISCONNECT_ROUTING_FIELDS,
        DISCONNECT_ROUTING_KIND,
        "unknownDisconnectRoutingField",
        "supportedDisconnectRoutingFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `edgeId`); 断开前的整条边由 \
                     `compile` 从当前文档读, 不需要 (也不接受) 调用方声明",
        ));
    (reject_connect_routing_fields, &CONNECT_ROUTING_FIELDS,
        CONNECT_ROUTING_KIND,
        "unknownConnectRoutingField",
        "supportedConnectRoutingFields",
        Some(
            "本形态是**平铺**的 (⛔ 不嵌套 `edge: {{...}}` 对象): \
                     `edgeId`/`sourceNode`/`destinationNode`/`edgeKind` 四个必填, \
                     `gainDb` 可选 (`null` 或省略都 = 单位增益)",
        ));
    (reject_add_track_fields, &ADD_TRACK_FIELDS,
        ADD_TRACK_KIND,
        "unknownAddTrackField",
        "supportedAddTrackFields",
        Some(
            "本形态只收 `kind`/`trackId`/`name`/`trackKind` 四个键; 四个集合 \
                     (devices/macros/automationLanes/clips) 与 folderId/color 以及五个 \
                     混音标量**不在**载荷里 —— 新实体用**空形状** (见本形态的文档)",
        ));
    (reject_add_routing_node_fields, &ADD_ROUTING_NODE_FIELDS,
        ADD_ROUTING_NODE_KIND,
        "unknownAddRoutingNodeField",
        "supportedAddRoutingNodeFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `nodeId`); 节点身份由 \
                     `yeban_query_project` 的 `routing_graph.nodes` 报出 —— ⚠ 模型**不要求**\
                     它对应一条真实音轨 (只查节点不重复、且每条边的两端都在 `nodes` 里), \
                     所以存量音轨要先 `addRoutingNode` 才成为节点 (`addTrack` 新建的轨已自动接线); 边由 `edgeId` \
                     寻址 (节点与边是两种实体)",
        ));
    (reject_remove_routing_node_fields, &REMOVE_ROUTING_NODE_FIELDS,
        REMOVE_ROUTING_NODE_KIND,
        "unknownRemoveRoutingNodeField",
        "supportedRemoveRoutingNodeFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `nodeId`); 节点身份取自 \
                     `yeban_query_project` 的 `routing_graph.nodes`, 边由 `edgeId` 寻址 \
                     (那个键属于 `setRoutingGain` / `disconnectRouting`)",
        ));
    (reject_remove_section_fields, &REMOVE_SECTION_FIELDS,
        REMOVE_SECTION_KIND,
        "unknownRemoveSectionField",
        "supportedRemoveSectionFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `sectionId` / `sectionName`，后两者二选一); 段落身份取自 \
                     `yeban_query_project` 的 `entities[]` 里 `kind == \"section\"` 的条目, \
                     撤销载荷 `previousSection` 由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_remove_scene_fields, &REMOVE_SCENE_FIELDS,
        REMOVE_SCENE_KIND,
        "unknownRemoveSceneField",
        "supportedRemoveSceneFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `sceneId`); 场景身份取自 \
                     `yeban_query_project` 的 `entities[]` 里 `kind == \"scene\"` 的条目, \
                     撤销载荷 `previousScene` 由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_remove_track_fields, &REMOVE_TRACK_FIELDS,
        REMOVE_TRACK_KIND,
        "unknownRemoveTrackField",
        "supportedRemoveTrackFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `trackId`); 音轨身份取自 \
                     `yeban_query_project` 的 `tracks` 字段, 撤销载荷 `previousTrack` \
                     由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_remove_device_fields, &REMOVE_DEVICE_FIELDS,
        REMOVE_DEVICE_KIND,
        "unknownRemoveDeviceField",
        "supportedRemoveDeviceFields",
        Some(
            "本形态只认 `kind` / `trackId` / `deviceId`; 设备身份取自 \
                     `yeban_query_engine_state` 的 `tracks[].devices[].deviceId`, \
                     撤销载荷 `previousDevice` 由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_move_device_fields, &MOVE_DEVICE_FIELDS,
        MOVE_DEVICE_KIND,
        "unknownMoveDeviceField",
        "supportedMoveDeviceFields",
        Some(
            "本形态只认 `kind` / `trackId` / `fromSlot` / `toSlot`; 槽位来自 \
                     `yeban_query_engine_state` 的 `tracks[].devices[].slotIndex`",
        ));
    (reject_set_scene_op_fields, &SET_SCENE_OP_FIELDS,
        SET_SCENE_KIND,
        "unknownSetSceneOpField",
        "supportedSetSceneOpFields",
        Some(
            "寻址与属性都在 `scene` 对象里 (与 `removeScene` 不同: 那个把 \
                     `sceneId` 放在操作对象顶层)",
        ));
    (reject_set_asset_fields, &SET_ASSET_FIELDS,
        SET_ASSET_KIND,
        "unknownSetAssetField",
        "supportedSetAssetFields",
        Some(
            "可改的只有 `license` / `originalPath`; \
                     `hash`/`byteLen`/`mediaKind` 是**内容身份或内容事实**, ⛔ 不可改",
        ));
    (reject_remove_asset_fields, &REMOVE_ASSET_FIELDS,
        REMOVE_ASSET_KIND,
        "unknownRemoveAssetField",
        "supportedRemoveAssetFields",
        Some(
            "本形态**自带寻址**: 资产身份写在操作对象的 `assetHash` 上 \
                     (⛔ 不是工具顶层的 `trackId`/`clipId`)",
        ));
    (reject_remove_clip_fields, &REMOVE_CLIP_FIELDS,
        REMOVE_CLIP_KIND,
        "unknownRemoveClipField",
        "supportedRemoveClipFields",
        Some("要取走的片段池条目是工具顶层的 `clipId` (这个形态自带空载荷)"));
}

/// 读一个**必填**的有限 `f64`（必须是 JSON 数字）。
fn read_required_finite_f64(object: &Map<String, Value>, field: &str) -> Result<f64, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "数字"))?;
    let number = raw.as_f64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是数字, 实际收到 {raw}"), "field": field, "reason": "valueMustBeNumber")
    })?;
    if !number.is_finite() {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 必须有限, 实际收到 {number}"), "field": field,
                "reason": "nonFiniteValue",
                "value": number,
                "narrowedToF32": false,),
        );
    }
    Ok(number)
}

/// 读一个**必填**字符串（⛔ 不查空串、⛔ 不查长度 —— 模型与 schema 都没有这两条约束）。
fn read_required_string(object: &Map<String, Value>, field: &str) -> Result<String, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "字符串"))?;
    raw.as_str().map(str::to_owned).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })
}

/// 读一个**必填**的路由类型名（取值与线协议逐字相同，⛔ 不发明拼写）。
fn read_required_routing_kind(
    object: &Map<String, Value>,
    field: &str,
) -> Result<RoutingKind, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "路由类型名"))?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    match text {
        "TrackToBus" => Ok(RoutingKind::TrackToBus),
        "BusToMaster" => Ok(RoutingKind::BusToMaster),
        "SendToAux" => Ok(RoutingKind::SendToAux),
        "Sidechain" => Ok(RoutingKind::Sidechain),
        other => Err(fault_json!(invalid_param, format!(
                "`{field}` 不是规范的路由类型: {other} \
                 (规范名与线协议逐字相同: TrackToBus / BusToMaster / SendToAux / Sidechain)"
            ), "field": field,
                "reason": "unknownRoutingKind",
                "received": other,
                "allowed": ["TrackToBus", "BusToMaster", "SendToAux", "Sidechain"],)),
    }
}

/// 读一个**可选**的有限 `f32`（键**省略** 与 `null` **同义** ⇒ 都返回 `None`）。
///
/// ⚠ 与 [`SET_ROUTING_GAIN_KIND`] 的 `value` **同口径**（⛔ 不造第二套）：
/// `null` = `None` = **单位增益**；数字 = `Some`（必须有限，否则 `nonFiniteValue`）。
/// 省略整键 ⇒ `None`（因为 `RoutingEdge::gain_db` 带 `#[serde(default)]`，
/// 模型里"缺键"就是单位增益）。
fn read_optional_finite_f32(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<f32>, Fault> {
    let raw = some_or_return!(object.get(field), Ok(None));
    if raw.is_null() {
        return Ok(None);
    }
    let number = raw.as_f64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是数字或 null, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeNumberOrNull",
                "received": raw,)
    })?;
    let narrowed = number as f32;
    if !narrowed.is_finite() {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 的增益必须有限, 实际收到 {number}"), "field": field,
                "reason": "nonFiniteValue",
                "value": number,
                "narrowedToF32": true,),
        );
    }
    Ok(Some(narrowed))
}

/// 读一个**必填**的非空字符串（⛔ 空串不做真值强转，直接拒绝）。
fn read_required_non_empty_string(
    object: &Map<String, Value>,
    field: &str,
) -> Result<String, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "非空字符串"))?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是非空字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    if text.is_empty() {
        return Err(fault_json!(invalid_param, format!(
                "`{field}` 不能是空字符串 (模型的 `TrackV3::validate` 不查空名 ⇒ 空名会静默落盘)"
            ), "field": field,
                "reason": "valueMustBeNonEmptyString",
                "received": text,));
    }
    Ok(text.to_owned())
}

/// 读一个**必填**的音轨类型名（取值与线协议逐字相同，⛔ 不发明拼写）。
fn read_required_track_kind(object: &Map<String, Value>, field: &str) -> Result<TrackKind, Fault> {
    let raw = object.get(field).ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`addTrack` 缺少 `{field}`：请给音轨类型，合法值 {}",
                TRACK_KINDS.join(" / ")
            ), "field": field,
                "reason": "missingTrackKind",
                "expected": "音轨类型名",
                "allowed": TRACK_KINDS.to_vec(),
                "hint": "`trackKind` 是必填项：Midi（MIDI 轨）/ Audio（音频轨）/ AuxReturn（辅助返回轨）/ Master（主总线轨）",)
    })?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    match text {
        "Midi" => Ok(TrackKind::Midi),
        "Audio" => Ok(TrackKind::Audio),
        "AuxReturn" => Ok(TrackKind::AuxReturn),
        "Master" => Ok(TrackKind::Master),
        other => Err(fault_json!(invalid_param, format!(
                "`{field}` 不是规范的音轨类型: {other} \
                 (规范名与线协议逐字相同: Midi / Audio / AuxReturn / Master)"
            ), "field": field,
                "reason": "unknownTrackKind",
                "received": other,
                "allowed": TRACK_KINDS.to_vec(),)),
    }
}

/// 解析 `addTrack` 的载荷（`name` / `trackKind` 必填；`trackId` **可选**）⇒ 一条
/// **空形状**的音轨。
///
/// ⭐ T-FIX-1731：`trackId` 省略时返回 `EntityId::default()` 作为占位，并把
/// **批内序号**交给编译层；真正的身份在 [`derived_track_id`] 里按
/// `(name, trackKind, 批内序号, 冲突递增序号)` 确定性派生（与设备身份同一条
/// 纪律：同一基线同一请求（含 `dryRun` 与真调用）逐字节同值）。
///
/// ⚠ **四个集合与 `folderId`/`color`/五个混音标量都取 `TrackV3::default()`** ——
/// 那是**决定**（见 [`NoteOp::AddTrack`]）。因此一条"新建空轨"**不会**改动混音：
/// `volume_db = 0.0`、`pan = 0.0`、`mute = solo = solo_safe = false`。
fn parse_new_track(
    object: &Map<String, Value>,
    batch_index: usize,
) -> Result<(TrackV3, Option<usize>), Fault> {
    reject_add_track_fields(object)?;
    // `null` 不是省略：给了任何键都按 ULID 逐字解析（与 `read_optional_id` 同口径）。
    let track_id = read_optional_add_track_id(object, batch_index)?;
    let name = read_required_non_empty_string(object, ADD_TRACK_NAME_FIELD)?;
    let kind = read_required_track_kind(object, ADD_TRACK_KIND_FIELD)?;
    let derived_id_from_batch = track_id.is_none().then_some(batch_index);
    Ok((
        TrackV3 {
            id: track_id.unwrap_or_default(),
            name,
            kind,
            // ⚠ 空形状：理由见本函数与 `NoteOp::AddTrack` 的文档。
            ..TrackV3::default()
        },
        derived_id_from_batch,
    ))
}

/// T-FIX-1731：`addTrack` 省略 `trackId` 时的**纯函数**身份派生。
///
/// 输入含显示名、音轨类型、批内序号与冲突递增序号。`salt` 只在派生结果已经
/// 存在于 `project.tracks` 时递增 —— 同一请求在同一基线上仍得到同一身份，而
/// 同名同类型的重复新建会得到不同身份（⛔ 不静默覆盖、⛔ 不用随机身份）。
fn derived_track_id(name: &str, kind: TrackKind, batch_index: usize, salt: u64) -> EntityId {
    deterministic_id(&format!("add-track:{name}:{kind:?}:{batch_index}:{salt}"))
}

/// 读 `addTrack` 的**可选** `ops[].trackId`；错误点名 `ops[i]` 与期望形态。
///
/// 与 [`read_optional_id`] 的区别只在错误署名：本形态的字段嵌在 `ops[i]` 里，
/// 只报裸 `trackId` 会让调用方误以为工具顶层信封缺参。
fn read_optional_add_track_id(
    object: &Map<String, Value>,
    batch_index: usize,
) -> Result<Option<EntityId>, Fault> {
    let value = some_or_return!(object.get(ADD_TRACK_TRACK_FIELD), Ok(None));
    let field = format!("ops[{batch_index}].{}", ADD_TRACK_TRACK_FIELD);
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {value}"), "field": field,
                "reason": "addTrackIdMustBeString",
                "opIndex": batch_index,
                "expected": "26 字符 Crockford Base32 ULID 字符串",
                "hint": "省略 `ops[i].trackId` 可由服务端确定性派生；显式给出时必须是字符串",)
    })?;
    EntityId::from_str(text).map(Some).map_err(|error| {
        fault_json!(invalid_param, format!(
                "`{field}` 不是合法 ULID: {error} \
                 (期望 26 字符 Crockford Base32 ULID; 省略该键则由服务端确定性派生)"
            ), "field": field,
                "reason": "invalidAddTrackId",
                "opIndex": batch_index,
                "received": text,
                "expected": "26 字符 Crockford Base32 ULID",
                "hint": "显式身份必须是 26 字符 ULID；不确定身份时省略 `ops[i].trackId`，服务端会在成功回执里点名派生出的 `createdTrackIds[]`",)
    })
}

/// 拒绝 `insertDevice` 操作对象里 [`INSERT_DEVICE_FIELDS`] 之外的键。
///
/// 与 [`reject_remove_track_fields`] 同一口径（"拼错的键必须被拒绝, 不能静默忽略"）：
/// 最像"写对了"的几种错法是给一个**别的实体**的寻址（`nodeId` / `edgeId` / `sectionId`）、
/// 把设备身份直接写在顶层（`deviceId` —— 它在 `device` 载荷里）、或把 `slot` / `index`
/// 当成 [`DEVICE_SLOT_FIELD`] 的别名 —— 都会被静默忽略，而调用方以为设备已经插上。
///
/// # Errors
///
/// 出现 `kind` / `trackId` / `device` / `slotIndex` 之外的键 →
/// `INVALID_PARAMETER_RANGE`（`data.reason = "unknownInsertDeviceField"`）。
fn reject_insert_device_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !INSERT_DEVICE_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{INSERT_DEVICE_KIND}` 操作里有不支持的键: {} \
             (支持集合只有 {INSERT_DEVICE_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownInsertDeviceField",
            "unsupportedFields": unknown,
            "supportedInsertDeviceFields": INSERT_DEVICE_FIELDS,
            "hint": "目标音轨在操作对象自带的 `trackId` 上; 设备定义在 `device` 对象里 \
                     (字段集合见 `supportedDeviceFields`); `slotIndex` 可省 (缺省 = 追加到链尾)",
            "supportedDeviceFields": DEVICE_FIELDS,))
}

/// 把 `device` 载荷对象解析成 [`DeviceDefinition`]。
///
/// **有自由度的一处裁决（逐条给理由，不冒充规范）**：`.yeban` 容器里的 `project.json`
/// 用的是模型 serde 的字段名（`DeviceDefinition` 没有 `rename_all` ⇒ `latency_samples`
/// 是 snake_case），而 MCP 工具面通篇 camelCase（`clipId` / `startTick` /
/// `microTimingTicks` / 读侧的 `latencySamples`）。本形态取**工具面**的口径：
/// `deviceId` / `name` / `kind` / `bypassed` / `latencySamples` / `params`，
/// 其中 `kind` 的取值逐字等于模型 serde 的变体名（[`DEVICE_KINDS`]）。
/// 于是同一个词在工具面与容器里对**枚举**是同一个字面量，对**字段名**差一个大写分界
/// —— 这条差异写在 [`DEVICE_FIELDS`] 的文档上，不静默。
///
/// 为什么用具名读取而不是 `serde_json::from_value::<DeviceDefinition>`：
/// serde 会**静默忽略**未知键（拼错的 `latencySample` 会被当成"零延迟设备"读进来，
/// 而 PDC 的正确性完全依赖这个数字），因此"响亮拒绝未知键"这条本 crate 的一贯口径
/// 必须由本函数自己执行。
///
/// # Errors
///
/// - 出现 [`DEVICE_FIELDS`] 之外的键 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "unknownDeviceField"`）；
/// - 缺字段 / 类型不对 → `INVALID_PARAMETER_RANGE`（缺字段走统一的 [`missing`]）；
/// - `kind` 不在 [`DEVICE_KINDS`] 里 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "unknownDeviceKind"`）；
/// - `latencySamples` 不是 `u32` → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "latencyOutOfRange"`）；
/// - `params[]` 的 `value` 在收窄到 `f32` 之后不是有限数 →
///   `INVALID_PARAMETER_RANGE`（`data.reason = "nonFiniteValue"`）；
/// - ⭐ `params[].name` 与某个已识别拼写**只差一两个字符**（拼错） →
///   `INVALID_PARAMETER_RANGE`（`data.reason = "unknownEffectParam"`，带最近邻）——
///   见 [`reject_misspelled_effect_params`]；
/// - ⭐ `kind == InternalInstrument` 且写了**部分**鼓机键位名（五个 `*_note` 缺一） →
///   `INVALID_PARAMETER_RANGE`（`data.reason = "incompleteDrumNoteMap"`，
///   逐条点名缺的键）—— 见 [`reject_incomplete_drum_note_map`]；
/// - `name` 是空串 → `INVALID_PARAMETER_RANGE`（`data.reason = "deviceNameRequired"`）。
///
/// T-FIX-732：`deviceId` 省略时的**纯函数**身份派生。
///
/// 输入含目标轨、器件 kind / 显示名 / 旁通 / 延迟 / 规范化 params、批内序号
/// 与冲突递增序号 —— 同一基线同一请求（含 dryRun 与真调用）逐字节同值，
/// ⛔ 不使用 `EntityId::new()`（随机身份会让预览与提交分叉，见 `domain/ids.rs`）。
#[allow(clippy::too_many_arguments)]
fn derived_device_id(
    track_id: &EntityId,
    name: &str,
    kind: &DeviceKind,
    bypassed: bool,
    latency_samples: u32,
    params: &[ParameterValue],
    batch_index: usize,
    salt: u64,
) -> EntityId {
    let params_json = serde_json::to_string(params).unwrap_or_default();
    deterministic_id(&format!(
        "insert-device:{track}:{kind:?}:{name}:{bypassed}:{latency}:{params_json}:{batch_index}:{salt}",
        track = track_id.to_canonical_string(),
        latency = latency_samples,
    ))
}

fn parse_device(
    payload: &Map<String, Value>,
    track_id: &EntityId,
    batch_index: usize,
) -> Result<(DeviceDefinition, bool), Fault> {
    let mut unknown: Vec<&str> = payload
        .keys()
        .map(String::as_str)
        .filter(|key| !DEVICE_FIELDS.contains(key))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(fault_json!(invalid_param, format!(
                "`{DEVICE_PAYLOAD_FIELD}` 里有不支持的键: {} \
                 (支持集合只有 {DEVICE_FIELDS:?})",
                unknown.join(", ")
            ), "reason": "unknownDeviceField",
                "unsupportedFields": unknown,
                "supportedDeviceFields": DEVICE_FIELDS,
                "hint": "字段名用工具面的 camelCase (`deviceId` / `latencySamples`) —— \
                         `.yeban` 容器里的 `project.json` 用模型 serde 的 snake_case \
                         (`latency_samples`), 两者不是同一份拼写",));
    }
    // T-FIX-732：显式 id 逐字保留；省略留空，等全部字段解析完后确定性派生。
    let explicit_id = match payload.get(DEVICE_ID_FIELD) {
        None => None,
        Some(_) => Some(read_id(payload, DEVICE_ID_FIELD)?),
    };
    let name = match payload.get("name") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::String(_)) => {
            return Err(
                fault_json!(invalid_param, "`device.name` 不得为空串".to_owned(), "field": format!("{DEVICE_PAYLOAD_FIELD}.name"),
                    "reason": "deviceNameRequired",),
            );
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`device.name` 必须是字符串, 实际收到 {other}"
            )));
        }
        None => return Err(missing("device.name", "非空字符串")),
    };
    let kind = {
        let raw = payload
            .get("kind")
            .ok_or_else(|| missing("device.kind", "设备类型字符串"))?;
        let text = raw.as_str().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`device.kind` 必须是字符串, 实际收到 {raw}"))
        })?;
        match text {
            "InternalInstrument" => DeviceKind::InternalInstrument,
            "InternalEffect" => DeviceKind::InternalEffect,
            "ExternalInstrument" => DeviceKind::ExternalInstrument,
            "ExternalEffect" => DeviceKind::ExternalEffect,
            other => {
                return Err(
                    fault_json!(invalid_param, format!("未知 `device.kind`: `{other}`"), "reason": "unknownDeviceKind",
                        "supportedDeviceKinds": DEVICE_KINDS,),
                );
            }
        }
    };
    let bypassed = payload.get("bypassed").map_or_else(
        || Err(missing("device.bypassed", "布尔值")),
        |raw| {
            raw.as_bool().ok_or_else(|| {
                Fault::invalid_param_msg(format!("`device.bypassed` 必须是布尔值, 实际收到 {raw}"))
            })
        },
    )?;
    // T-FIX-732：省略 `latencySamples` 按 0 处理（⛔ 不猜其它延迟值），
    // 显式给出仍按 u32 域校验，越界响亮拒绝。
    let latency_samples = match payload.get("latencySamples") {
        None => 0_u32,
        Some(raw) => {
            let number = raw.as_u64().ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`device.latencySamples` 必须是非负整数, 实际收到 {raw}"
                ))
            })?;
            u32::try_from(number).map_err(|_| {
                fault_json!(out_of_range, format!("`device.latencySamples` 越界: {number} 不在 0..=4294967295"), "field": "device.latencySamples",
                        "reason": "latencyOutOfRange",
                        "value": number,
                        "max": u32::MAX,)
            })?
        }
    };
    let params = {
        let raw = payload
            .get("params")
            .ok_or_else(|| missing("device.params", "数组"))?;
        let items = raw.as_array().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`device.params` 必须是数组, 实际收到 {raw}"))
        })?;
        let mut parsed = Vec::with_capacity(items.len());
        for item in items {
            parsed.push(parse_device_param(item)?);
        }
        parsed
    };
    // ⭐ #175：拼错的参数名在**写入时**就响亮失败（⛔ 不再"存下来、静默不生效"）。
    reject_misspelled_effect_params(&name, &params)?;
    let derive_device_id = explicit_id.is_none();
    let id = explicit_id.unwrap_or_else(|| {
        derived_device_id(
            track_id,
            &name,
            &kind,
            bypassed,
            latency_samples,
            &params,
            batch_index,
            0,
        )
    });
    let device = DeviceDefinition {
        id,
        name,
        kind,
        bypassed,
        params,
        latency_samples,
        plugin: None,
    };
    // ⭐ P2-3：鼓机键位写了但没写全 ⇒ 同样在**写入时**响亮失败（见函数文档）。
    reject_incomplete_drum_note_map(&device)?;
    Ok((device, derive_device_id))
}

/// 拒绝"鼓机键位写了但没写全"的内置乐器设备（**P2-3**）。
///
/// ## 为什么需要它（实测，⛔ 不是假想）
///
/// 引擎只在五个键位名（`kick_note` / `snare_note` / `closed_hat_note` /
/// `open_hat_note` / `clap_note`）**全部**写出且取值有限时才把一台
/// `InternalInstrument` 识别为鼓机（`yeban-engine` 的 `DrumsParams::from_devices`
/// 规则 5）。漏写一个 ⇒ 整台设备不被识别 ⇒ 该轨改走复音合成器，而写入与渲染
/// **全链路无任何报错** —— 用户以为装好了鼓机，渲染回执也正常，整轨鼓机静音。
///
/// ## 判据：写了才管，⛔ 不是"不全就拒绝一切"
///
/// 判别只有一条（[`yeban_model::drums::incomplete_drum_note_map`]，与引擎识别同一口径）：
/// **至少一个**键位名出现、且至少一个缺失或非有限 ⇒ 拒绝并逐条点名缺的键。
/// 一个键位名都没写的设备**照旧接受**：那是普通复音合成器（只写音色旋钮的
/// 设备与没有设备链逐位同解，是引擎模块文档 §6 钉住的既有口径），本闸门
/// ⛔ 不许把"不是鼓机"误报成"坏鼓机"。`bypassed` 不豁免：设备参数在本工具面
/// 写入后不可局部修改（改参数只能删了重插），旁通的不完整映射在取消旁通时
/// 就是静音陷阱，写入时一次说清。
///
/// # Errors
///
/// 命中判据 ⇒ `INVALID_PARAMETER_RANGE`（`data.reason = "incompleteDrumNoteMap"`；
/// `data.missingNoteNames` 逐条点名缺的键，`data.presentNoteNames` 给已写的键）。
fn reject_incomplete_drum_note_map(device: &DeviceDefinition) -> Result<(), Fault> {
    let missing = some_or_return!(yeban_model::drums::incomplete_drum_note_map(device), Ok(()));
    let present: Vec<&'static str> = yeban_model::drums::DRUM_NOTE_NAMES
        .iter()
        .copied()
        .filter(|name| !missing.contains(name))
        .collect();
    Err(fault_json!(invalid_param, format!(
            "`device.params` 的鼓机键位映射不完整（设备 `{}`）: 缺 {}。\
             引擎只在五个键位名 {} 全部写出且取值有限时才把一台 \
             `InternalInstrument` 识别为鼓机；缺一个 ⇒ 整台设备不被识别、\
             该轨改走复音合成器 ⇒ 渲染成功但鼓机不出声。\
             请补全缺的键位，或把已写的 `*_note` 名字全部删掉\
             （一个都不写 = 普通复音合成器，不受本闸门影响）。",
            device.name,
            missing.join(", "),
            yeban_model::drums::DRUM_NOTE_NAMES.join(", "),
        ), "reason": "incompleteDrumNoteMap",
            "deviceName": device.name,
            "missingNoteNames": missing,
            "presentNoteNames": present,
            "hint": "五个键位名 kick_note / snare_note / closed_hat_note / open_hat_note / \
                     clap_note 必须全写且取值有限，缺哪个就在 missingNoteNames 里点名哪个；\
                     只写一部分会被本闸门拒绝，一个都不写则按普通复音合成器处理",))
}

/// 拒绝"与某个已识别拼写只差一两个字符"的设备参数名（**#175 坑⑤**）。
///
/// ## 为什么需要它（实测，⛔ 不是假想）
///
/// #174 的外部 agent 试跑写下 `{"name":"eq_low_gian","value":9.0}`，读到
/// `status:"success"` —— 而引擎不认这个名字，设备链一台效果器都没武装
/// （`effects:[]`、`recognisedParams:[]`、`unrecognisedParams:["eq_low_gian"]`）。
/// agent **以为写成了**。根因不是"读回不够"，是**写入侧没有声音**。
///
/// ## 判据：够近才拒绝，⛔ 不是"未知就拒绝"
///
/// [`crate::effect_params::similar_spellings`] 只在编辑距离 ≤
/// [`crate::effect_params::TYPO_MAX_DISTANCE`]（2）时给建议。那时我们**能确定**
/// 调用方想写哪个名字 ⇒ 拒绝并把最近邻逐字交还，比"成功但没生效"诚实。
///
/// 距离更远的未知名字（`reverb_mix` / 外部插件自己的旋钮名）**照旧接受**：
/// `#156` 的验收面要求它们在 `inserts[].unrecognisedParams` 里可见，而且
/// 工具面没有外部插件参数词表，替调用方拒绝会误伤。它们**不静默** —— 提案响应的
/// `warnings[]` 会逐条报出（见 `domain::mod::effect_param_warnings`）。
///
/// # Errors
///
/// 有至少一个 `params[].name` 命中"够近的错字" ⇒ `INVALID_PARAMETER_RANGE`
/// （`data.reason = "unknownEffectParam"`；`data.suggestions[]` 逐条给
/// `requested` / `spelling` / `canonicalName` / `effect` / `distance`）。
fn reject_misspelled_effect_params(
    device_name: &str,
    params: &[ParameterValue],
) -> Result<(), Fault> {
    let mut misspelled: Vec<(&str, Vec<crate::effect_params::SimilarSpelling>)> = Vec::new();
    for param in params {
        // 已识别的拼写（规范名或别名）一个字都不动。
        if crate::effect_params::recognise(&param.name).is_some() {
            continue;
        }
        let similar = crate::effect_params::similar_spellings(&param.name);
        if !similar.is_empty() {
            misspelled.push((param.name.as_str(), similar));
        }
    }
    if misspelled.is_empty() {
        return Ok(());
    }
    let requested: Vec<&str> = misspelled.iter().map(|(name, _)| *name).collect();
    // 报文逐字点名"你是指谁"：只写"未知参数"仍然要靠调用方自己再猜一次。
    let advice: Vec<String> = misspelled
        .iter()
        .map(|(name, similar)| {
            let best = similar[0];
            format!(
                "你是指 `{}`？（你写的是 `{name}`，编辑距离 {}）",
                best.canonical, best.distance
            )
        })
        .collect();
    let suggestions: Vec<Value> = misspelled
        .iter()
        .flat_map(|(name, similar)| similar.iter().map(move |spelling| spelling.to_value(name)))
        .collect();
    Err(fault_json!(invalid_param, format!(
            "`device.params` 里有引擎不认的**拼错**名字（设备 `{device_name}`）: {}。{} \
             引擎不认的拼写写进设备也**不会生效**, 因此本次调用响亮失败 (⛔ 不再静默通过)。\
             全部可用拼写见 `tools/list` 的 `insertDevice.device.params.items`。",
            requested.join(", "),
            advice.join("; "),
        ), "reason": "unknownEffectParam",
            "deviceName": device_name,
            "unrecognisedParams": requested,
            "suggestions": suggestions,
            "hint": "拼写与某个已识别名字的编辑距离 <= 2 ⇒ 写入侧直接拒绝并给出最近邻; \
                     距离更远的未知名字仍然接受, 但会出现在提案响应的 warnings[] 与读回的 \
                     tracks[].inserts[].unrecognisedParams 里",))
}

/// 解析 `device.params[]` 的一个元素。
///
/// 与 [`parse_device`] 同一口径（用具名读取而不是 serde，未知键响亮拒绝）。
/// `value` 走 [`read_number`]：它在 f64 → f32 收窄之后判有限性，
/// 与 `setParam` / `probability` 逐字同一口径（收窄**之前**有限、之后溢出成 `inf`
/// 的输入也必须被拒 —— 那正是 `ef459f9` 修掉的那类缺陷）。
///
/// # Errors
///
/// - 元素不是对象 / 出现 [`DEVICE_PARAM_FIELDS`] 之外的键 →
///   `INVALID_PARAMETER_RANGE`（`data.reason = "unknownDeviceParamField"`）；
/// - `name` 缺 / 不是字符串 → `INVALID_PARAMETER_RANGE`；
/// - `value` 缺 / 不是有限数 → `INVALID_PARAMETER_RANGE`
///   （非有限走 `data.reason = "nonFiniteValue"`）；
/// - `unit` 给了但不是字符串也不是 `null` → `INVALID_PARAMETER_RANGE`。
fn parse_device_param(item: &Value) -> Result<ParameterValue, Fault> {
    let object = item.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`device.params` 的元素必须是对象, 实际收到 {item}"))
    })?;
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !DEVICE_PARAM_FIELDS.contains(key))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(fault_json!(invalid_param, format!(
                "`device.params` 的元素里有不支持的键: {} \
                 (支持集合只有 {DEVICE_PARAM_FIELDS:?})",
                unknown.join(", ")
            ), "reason": "unknownDeviceParamField",
                "unsupportedFields": unknown,
                "supportedDeviceParamFields": DEVICE_PARAM_FIELDS,
                "hint": "参数只认 `name` / `value` / `unit`; `unit` 可省 (缺省 = 无量纲)",));
    }
    let name = {
        let raw = object
            .get("name")
            .ok_or_else(|| missing("device.params[].name", "字符串"))?;
        raw.as_str()
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`device.params[].name` 必须是字符串, 实际收到 {raw}"
                ))
            })?
            .to_owned()
    };
    let value = read_number(object, "value")?;
    let unit = match object.get("unit") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`device.params[].unit` 必须是字符串或 null, 实际收到 {other}"
            )));
        }
    };
    Ok(ParameterValue { name, value, unit })
}

/// 读一个**可选**的非负整数（缺省 = 保留现值）。
fn read_optional_index(value: &Value, field: &str) -> Result<u64, Fault> {
    value.as_u64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{SECTION_PAYLOAD_FIELD}.{field}` 必须是非负整数, 实际收到 {value}"), "field": format!("{SECTION_PAYLOAD_FIELD}.{field}"),
                "reason": "sectionTickMustBeUnsignedInteger",
                "received": value,)
    })
}

/// 解析 `setSection` 载荷的四个属性覆盖（照 [`parse_scene_patch`] 的形状）。
fn parse_section_patch(payload: &Map<String, Value>) -> Result<SectionPatch, Fault> {
    let name = match payload.get(SECTION_NAME_FIELD) {
        None => None,
        Some(value) => Some(read_non_empty_string(
            SECTION_PAYLOAD_FIELD,
            value,
            SECTION_NAME_FIELD,
            "sectionNameMustBeNonEmptyString",
        )?),
    };
    let start_tick = match payload.get(SECTION_START_FIELD) {
        None => None,
        Some(value) => Some(read_optional_index(value, SECTION_START_FIELD)?),
    };
    let end_tick = match payload.get(SECTION_END_FIELD) {
        None => None,
        Some(value) => Some(read_optional_index(value, SECTION_END_FIELD)?),
    };
    // ⚠ 区间约束 (`end_tick > start_tick`) 与 `ScenePatch` 的速度值域同一条纪律:
    // **不在这里**判 —— 模型 `SectionV3::validate` 是唯一事实源 (`ZeroDuration`)。
    let color = match payload.get(SECTION_COLOR_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(read_non_empty_string(
            SECTION_PAYLOAD_FIELD,
            value,
            SECTION_COLOR_FIELD,
            "sectionColorMustBeNonEmptyString",
        )?)),
    };
    Ok(SectionPatch {
        name,
        start_tick,
        end_tick,
        color,
    })
}

/// 拒绝 `setScene` 的 `scene` **载荷对象**里 [`SET_SCENE_FIELDS`] 之外的键。
///
/// 与 [`reject_remove_scene_fields`] / [`reject_track_flag_fields`] 同一口径
/// （"拼错的键必须被拒绝, 不能静默忽略"）：最像"写对了"的错法是把别的实体的
/// 寻址（`sectionId` / `nodeId` / `edgeId`）或工具顶层的 `trackId` 搬进来 ——
/// 全都会被静默忽略。场景的**旧状态**（`oldScene` / `previousScene`）同样不在
/// 支持集合里：撤销载荷由 [`compile`] 从当前文档读。
///
/// # Errors
///
/// 出现 [`SET_SCENE_FIELDS`] 之外的键 → `INVALID_PARAMETER_RANGE`
/// （`data.reason = "unknownSetSceneField"`）。
fn reject_set_scene_fields(payload: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = payload
        .keys()
        .map(String::as_str)
        .filter(|key| !SET_SCENE_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{SET_SCENE_KIND}` 的 `{SCENE_PAYLOAD_FIELD}` 对象里有不支持的键: {} \
             (支持集合只有 {SET_SCENE_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownSetSceneField",
            "unsupportedFields": unknown,
            "supportedSetSceneFields": SET_SCENE_FIELDS,
            "hint": "场景身份取自 `yeban_query_project` 的 `entities[]` 里 \
                     `kind == \"scene\"` 的条目; 撤销载荷 `oldScene` 由服务端从当前文档读 \
                     (不接受调用方声明)",))
}

/// 解析 `setScene` 的 `scene` 对象里的三个**属性**键（寻址与 `create` 由调用处读）。
///
/// 三态**不折叠**（与 [`parse_lane_patch`] 逐条同口径）：键**缺省** = 保留文档现值；
/// 显式 `null` = 清空（只对两个可空字段 `tempo` / `color` 合法）；给了值 = 覆盖。
/// `name` 在模型里**不是**可空字段（普通 `String`），因此 `null` 是响亮失败而不是"清空"。
///
/// # Errors
///
/// - `name` / `color` 出现但不是**非空**字符串 → `INVALID_PARAMETER_RANGE`
///   （`reason = "sceneNameMustBeNonEmptyString"` / `"sceneColorMustBeNonEmptyString"`）；
/// - `tempo` 出现但不是数字也不是 `null` → `INVALID_PARAMETER_RANGE`
///   （`reason = "sceneTempoMustBeNumberOrNull"`）。
fn parse_scene_patch(payload: &Map<String, Value>) -> Result<ScenePatch, Fault> {
    let name = match payload.get(SCENE_NAME_FIELD) {
        None => None,
        Some(value) => Some(read_non_empty_string(
            SCENE_PAYLOAD_FIELD,
            value,
            SCENE_NAME_FIELD,
            "sceneNameMustBeNonEmptyString",
        )?),
    };
    // `null` = 清空覆盖（跟随工程速度）; 数字 = `Some(f64)`。
    // 值域 (20.0..=999.0) 与有限性**不在这里**判: 模型 `SceneV3::validate` 是
    // 唯一事实源, 它的 `NonFiniteValue` / `BpmOutOfRange` 在提案模拟那一步就报。
    let tempo = match payload.get(SCENE_TEMPO_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_f64().ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`{SCENE_PAYLOAD_FIELD}.{SCENE_TEMPO_FIELD}` 必须是数字或 null, \
                     实际收到 {value}"
                ), "field": format!("{SCENE_PAYLOAD_FIELD}.{SCENE_TEMPO_FIELD}"),
                    "reason": "sceneTempoMustBeNumberOrNull",
                    "received": value,)
        })?)),
    };
    let color = match payload.get(SCENE_COLOR_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(read_non_empty_string(
            SCENE_PAYLOAD_FIELD,
            value,
            SCENE_COLOR_FIELD,
            "sceneColorMustBeNonEmptyString",
        )?)),
    };
    Ok(ScenePatch { name, tempo, color })
}

/// 读一个**必须是非空字符串**的文本键。
///
/// `name` / `color` 都是给人看的标签：模型的 `SceneV3` 对它们**没有任何校验**，
/// 空串因此会一路静默落盘成一个看不见名字（或没有颜色）的场景。本层在解析期
/// 就把它拦下 —— "响亮失败，绝不静默降级"。
///
/// # Errors
///
/// 不是字符串 → `INVALID_PARAMETER_RANGE`（`data.reason = "{reason}MustBeString"`）；
/// 是空串 → `INVALID_PARAMETER_RANGE`（`data.reason = reason`）。
fn read_non_empty_string(
    payload_field: &str,
    value: &Value,
    field: &str,
    reason: &str,
) -> Result<String, Fault> {
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`{payload_field}.{field}` 必须是字符串, 实际收到 {value} \
                 (模型的 `SceneV3` / `SectionV3` 对文本字段没有校验, \
                 因此本层不接受 null 或别的类型)"
            ), "field": format!("{payload_field}.{field}"),
                "reason": format!("{reason}MustBeString"),
                "received": value,)
    })?;
    if text.is_empty() {
        return Err(
            fault_json!(invalid_param, format!("`{payload_field}.{field}` 不得为空串"), "field": format!("{payload_field}.{field}"),
                "reason": reason,),
        );
    }
    Ok(text.to_owned())
}

/// 读一个**可选**布尔键（`None` = 缺省；给出 `null` / 数字 / 字符串一律响亮失败）。
///
/// 与 [`read_optional_lane_bool`] 同口径：不做真假值强转。
fn read_optional_scene_bool(
    payload: &Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, Fault> {
    match payload.get(field) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SCENE_PAYLOAD_FIELD}.{field}` 必须是布尔, 实际收到 {value}"), "field": format!("{SCENE_PAYLOAD_FIELD}.{field}"),
                    "reason": "valueMustBeBoolean",
                    "received": value,)
        }),
    }
}

/// 读 `setRoutingGain` 的目标增益（`ops[].value`，数字**或** `null`）。
///
/// 三态**不折叠**：JSON `null` 就是模型的 `None`（单位增益），数字才是 `Some(f32)`。
/// 缺字段、布尔、字符串、对象都是**响亮失败**（[`read_number`] 的 `valueMustBeNumber`
/// 只在"给了但不是数字"时报，缺字段走统一的 [`missing`]）。
///
/// 收窄与有限性判定**复用一个入口**（[`read_number`]）：`f64 → f32` 的舍入是模型
/// 载荷类型本身要求的，而"收窄之后不是有限数"（例如 `1e39`）必须**在收窄之后**判 ——
/// 否则一个 JSON 里有限、`f32` 里是 `inf` 的值会一路走到模型层才被拒
/// （与 `setParam` 那一票修正过的口径逐条相同）。
///
/// # Errors
///
/// - 缺 `value` → 统一的缺字段错误；
/// - `value` 既不是数字也不是 `null` → `INVALID_PARAMETER_RANGE`
///   （`reason = "valueMustBeNumber"`）；
/// - `value` 收窄到 `f32` 后不是有限数 → `INVALID_PARAMETER_RANGE`
///   （`reason = "nonFiniteValue"`）。
fn read_routing_gain(object: &Map<String, Value>) -> Result<Option<f32>, Fault> {
    let raw = object
        .get(SET_ROUTING_GAIN_VALUE_FIELD)
        .ok_or_else(|| missing(SET_ROUTING_GAIN_VALUE_FIELD, "数字或 null"))?;
    if raw.is_null() {
        return Ok(None);
    }
    read_number(object, SET_ROUTING_GAIN_VALUE_FIELD).map(Some)
}

/// 读 `setParam` 的可选 `paramName`（缺键 = `None`；给了必须是字符串）。
///
/// 空字符串不在这里拦：它只是一个注定查不到的名字，会在编译期的按名解析
/// 里以 `paramNameNotFound` 连同可用名全集一起被拒 —— 在解析期另发明一条
/// 「空名」规则只会让同一个失败有两副面孔。
fn read_optional_param_name(object: &Map<String, Value>) -> Result<Option<String>, Fault> {
    let raw = some_or_return!(object.get(SET_PARAM_PARAM_NAME_FIELD), Ok(None));
    raw.as_str()
        .map(|text| Some(text.to_owned()))
        .ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SET_PARAM_PARAM_NAME_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": SET_PARAM_PARAM_NAME_FIELD,
                    "reason": "paramNameMustBeString",
                    "received": raw,)
        })
}

/// 解析 `setParam` 的 `lane`（只认 [`StaticLane::NAMES`]）。
///
/// 词汇表与 `yeban_edit_automation` **同一份**（[`LaneKind`]）：已知但不可写的两个目标是
/// **响亮失败**，未知名字（别名 / 拼错）是另一条响亮失败，两条都不静默回退到默认值。
///
/// | 情形 | `data.reason` |
/// | :--- | :--- |
/// | `lane` 不是字符串 | `laneMustBeString` |
/// | 名字是另外两个自动化目标（`SendGain` / `Macro`） | `staticLaneNotApplicable` |
/// | 名字不在 [`LaneKind`] 的词汇表里（别名 / 拼错） | `unknownStaticLane` |
/// | `lane` 缺失 | 统一的缺字段错误（无 `data`） |
/// | `lane == "DeviceParam"` 而 `slotIndex` 缺失或不是非负整数 | 统一的缺字段 / 非负整数错误 |
/// | `paramIndex` 与 `paramName` 都不给 | 统一的缺字段错误（指 `paramIndex`，与旧口径一致） |
/// | `paramName` 给了但不是字符串 | `paramNameMustBeString` |
///
/// `paramName` 的**解析**（名字→下标、双给一致性）不在这里：解析期没有工程
/// 在手，统一由编译期的 [`resolve_set_param_device`] 做（与 `yeban_edit_automation`
/// 共用 [`super::automation::resolve_device_param_address`] 一份实现）。
fn parse_static_lane(object: &Map<String, Value>) -> Result<StaticLane, Fault> {
    let raw = object.get(SET_PARAM_LANE_FIELD).ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`setParam` 缺少 `{}`：可写目标只有 {}",
                SET_PARAM_LANE_FIELD,
                StaticLane::NAMES.join(" / ")
            ), "field": SET_PARAM_LANE_FIELD,
                "reason": "missingField",
                "expected": "one of StaticLane names",
                "allowed": StaticLane::NAMES,
                "hint": "`lane` 是必填项：TrackVolume（轨音量）/ TrackPan（轨声相）/ DeviceParam（设备参数；另需 slotIndex 与 paramIndex 或 paramName）",)
    })?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{SET_PARAM_LANE_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": SET_PARAM_LANE_FIELD,
                "reason": "laneMustBeString",
                "allowed": StaticLane::NAMES,)
    })?;
    let kind = some_or_return!(
        LaneKind::parse(text),
        Err(
            fault_json!(invalid_param, format!("未知静态目标 `{text}`"), "field": SET_PARAM_LANE_FIELD,
                "reason": "unknownStaticLane",
                "received": text,
                "allowed": StaticLane::NAMES,
                "note": "只接受 project.json 的规范变体名 (不接受 trackVolume 这类别名)",)
        )
    );
    // 另外两个目标是**已知但此形态不适用**：说清楚它们各自为什么不适用，
    // 而不是笼统地报"未知名字"。
    match kind {
        LaneKind::TrackVolume => Ok(StaticLane::TrackVolume),
        LaneKind::TrackPan => Ok(StaticLane::TrackPan),
        LaneKind::DeviceParam => Ok(StaticLane::DeviceParam {
            // ⚠ `slotIndex` **必填**（缺省不是 0）：缺了却静默写第 0 槽
            // 会改到调用方没点名的东西。
            slot_index: read_usize(object, SET_PARAM_SLOT_FIELD)?,
            // `paramIndex` 与 `paramName` 至少给一个：给了名字，下标可以缺；
            // 两个都不给 ⇒ 与旧口径逐字相同的缺字段错误（指 `paramIndex`）。
            param_index: if object.contains_key(SET_PARAM_PARAM_FIELD) {
                Some(read_usize(object, SET_PARAM_PARAM_FIELD)?)
            } else if object.contains_key(SET_PARAM_PARAM_NAME_FIELD) {
                None
            } else {
                return Err(missing(SET_PARAM_PARAM_FIELD, "非负整数"));
            },
            param_name: read_optional_param_name(object)?,
        }),
        LaneKind::SendGain => Err(
            fault_json!(invalid_param, "`setParam` 不接受目标 `SendGain`: `SendGain` 的取值是 `Option<f32>` \
             (`None` = 单位增益), `Op::SetParam` 明文拒绝它; 发送增益必须走 `Op::SetRoutingGain`", "field": SET_PARAM_LANE_FIELD,
                "reason": "staticLaneNotApplicable",
                "received": kind.as_str(),
                "allowed": StaticLane::NAMES,),
        ),
        LaneKind::Macro => Err(fault_json!(invalid_param, format!(
                "`{SET_PARAM_KIND}` 不接受目标 `{}`: 本形态写音轨静态音量/声相与设备参数; \
                 宏的静态写入在工具面没有通路",
                kind.as_str()
            ), "field": SET_PARAM_LANE_FIELD,
                "reason": "staticLaneNotApplicable",
                "received": kind.as_str(),
                "allowed": StaticLane::NAMES,)),
        LaneKind::MidiCc => Err(fault_json!(invalid_param, format!(
                "`{SET_PARAM_KIND}` 不接受目标 `{}`: `MidiCc` 没有静态参数可写 \
                 (它的值就是泳道曲线本身); 控制器自动化走 `yeban_edit_automation` 的 `MidiCc` 泳道",
                kind.as_str()
            ), "field": SET_PARAM_LANE_FIELD,
                "reason": "staticLaneNotApplicable",
                "received": kind.as_str(),
                "allowed": StaticLane::NAMES,)),
    }
}

/// 把 `setParam` 的设备参数寻址**交给 render 的唯一解析入口**，并把它回答的三种
/// 失败原样抬成领域错误。
///
/// - 越界 / 音轨不存在：复用 [`UnresolvedReason`] 的**逐字原因串**（⛔ 不新造词）；
/// - 名字不在离线渲染器消费的白名单里：复用 `ResolvedDeviceParam::unresolved_reason`
///   的**唯一字面量** `paramNotSupported` —— 写完导出不会变声的参数，必须在**提案期**
///   就响亮拒绝，而不是让调用方以为写进去了。
///
/// 寻址本身分两步：调用方给了 `paramName` 时，先经
/// [`super::automation::resolve_device_param_address`]（与 `yeban_edit_automation`
/// 共用的一份）把名字解析成下标（或核对与 `paramIndex` 的一致性）；纯下标
/// 调用**跳过这一步**，下面的判定与旧实现逐字相同。名字只活在提案期 ——
/// 返回值永远是**已确认可写、下标已定**的 `StaticLane::DeviceParam`
/// （`param_name` 已清空）；`device_id` 只用于错误读数（模型 `Op::SetParam`
/// 的寻址仍是两个序数，与 `#263` 的解析口径一致）。
fn resolve_set_param_device(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: Option<usize>,
    param_name: Option<&str>,
) -> Result<(StaticLane, String), Fault> {
    let param_index = match (param_index, param_name) {
        // 纯下标：完全走旧路（下面的唯一解析入口全套判定）。
        (Some(index), None) => index,
        // 名字参与寻址（只给名字 / 双给）：先共用解析定下标，再落回旧路做白名单。
        _ => {
            super::automation::resolve_device_param_address(
                project,
                track_id,
                slot_index,
                param_index,
                param_name,
            )?
            .0
        }
    };
    let track_text = track_id.to_canonical_string();
    let resolved = match resolve_device_param(project, track_id, slot_index, param_index) {
        Ok(resolved) => resolved,
        Err(reason) => {
            return Err(match reason {
                UnresolvedReason::TrackNotFound => {
                    fault_json!(entity_not_found, format!("`{SET_PARAM_KIND}` 的设备参数寻址失败: 音轨 {track_text} 不存在"), "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",
                        "reason": "trackNotFound",
                        "trackId": track_text,)
                }
                UnresolvedReason::SlotOutOfRange => fault_json!(out_of_range, format!(
                        "`{SET_PARAM_KIND}` 的设备参数寻址越界: 音轨 {track_text} 的第 \
                         {slot_index} 槽不存在"
                    ), "field": SET_PARAM_SLOT_FIELD,
                        "reason": "slotOutOfRange",
                        "trackId": track_text,
                        "slotIndex": slot_index,
                        "paramIndex": param_index,),
                UnresolvedReason::ParamIndexOutOfRange => fault_json!(out_of_range, format!(
                        "`{SET_PARAM_KIND}` 的设备参数寻址越界: 音轨 {track_text} 第 \
                         {slot_index} 槽的设备没有第 {param_index} 个参数"
                    ), "field": SET_PARAM_PARAM_FIELD,
                        "reason": "paramIndexOutOfRange",
                        "trackId": track_text,
                        "slotIndex": slot_index,
                        "paramIndex": param_index,),
            });
        }
    };
    if let Some(reason) = resolved.unresolved_reason() {
        return Err(fault_json!(invalid_param, format!(
                "`{SET_PARAM_KIND}` 不接受设备参数 `{}` (设备 {}): 该名字不在离线渲染器\
                 消费的参数名白名单里, 写进去导出的声音不会变",
                resolved.param_name,
                resolved.device_id.to_canonical_string()
            ), "field": SET_PARAM_PARAM_FIELD,
                "reason": reason,
                "trackId": track_text,
                "slotIndex": slot_index,
                "paramIndex": param_index,
                "deviceId": resolved.device_id.to_canonical_string(),
                "paramName": resolved.param_name,
                "hint": "参数名与单位见 `insertDevice` 的 `device.params.items`; \
                         大小写不敏感, 但必须是渲染器真的消费的名字",));
    }
    // ⭐ 第五份报告 A-3：命中参数的**规范名**随解析结果一并带出（回执回显用）。
    // 名字只有一个来源 —— 渲染器解析入口给出的 `resolved.param_name`（设备定义里
    // 存的原文），与 `yeban_edit_automation` 回执的 `resolvedParamName` 同一口径。
    let resolved_param_name = resolved.param_name.clone();
    Ok((
        StaticLane::DeviceParam {
            slot_index,
            param_index: Some(param_index),
            param_name: None,
        },
        resolved_param_name,
    ))
}

/// 读一个**音轨开关**的目标态（`ops[].value` 或其读回键别名，只收 JSON 布尔）。
///
/// 先把开关对象上**不该出现**的键拒掉（[`reject_track_flag_fields`]），再读值：
/// 顺序是刻意的 —— 拼错的键必须最先被点名，⛔ 不让"值看起来没问题"的路径
/// 把未知键吞掉。`ops[].trackId` 现在是**合法**的可选键（逐条点名目标音轨，
/// 缺省回退到顶层 `trackId`）。
///
/// `yeban_query_project` 回读的轨对象把这三个开关叫 `mute` / `solo` /
/// `invert_polarity`，与写侧规范名 `value` 不同。`alias` 是该 `kind` 对应的读回键，
/// 允许直接照回读抄；`value` 与 `alias` 只能给一个（同给 ⇒ 响亮失败，⛔ 不静默挑
/// 一个）。错误报文点名 `ops[index]`，批内可一眼定位。
///
/// `1` / `0` / `"true"` / `null` 一律**响亮失败**，不做真假值强转：模型 `TrackV3::mute`
/// 是 `bool`，一次"猜调用方意思"的强转就是第二份语义。
fn parse_track_flag_value(
    object: &Map<String, Value>,
    index: usize,
    kind: &str,
    alias: &str,
) -> Result<bool, Fault> {
    reject_track_flag_fields(object, index, kind, alias)?;
    let canonical = object.get(TRACK_FLAG_VALUE_FIELD);
    let aliased = object.get(alias);
    let (field, raw) = match (canonical, aliased) {
        (Some(_), Some(_)) => {
            return Err(fault_json!(invalid_param, format!(
                    "`ops[{index}]` 的 `{kind}` 同时给了 `{TRACK_FLAG_VALUE_FIELD}` 与读回键 \
                     `{alias}`；同一开关只能给一个（两种写法等价，留一个即可）"
                ), "reason": "unknownFlagField",
                    "unsupportedFields": [alias],
                    "supportedFlagFields": track_flag_fields(alias),
                    "hint": format!(
                        "`{TRACK_FLAG_VALUE_FIELD}` 与 `{alias}` 二选一；照 query 回读抄 `{alias}`，\
                         或用规范名 `{TRACK_FLAG_VALUE_FIELD}`"
                    ),));
        }
        (Some(raw), None) => (TRACK_FLAG_VALUE_FIELD, raw),
        (None, Some(raw)) => (alias, raw),
        (None, None) => {
            return Err(fault_json!(invalid_param, format!(
                    "`ops[{index}]` 的 `{kind}` 缺少布尔值：写规范键 `{TRACK_FLAG_VALUE_FIELD}`，\
                     或照 query 回读抄 `{alias}`"
                ), "reason": "missingField",
                    "field": TRACK_FLAG_VALUE_FIELD,));
        }
    };
    raw.as_bool().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`ops[{index}]` 的 `{kind}.{field}` 必须是布尔, 实际收到 {raw} \
                 (开关不做真假值强转: `1` / `\"true\"` 都不是布尔)"
            ), "field": field,
                "reason": "valueMustBeBoolean",
                "received": raw,)
    })
}

/// 某个开关 `kind` 允许出现的全部键（基础三键 + 自己的读回键别名）。
fn track_flag_fields(alias: &str) -> Vec<&str> {
    let mut fields = TRACK_FLAG_FIELDS.to_vec();
    fields.push(alias);
    fields
}

/// 拒绝开关对象里 [`TRACK_FLAG_FIELDS`] 与读回键 `alias` 之外的键。
///
/// 与 [`reject_unknown_note_fields`] 同一口径（"拼错的键必须被拒绝, 不能静默忽略"），
/// 只是对象更小。错误报文点名 `ops[index]` 与多余键名（整批回滚时客户端要能定位是
/// 哪一条错）；`data.hint` 明确写出目标音轨的两个位置（`ops[].trackId` 逐条点名，
/// 缺省回退到工具顶层 `trackId`）以及读回键别名。
fn reject_track_flag_fields(
    object: &Map<String, Value>,
    index: usize,
    kind: &str,
    alias: &str,
) -> Result<(), Fault> {
    let supported = track_flag_fields(alias);
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !supported.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`ops[{index}]` 的 `{kind}` 音轨开关操作里有不支持的键: {} \
             (支持集合只有 {supported:?})",
            unknown.join(", ")
        ), "reason": "unknownFlagField",
            "unsupportedFields": unknown,
            "supportedFlagFields": supported,
            "hint": format!(
                "目标音轨是 ops[].trackId (逐条点名) 或工具顶层的 `trackId` (缺省回退); \
                 开关值写 `{TRACK_FLAG_VALUE_FIELD}`，也可照 query 回读抄 `{alias}`"
            ),))
}

/// 拒绝 `setTransportConfig` 里 [`TRANSPORT_CONFIG_FIELDS`] 之外的键。
///
/// 与 [`reject_track_flag_fields`] 同一条口径，但这里的三个字段**一个都不能省**：
/// `ADR-0001 D43` 规定走带配置的三个字段都是必需陈述 —— 缺一个就会"静默伪造一个
/// 作者从未做过的选择"（缺 `metronomeEnabled` 会静默关掉节拍器、缺 `countInBars`
/// 会静默取消预备拍、缺 `launchQuantization` 会静默换成一小节量化）。
fn reject_transport_config_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !TRANSPORT_CONFIG_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "走带配置操作里有不支持的键: {} (支持集合只有 {TRANSPORT_CONFIG_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownTransportConfigField",
            "unsupportedFields": unknown,
            "supportedTransportConfigFields": TRANSPORT_CONFIG_FIELDS,))
}

/// 读一个**必填**布尔（⛔ 不做真假值强转：`1` / `"true"` 都不是布尔）。
fn read_required_bool(object: &Map<String, Value>, field: &str) -> Result<bool, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "布尔"))?;
    raw.as_bool().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是布尔, 实际收到 {raw} (不做真假值强转)"), "field": field,
                "reason": "valueMustBeBoolean",
                "received": raw,)
    })
}

/// 读一个**必填**、值可为 `null` 的非负整数（`null` = 不启用该端）。
///
/// 与 [`read_optional_u64`] 的区别只有一条：**缺键必须响亮失败**。`setClipPlacementFade`
/// 是整体替换一对淡值 ⇒ 缺一端就等于替作者擅自清掉另一端，⛔ 不能把缺键与 `null` 混同。
fn read_required_optional_u64(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "非负整数或 null"))?;
    if raw.is_null() {
        return Ok(None);
    }
    raw.as_u64().map(Some).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是非负整数或 null, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedIntegerOrNull",
                "received": raw,)
    })
}

/// 读一个**必填**的非负整数（`u64` 全域）。
///
/// ⚠ **为什么新增它**：⭐ 摆放长度是 `u64`，⭐ 而本文件此前只有 `read_required_u8`；
/// ⚠ ⭐ **它复用既有的通用 reason 名 `valueMustBeUnsignedInteger`**（⭐ 与
/// [`read_required_u8`] 同一条）⇒ ⭐ **⛔ 不新增 `reason` 名**、⭐ 故 `reason` 面的
/// 规范形式（⭐ 冻结摘要 ＋ 两张黄金表）**不受影响**。
/// ⚠ **只收 JSON 无符号整数**（⛔ 不做真假值强转：`"480"` 与 `480.0` 都不是整数）。
fn read_required_u64(object: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "非负整数"))?;
    raw.as_u64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是非负整数, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "received": raw,)
    })
}

/// 读一个**必填**、下界为 1 的整数（`tick` 类的映射点用）。
///
/// 与 [`read_required_u64`] 的区别只在**下界文案**：0 与负数都必须说“必须是 ≥ 1 的
/// 整数”，⛔ 不能再写“非负整数”把 0 说成合法（T-FIX-1824 / T-FIX-1107 同类残留）。
/// tick 0 仍保留既有 `tempoMapZeroTick` reason；负数/非整数保留
/// `valueMustBeUnsignedInteger`，两者共用同一条模板，只有 `received` 不同。
fn read_required_u64_at_least_one(object: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    const EXPECTED: &str = "≥ 1";
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "≥ 1 的整数"))?;
    match raw.as_u64() {
        Some(number) if number >= 1 => Ok(number),
        Some(0) => Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 {EXPECTED} 的整数, 实际收到 0"), "field": field,
                "reason": "tempoMapZeroTick",
                "tick": 0,
                "expected": EXPECTED,
                "received": 0,),
        ),
        Some(number) => Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 {EXPECTED} 的整数, 实际收到 {number}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "expected": EXPECTED,
                "received": number,),
        ),
        None => Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 {EXPECTED} 的整数, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "expected": EXPECTED,
                "received": raw,),
        ),
    }
}

fn read_required_u8(object: &Map<String, Value>, field: &str) -> Result<u8, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "0..=255 的整数"))?;
    let value = raw.as_u64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是 0..=255 的整数, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "received": raw,)
    })?;
    u8::try_from(value).map_err(|_| {
        fault_json!(invalid_param, format!("`{field}` 超出 0..=255, 实际收到 {value}"), "field": field,
                "reason": "valueOutOfRange",
                "received": value,
                "max": u8::MAX,)
    })
}

/// 读一个**必填**的启动量化名（取值与线协议逐字相同，⛔ 不发明拼写）。
fn read_required_launch_quantization(
    object: &Map<String, Value>,
    field: &str,
) -> Result<LaunchQuantization, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "启动量化名"))?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    match text {
        "Off" => Ok(LaunchQuantization::Off),
        "Bar" => Ok(LaunchQuantization::Bar),
        "TwoBars" => Ok(LaunchQuantization::TwoBars),
        "FourBars" => Ok(LaunchQuantization::FourBars),
        "EightBars" => Ok(LaunchQuantization::EightBars),
        "HalfBeat" => Ok(LaunchQuantization::HalfBeat),
        "QuarterBeat" => Ok(LaunchQuantization::QuarterBeat),
        "EighthBeat" => Ok(LaunchQuantization::EighthBeat),
        "SixteenthBeat" => Ok(LaunchQuantization::SixteenthBeat),
        other => Err(fault_json!(invalid_param, format!(
                "`{field}` 不是规范的启动量化名: {other}                  (规范名与线协议逐字相同: Off / Bar / TwoBars / FourBars / EightBars / HalfBeat / QuarterBeat / EighthBeat / SixteenthBeat)"
            ), "field": field,
                "reason": "unknownLaunchQuantization",
                "received": other,
                "allowed": ["Off", "Bar", "TwoBars", "FourBars", "EightBars", "HalfBeat", "QuarterBeat", "EighthBeat", "SixteenthBeat"],)),
    }
}

/// 解析 `setTransportConfig` 的载荷对象（三个字段**全部必填**）。
///
/// 顺序刻意：**先拒绝未知键**，再逐个读必填字段 ⇒ 最危险的错键
/// （`metronome_enabled` / `countInBars` 拼错）在任何"值看起来没问题"的路径之前点名。
///
/// # Errors
///
/// - 未知键 → `unknownTransportConfigField`；
/// - 任一字段缺失 → `MISSING_PARAMETER`；
/// - `metronomeEnabled` 非布尔 / `countInBars` 非 `0..=255` 整数 /
///   `launchQuantization` 非规范名 → 各自的 `reason`，⛔ 绝不静默回退到默认值。
fn parse_transport_config(object: &Map<String, Value>) -> Result<TransportConfig, Fault> {
    reject_transport_config_fields(object)?;
    Ok(TransportConfig {
        metronome_enabled: read_required_bool(object, TRANSPORT_METRONOME_FIELD)?,
        metronome_volume: yeban_model::project::METRONOME_VOLUME_DEFAULT,
        count_in_bars: read_required_u8(object, TRANSPORT_COUNT_IN_FIELD)?,
        launch_quantization: read_required_launch_quantization(object, TRANSPORT_LAUNCH_FIELD)?,
        // MCP 的 setTransportConfig 仍只接受原三字段；punch 由 UI 打点写入，playhead 由保存时写入。
        punch_in_tick: None,
        punch_out_tick: None,
        cycle_start_tick: None,
        cycle_end_tick: None,
        playhead_ticks: None,
    })
}

/// 解析 `setAutomationLane` 的载荷对象（`ops[].lane`）。
///
/// 顺序是刻意的：先拒绝未知键（`unknownLaneField`），再判"取走"与属性互斥
/// （`removeTakesNoProperties`），最后才解析。这样最危险的错键（把 `lane`
/// 写成 `target`、把 `readEnabled` 写成 `read_enabled`）在任何"值看起来没问题"
/// 的路径之前就被点名。
///
/// # Errors
///
/// - `lane` 不是对象 / 缺 `lane.lane` / 未知目标名 / 缺 `edgeId`
///   （`SendGain`） → `INVALID_PARAMETER_RANGE`；
/// - `lane` 里有 [`SET_AUTOMATION_LANE_FIELDS`] 之外的键 → `unknownLaneField`；
/// - `remove: true` 与属性键同给 → `removeTakesNoProperties`；
/// - `readEnabled` 不是布尔 / `writeMode` 不是规范名 / `domain` 形状非法 →
///   各自的 `reason`，绝不静默回退到默认值。
fn parse_lane_edit(object: &Map<String, Value>) -> Result<LaneEdit, Fault> {
    let lane = object
        .get(SET_AUTOMATION_LANE_FIELD)
        .and_then(Value::as_object)
        .ok_or_else(|| missing(SET_AUTOMATION_LANE_FIELD, "对象"))?;
    reject_unknown_lane_fields(lane)?;
    let remove = read_optional_lane_bool(lane, LANE_REMOVE_FIELD)?.unwrap_or(false);
    let patch = parse_lane_patch(lane)?;
    if remove && !patch.is_empty() {
        return Err(
            fault_json!(invalid_param, "`remove: true` 与属性键 (readEnabled/writeMode/domain) 不能同给: \
             「把这条泳道取走」与「把它改成什么」是两件事", "field": LANE_REMOVE_FIELD,
                "reason": "removeTakesNoProperties",
                "properties": [
                    LANE_READ_ENABLED_FIELD,
                    LANE_WRITE_MODE_FIELD,
                    LANE_DOMAIN_FIELD,
                ],),
        );
    }
    let spec = LaneTargetSpec::parse(lane)?;
    Ok(LaneEdit {
        spec,
        change: if remove {
            LaneChange::Remove
        } else {
            LaneChange::Set(patch)
        },
    })
}
/// 拒绝 `ops[].lane` 对象里 [`SET_AUTOMATION_LANE_FIELDS`] 之外的键。
///
/// 与 [`reject_track_flag_fields`] 同一口径（"拼错的键必须被拒绝, 不能静默忽略"）：
/// 一条被静默忽略的 `read_enabled`（下划线写法）会让调用方以为读开关已经关掉，
/// 而它其实**没关** —— 那正是本形态要修掉的那类"报得出、改不了"。
fn reject_unknown_lane_fields(lane: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = lane
        .keys()
        .map(String::as_str)
        .filter(|key| !SET_AUTOMATION_LANE_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{SET_AUTOMATION_LANE_FIELD}` 里有不支持的键: {} \
             (支持集合: {SET_AUTOMATION_LANE_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownLaneField",
            "unsupportedFields": unknown,
            "supportedLaneFields": SET_AUTOMATION_LANE_FIELDS,
            "hint": "属性名与 `yeban_edit_automation` 响应里的同名 \
                     (`readEnabled` / `writeMode` / `domain`), 不是 project.json 的 \
                     下划线写法",))
}

/// 解析 `removeAutomationPoint` 的载荷（`ops[].point`）。
///
/// 顺序是刻意的：先拒绝**操作对象**上不该出现的键（顶层写 `tick` 是最像"写对了"
/// 的错法：它会被静默忽略 ⇒ 调用方以为删了 tick 1920 的点），再拒绝**载荷对象**上的键，
/// 最后才解析寻址 —— 与 [`parse_lane_edit`] / [`parse_track_flag_value`] 同一纪律。
///
/// `tick` 与 `pointId` **恰好给一个**（[`PointAddress`] 的两个变体）：
/// 两个同给是 `pointAddressIsAmbiguous`，都不给是 `pointAddressRequired`。
///
/// # Errors
///
/// - `point` 缺失 / 不是对象 → 统一的缺字段错误；
/// - 操作对象或 `point` 对象里有不支持的键 → `INVALID_PARAMETER_RANGE`
///   （`reason` = `unknownPointRemovalField` / `unknownPointField` /
///   `lanePropertiesNotApplicableToPointRemoval`）；
/// - 寻址不是恰好一个 → `pointAddressIsAmbiguous` / `pointAddressRequired`；
/// - `tick` 不是非负整数 / `pointId` 不是合法 ULID → `INVALID_PARAMETER_RANGE`；
/// - 泳道寻址本身非法（未知目标名 / `SendGain` 缺 `edgeId` / 下标形状错）→
///   [`LaneTargetSpec::parse`] 给出的错误。
fn parse_point_removal(
    object: &Map<String, Value>,
) -> Result<(LaneTargetSpec, PointAddress), Fault> {
    reject_point_removal_op_fields(object)?;
    let point = object
        .get(REMOVE_POINT_FIELD)
        .and_then(Value::as_object)
        .ok_or_else(|| missing(REMOVE_POINT_FIELD, "对象"))?;
    reject_point_fields(point)?;
    let spec = LaneTargetSpec::parse(point)?;
    let address = match (
        point.get(REMOVE_POINT_TICK_FIELD),
        point.get(REMOVE_POINT_ID_FIELD),
    ) {
        (Some(_), Some(_)) => {
            return Err(fault_json!(invalid_param, format!(
                    "`{REMOVE_POINT_TICK_FIELD}` 与 `{REMOVE_POINT_ID_FIELD}` 不能同给: \
                     要取走的是哪一个点必须**恰好**由其中一个决定"
                ), "field": format!("{REMOVE_POINT_FIELD}.{REMOVE_POINT_ID_FIELD}"),
                    "reason": "pointAddressIsAmbiguous",
                    "addressFields": [REMOVE_POINT_TICK_FIELD, REMOVE_POINT_ID_FIELD],));
        }
        (Some(_), None) => PointAddress::Tick(read_u64(point, REMOVE_POINT_TICK_FIELD)?),
        (None, Some(_)) => PointAddress::Id(read_id(point, REMOVE_POINT_ID_FIELD)?),
        (None, None) => {
            return Err(fault_json!(invalid_param, format!(
                    "必须给定 `{REMOVE_POINT_TICK_FIELD}` (文档里落在该 tick 的那个点) 或 \
                     `{REMOVE_POINT_ID_FIELD}` (点的显式身份), 二者恰好一个"
                ), "field": REMOVE_POINT_FIELD,
                    "reason": "pointAddressRequired",
                    "addressFields": [REMOVE_POINT_TICK_FIELD, REMOVE_POINT_ID_FIELD],));
        }
    };
    Ok((spec, address))
}

/// 拒绝 `removeAutomationPoint` 操作对象里 [`REMOVE_POINT_OP_FIELDS`] 之外的键。
///
/// 与 [`reject_track_flag_fields`] 同一口径（"拼错的键必须被拒绝, 不能静默忽略"）：
/// 顶层写 `tick` / `pointId`（正确的位置是 `point` 对象里）若被静默忽略，
/// 调用方会以为点已经取走。`data.hint` 明确写出两个正确位置。
fn reject_point_removal_op_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !REMOVE_POINT_OP_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{REMOVE_AUTOMATION_POINT_KIND}` 操作里有不支持的键: {} \
             (支持集合只有 {REMOVE_POINT_OP_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownPointRemovalField",
            "unsupportedFields": unknown,
            "supportedPointRemovalFields": REMOVE_POINT_OP_FIELDS,
            "hint": format!(
                "点寻址在 `{REMOVE_POINT_FIELD}` 对象里 (`{REMOVE_POINT_TICK_FIELD}` 或 \
                 `{REMOVE_POINT_ID_FIELD}`); 目标音轨是工具顶层的 `trackId`"
            ),))
}

/// 拒绝 `ops[].point` 对象里 [`REMOVE_POINT_FIELDS`] 之外的键。
///
/// 两档**分开点名**（不混成一句"未知键"）：四个泳道**属性**键
/// （`readEnabled` / `writeMode` / `domain` / `remove`）在 `setAutomationLane` 里是合法的，
/// 只是**本形态不适用**（取走一个点不改泳道的属性）—— 与摆放形态的
/// `placementFieldNotApplicable` 同款口径；其余才是真的未知键。
fn reject_point_fields(point: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = point
        .keys()
        .map(String::as_str)
        .filter(|key| !REMOVE_POINT_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let not_applicable: Vec<&str> = unknown
        .iter()
        .copied()
        .filter(|key| SET_AUTOMATION_LANE_FIELDS.contains(key))
        .collect();
    if !not_applicable.is_empty() {
        return Err(fault_json!(invalid_param, format!(
                "`{REMOVE_POINT_FIELD}` 里有本形态不适用的泳道属性键: {} \
                 (取走一个点不改泳道的读开关 / 写模式 / 取值域; 那些走 `{SET_AUTOMATION_LANE_KIND}`)",
                not_applicable.join(", ")
            ), "reason": "lanePropertiesNotApplicableToPointRemoval",
                "unsupportedFields": not_applicable,
                "supportedPointFields": REMOVE_POINT_FIELDS,));
    }
    Err(fault_json!(invalid_param, format!(
            "`{REMOVE_POINT_FIELD}` 里有不支持的键: {} (支持集合: {REMOVE_POINT_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownPointField",
            "unsupportedFields": unknown,
            "supportedPointFields": REMOVE_POINT_FIELDS,))
}

/// 解析三个**可选**属性键（缺省 = 保留现值）。
fn parse_lane_patch(lane: &Map<String, Value>) -> Result<LanePatch, Fault> {
    let domain = match lane.get(LANE_DOMAIN_FIELD) {
        // 缺省 = 调用方没提这个键 ⇒ 保留现值（与"清掉覆盖"不是同一件事）。
        None => None,
        // 明写 `null` = 清掉显式覆盖（回到"派生自目标"）。
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(parse_lane_domain(value)?)),
    };
    Ok(LanePatch {
        read_enabled: read_optional_lane_bool(lane, LANE_READ_ENABLED_FIELD)?,
        write_mode: read_optional_write_mode(lane)?,
        domain,
    })
}

/// 读一个**可选**布尔键（`None` = 缺省；给出 `null` / 数字 / 字符串一律响亮失败）。
///
/// 与 [`parse_track_flag_value`] 同口径：不做真假值强转。
fn read_optional_lane_bool(lane: &Map<String, Value>, field: &str) -> Result<Option<bool>, Fault> {
    match lane.get(field) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| {
            fault_json!(invalid_param, format!("`{field}` 必须是布尔, 实际收到 {value}"), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{field}"),
                    "reason": "valueMustBeBoolean",
                    "received": value,)
        }),
    }
}

/// 读**可选**写模式（`None` = 缺省）。只认 [`LANE_WRITE_MODES`] 里的规范名。
fn read_optional_write_mode(
    lane: &Map<String, Value>,
) -> Result<Option<AutomationWriteMode>, Fault> {
    let raw = some_or_return!(lane.get(LANE_WRITE_MODE_FIELD), Ok(None));
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{LANE_WRITE_MODE_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_WRITE_MODE_FIELD}"),
                "reason": "writeModeMustBeString",
                "allowed": LANE_WRITE_MODES,)
    })?;
    // 词表与 `AutomationWriteMode` 的 serde 名字**同源**：判据
    // `lane_write_modes_match_the_model_serde_names` 逐个钉住。
    let mode = match text {
        "Off" => AutomationWriteMode::Off,
        "Write" => AutomationWriteMode::Write,
        "Touch" => AutomationWriteMode::Touch,
        "Latch" => AutomationWriteMode::Latch,
        other => {
            return Err(
                fault_json!(invalid_param, format!("未知写模式 `{other}`"), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_WRITE_MODE_FIELD}"),
                    "reason": "unknownWriteMode",
                    "received": other,
                    "allowed": LANE_WRITE_MODES,),
            );
        }
    };
    Ok(Some(mode))
}

/// 读取值域覆盖（`{"min":…,"max":…}`）。
///
/// 两端点都走 [`read_number`]（`f64` → `f32` 收窄**之后**判有限性：`1e300` 是有限
/// `f64` 而是无限 `f32`），再交给模型自己的 [`AutomationValueDomain::new`] ——
/// "端点按定义排序"这条不变量**只有一份**实现，本层不自己 `min`/`max`。
fn parse_lane_domain(value: &Value) -> Result<AutomationValueDomain, Fault> {
    let object = value.as_object().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`{LANE_DOMAIN_FIELD}` 必须是对象 {{\"min\":…,\"max\":…}} 或 null, \
                 实际收到 {value}"
            ), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_DOMAIN_FIELD}"),
                "reason": "domainMustBeObjectOrNull",)
    })?;
    let min = read_number(object, "min")?;
    let max = read_number(object, "max")?;
    AutomationValueDomain::new(min, max).map_err(|error| from_model("自动化取值域", &error))
}

/// 写模式的**规范名**（与 [`read_optional_write_mode`] 的词表同源）。
///
/// 走 `AutomationWriteMode` 自己的 serde 名字 ⇒ 模型加一个变体时，这里要么跟着
/// 编译失败（如果改成穷举 `match`），要么由判据 `lane_write_modes_match_the_model_serde_names`
/// 抓住漂移。绝不手写第二张会漂移的表。
#[must_use]
pub fn write_mode_name(mode: AutomationWriteMode) -> String {
    serde_json::to_value(mode)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// 读一个**有限**的 JSON 数字（`f64` → `f32`，与 `value` 的模型类型同宽）。
///
/// 两条防线各管一段，**没有一条是摆设**：
///
/// - JSON 解析器本身不会产出非有限的 `f64`（`serde_json` 对溢出成 `±inf` 的字面量
///   返回 `NumberOutOfRange`），所以"输入是 `NaN` / `±inf`"这条路走不通；
/// - **但收窄到 `f32` 会**：`1e300` 是有限 `f64`，`as f32` 之后是 `inf`。因此有限性
///   检查放在**收窄之后**，判的是模型真正收到的那个 `f32`。
///
/// 越界时本层报 `INVALID_PARAMETER_RANGE`（`data.reason = "nonFiniteValue"`）；
/// 模型 [`Op::SetParam`] 的 `validate_param_value` 对同一个 `f32` 也判 `NonFiniteValue`
/// ⇒ 契约码一致（`domain/error.rs` 的映射），不是两份口径。
/// 范围（声相 `-1.0..=1.0`）**不在这里**：那是模型的事。
fn read_number(object: &Map<String, Value>, field: &str) -> Result<f32, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "数字"))?;
    let number = raw.as_f64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是数字, 实际收到 {raw}"), "field": field, "reason": "valueMustBeNumber")
    })?;
    // `Op::SetParam` 的载荷类型就是 `f32`, 所以这一步的 f64 → f32 舍入是模型类型本身
    // 要求的 (与 `read_probability` 同型): IEEE 最近偶数, 确定性。
    #[allow(clippy::cast_possible_truncation)]
    let value = number as f32;
    if !value.is_finite() {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 收窄到 f32 后不是有限数: 输入 {number}, f32 {value}"), "field": field,
                "value": number,
                "narrowedToF32": value.to_string(),
                "reason": "nonFiniteValue",),
        );
    }
    Ok(value)
}

/// 解析 `note` 对象。
fn parse_note(object: &Map<String, Value>) -> Result<MidiNote, Fault> {
    reject_unknown_note_fields(object)?;
    let id = match object.get("id") {
        None | Some(Value::Null) => deterministic_id(&format!(
            "note:{start}:{pitch}:{duration}",
            start = object.get("startTick").and_then(Value::as_u64).unwrap_or(0),
            pitch = object.get("pitch").and_then(Value::as_u64).unwrap_or(0),
            duration = object
                .get("durationTicks")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )),
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| Fault::invalid_param_msg("`note.id` 必须是字符串"))?;
            EntityId::from_str(text).map_err(|error| {
                Fault::invalid_param_msg(format!("`note.id` 不是合法 ULID: {error}"))
            })?
        }
    };
    let start_tick = read_u64(object, "startTick")?;
    let pitch = read_range(object, "pitch", 0, MIDI_PITCH_MAX)?;
    let duration_ticks = object
        .get("durationTicks")
        .ok_or_else(|| {
            fault_json!(invalid_param, "`add` 音符缺少 `durationTicks`：时值必须 ≥1 tick（960 tick = 一个四分音符）", "field": "durationTicks",
                    "reason": "missingNoteDuration",
                    "min": 1,
                    "expected": "integer >= 1",
                    "hint": "`durationTicks` 是必填正整数：从起点起算的 tick 长度，960 tick = 一个四分音符",)
        })?
        .as_u64()
        .ok_or_else(|| {
            Fault::invalid_param_msg(format!("`durationTicks` 必须是非负整数, 实际收到 {:?}", object.get("durationTicks")),
            )
        })?;
    let velocity = match object.get("velocity") {
        None => yeban_model::music::DEFAULT_VELOCITY,
        Some(_) => read_range(object, "velocity", 0, MIDI_VELOCITY_MAX)?,
    };
    let mut note = MidiNote::new(id, start_tick, pitch, duration_ticks);
    note.velocity = velocity;
    note.channel = read_channel(object)?;
    note.probability = read_probability(object)?;
    note.ratchet = read_ratchet(object)?;
    note.micro_timing_ticks = read_micro_timing(object)?;
    note.syllable = read_syllable(object)?;
    note.phonemes = read_phonemes(object)?;
    // 先按**模型 `validate` 的前半段**判一次（音高/力度/概率/连击/微时序/时值）。
    // 模型 `validate` 的顺序是：… → 时值 → 滑音 → 弯音，而滑音/弯音的读取在下面 ⇒
    // 这一句让"时值早于滑音/弯音"这条优先级在两层一致（例如 `durationTicks:0` +
    // 一条非法曲线，模型报 `ZeroDuration`，本层也报它，⛔ 不是曲线错误）。
    note.validate()
        .map_err(|error| from_model("音符校验", &error))?;
    // 顺序照抄模型：滑音先、弯音后（`ADR-0012` D7）。
    note.slide = read_slide(object)?;
    note.pitch_bend_curve = read_pitch_bend_curve(object)?;
    // 读取器与模型同口径；再校验一次是让"`parse_note` 只产出合法音符"这条不变式
    // 不依赖两份实现永远同步（成本是一次 O(曲线点数) 的扫描，不在实时路径上）。
    note.validate()
        .map_err(|error| from_model("音符校验", &error))?;
    Ok(note)
}

/// 拒绝 `note` 对象里 [`NOTE_FIELDS`] 之外的键。
///
/// 键序是确定性的（`serde_json::Map` 在本 crate 的 feature 集合下是 `BTreeMap`），
/// 因此同一个非法载荷每次报的是**同一个** `field` —— 判据可以逐字钉住它。
///
/// # Errors
///
/// 出现未知键 ⇒ `INVALID_PARAMETER_RANGE`，`data` 带 `field`（第一个未知键）、
/// `supportedNoteFields`（[`NOTE_FIELDS`]）与 `hint`。
fn reject_unknown_note_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let unknown = some_or_return!(
        object
            .keys()
            .find(|key| !NOTE_FIELDS.contains(&key.as_str())),
        Ok(())
    );
    Err(
        fault_json!(invalid_param, format!("`note` 不接受字段 `{unknown}`（不是可选项缺失, 而是拼写/不支持）"), "field": unknown,
            "supportedNoteFields": NOTE_FIELDS,
            // 模型里有、但工具面**仍然没有**写入通路的表现力字段: 说出来, 不要吞掉。
            // ⚠ `slide` / `pitchBendCurve` / `channel` / `syllable` / `phonemes` 全部已接上
            // 通路 ⇒ 集合为空; 再往里塞一个已经能写的键就是假话。
            "unsupportedNoteFields": [],
            "hint": "未知键不静默忽略: 去掉它, 或改用 supportedNoteFields 里的字段",),
    )
}

/// 读可选的 `note.channel`（缺省 = `None` = 遵循所属轨道默认通道）。
///
/// 取值的**权威**判定在模型层（[`MidiNote::validate`] 的 `0..=MIDI_CHANNEL_MAX`）；
/// 这里额外拦一次同类区间，好让越界带上 `field` / `value` / `min` / `max` 的 `data` 载荷，
/// 并把"不是整数"这类 JSON 形状错误与区间错误分成两个契约码。
fn read_channel(object: &Map<String, Value>) -> Result<Option<u8>, Fault> {
    let value = some_or_return!(object.get(CHANNEL_FIELD), Ok(None));
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{CHANNEL_FIELD}` 必须是整数, 实际收到 {value}"))
    })?;
    if !(0..=i64::from(MIDI_CHANNEL_MAX)).contains(&number) {
        return Err(
            fault_json!(out_of_range, format!("`{CHANNEL_FIELD}` 越界: {number} 不在 0..={MIDI_CHANNEL_MAX}"), "field": CHANNEL_FIELD,
                "value": number,
                "min": 0,
                "max": MIDI_CHANNEL_MAX,),
        );
    }
    Ok(Some(number as u8))
}

/// 读可选的 `note.syllable`（歌词音节，缺省 = `None`）。
fn read_syllable(object: &Map<String, Value>) -> Result<Option<String>, Fault> {
    let value = some_or_return!(object.get(SYLLABLE_FIELD), Ok(None));
    let text = value.as_str().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{SYLLABLE_FIELD}` 必须是字符串, 实际收到 {value}"))
    })?;
    Ok(Some(text.to_owned()))
}

/// 读可选的 `note.phonemes`（音素序列，缺省 = 空数组 = 无音素）。
///
/// 形状在这里判（必须是数组、每项必须是字符串 ⇒ 带上 `phonemes` 字段名的
/// `INVALID_PARAMETER_RANGE`）；语义与求值在模型/渲染层，本层⛔ 不发明音素词表。
fn read_phonemes(object: &Map<String, Value>) -> Result<Vec<String>, Fault> {
    let value = some_or_return!(object.get(PHONEMES_FIELD), Ok(Vec::new()));
    let items = value.as_array().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PHONEMES_FIELD}` 必须是字符串数组, 实际收到 {value}"
        ))
    })?;
    items
        .iter()
        .map(|item| {
            item.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`{PHONEMES_FIELD}` 中的每个音素必须是字符串, 实际收到 {item}"
                ))
            })
        })
        .collect()
}

/// 读一个**必填但可为 `null`** 的表现力字段（`setNoteExpression` 专用）。
///
/// ⚠ **缺键不是 `null`**：本形态是**整体替换**（照 `setTransportConfig`）⇒ 三个键都必须
/// 被**显式陈述**；"保留现值"没有可表达的形态（那需要三态载荷 `Option<Option<T>>`）。
/// `null` = 清空 = 模型的 `None`（必然触发／等价于 1／无偏移）。
fn read_required_nullable<T>(
    object: &Map<String, Value>,
    field: &str,
    read: impl FnOnce(&Map<String, Value>) -> Result<Option<T>, Fault>,
) -> Result<Option<T>, Fault> {
    match object.get(field) {
        None => Err(missing(field, "该字段的值或 null（缺键 ⛔ 不等于 null）")),
        Some(Value::Null) => Ok(None),
        Some(_) => read(object),
    }
}

/// 读可选的 `note.ratchet`（缺省 = `None` = 等价于 1）。
///
/// 取值的**权威**判定在模型层（[`MidiNote::validate`] 的 `RATCHET_MIN..=RATCHET_MAX`）；
/// 这里额外拦一次同类区间，好让越界带上 `field` / `value` / `min` / `max` 的 `data`
/// 载荷（与 `pitch` / `velocity` / `probability` 的既有口径一致），并把"不是整数"
/// 这类 JSON 形状错误与区间错误分成两个契约码。
fn read_ratchet(object: &Map<String, Value>) -> Result<Option<u8>, Fault> {
    let value = some_or_return!(object.get(RATCHET_FIELD), Ok(None));
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{RATCHET_FIELD}` 必须是整数, 实际收到 {value}"))
    })?;
    if !(i64::from(RATCHET_MIN)..=i64::from(RATCHET_MAX)).contains(&number) {
        return Err(
            fault_json!(out_of_range, format!("`{RATCHET_FIELD}` 越界: {number} 不在 {RATCHET_MIN}..={RATCHET_MAX}"), "field": RATCHET_FIELD,
                "value": number,
                "min": RATCHET_MIN,
                "max": RATCHET_MAX,),
        );
    }
    Ok(Some(u8::try_from(number).unwrap_or(RATCHET_MAX)))
}

/// 读可选的 `note.microTimingTicks`（缺省 = `None` = 等价于 0）。
///
/// 与 [`read_ratchet`] 同口径：区间 `-MICRO_TIMING_MAX_ABS..=MICRO_TIMING_MAX_ABS`
/// 的权威判定在模型层，这里补 `field` / `value` / `min` / `max` 的 `data` 并区分
/// 形状错误与区间错误。
fn read_micro_timing(object: &Map<String, Value>) -> Result<Option<i16>, Fault> {
    let value = some_or_return!(object.get(MICRO_TIMING_FIELD), Ok(None));
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{MICRO_TIMING_FIELD}` 必须是整数, 实际收到 {value}"
        ))
    })?;
    let bound = i64::from(MICRO_TIMING_MAX_ABS);
    if !(-bound..=bound).contains(&number) {
        return Err(fault_json!(out_of_range, format!(
                "`{MICRO_TIMING_FIELD}` 越界: {number} 不在 {}..={}",
                -bound, bound
            ), "field": MICRO_TIMING_FIELD,
                "value": number,
                "min": -bound,
                "max": bound,));
    }
    Ok(Some(i16::try_from(number).unwrap_or(MICRO_TIMING_MAX_ABS)))
}

/// 曲线形状错误的统一出口：`INVALID_PARAMETER_RANGE` + `field` / `index`。
///
/// 所有形状错误都是"载荷不是 `[tick, cents]`"这一族（⛔ 不是量越界），
/// 与 `ADR-0012` D7 的契约码分组一致。与 `read_probability` / `read_ratchet` 的
/// 形状错误同口径：报文说清"哪个字段、第几项、收到了什么"，`data` 只放可寻址的
/// 坐标（⛔ 不发明一个新的 `reason` 词 —— 那会把 `fault_vocabulary` 的冻结面
/// 为一条普通形状错误扩一次）。
fn pitch_bend_shape_error(field: &str, index: usize, detail: String) -> Fault {
    fault_json!(invalid_param, detail, "field": field, "index": index,)
}

/// 读 `add.note.pitchBendCurve`（缺省 = `Vec::new()` = 无弯音）。
///
/// ⚠ 这是**可选**那一半：缺键 = 无弯音（`add` 的既有语义）。`setNotePitchShape` 的
/// **一个**弯音字段（`newPitchBendCurve`）是**必填**的，它走
/// [`read_required_pitch_bend_curve`] —— 两者共用同一个核心
/// [`read_pitch_bend_curve_value`]（⛔ 不写第二份解析器）。
fn read_pitch_bend_curve(object: &Map<String, Value>) -> Result<Vec<(u64, i16)>, Fault> {
    let value = some_or_return!(object.get(PITCH_BEND_CURVE_FIELD), Ok(Vec::new()));
    read_pitch_bend_curve_value(value, PITCH_BEND_CURVE_FIELD)
}

/// 读一个**必填**的弯音曲线字段（`field` 必须是 [`SET_NOTE_PITCH_SHAPE_FIELDS`] 的一员）。
///
/// ⚠ **缺键 ⛔ 不等于空数组**：本形态是整体替换（照 `setNoteExpression`）⇒ 每个值都
/// 必须被**显式陈述**。"无弯音"只有一种拼法 —— **空数组 `[]`**（模型的
/// `pitch_bend_curve` 是 `Vec`，⛔ 不是 `Option`）；`null` 在这里是**形状错误**，
/// 不是"清空"。
fn read_required_pitch_bend_curve(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Vec<(u64, i16)>, Fault> {
    let value = object.get(field).ok_or_else(|| {
        missing(
            field,
            "[[tick, cents], ...]（空数组 = 无弯音；⛔ 不收 null）",
        )
    })?;
    read_pitch_bend_curve_value(value, field)
}

/// 弯音曲线解析的**唯一**核心：结构 → tick 升序 → `cents` 闭区间。
///
/// 形状是 `[tick, cents]` 二元组数组；语义与边界照抄
/// `docs/adr/ADR-0012-pitch-bend-curve-contract.md`（模型
/// [`crate::domain::notes`] 的 `MidiNote::validate` 是权威）：
///
/// 1. **结构**：数组、每项恰好两个整数、`tick >= 0` —— 不满足 ⇒
///    `INVALID_PARAMETER_RANGE`，报文与 `data.index` 指向出错的项；
/// 2. **tick 严格升序**（D3）—— 重复或倒退 ⇒ `INVALID_PARAMETER_RANGE`；
/// 3. **`cents` ∈ ±1200**（D2）—— 越界 ⇒ `OUT_OF_RANGE`。
///
/// ⚠ 2 与 3 是**两遍**扫描，不是逐点一起判：模型先扫全部窗口再扫全部 `cents`
/// （`ADR-0012` D7），逐点判会让 `[[0, 99999], [0, 0]]` 在本层报 `cents`、在模型
/// 报"不升序"—— 同一份输入两层说法不同。这里的顺序是**模型顺序**。
///
/// ⚠ **不对点数设上界**（决定 + 理由，刻意写在这里）：
/// - 解析不在实时路径上（这里跑在工具调用的调用方线程，音频回调用的是模型里那份
///   `Vec`），所以一次 O(n) 扫描不会造成 xrun；
/// - 传输层已经对**整个请求体**设了 1 MiB 上限（`transport::http::MAX_REQUEST_BODY_BYTES`）
///   ⇒ 曲线点数天然被它携带的请求大小夹住；
/// - 模型 `MidiNote::pitch_bend_curve` 自己**没有**长度上界；在门面层发明一个音乐上
///   的数字（例如"最多 4096 点"）会拒绝一条模型认为合法、作者也可能真的要的密集曲线，
///   且与 `ops` 数组本身"没有条数上限"的既有口径不一致。
fn read_pitch_bend_curve_value(value: &Value, field: &str) -> Result<Vec<(u64, i16)>, Fault> {
    let pairs = some_or_return!(
        value.as_array(),
        Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 [tick, cents] 数组, 实际收到 {value}"), "field": field,)
        )
    );
    // 第一遍：结构。`tick` 用 `as_u64` ⇒ 负数/小数/字符串在这里就落成"不是非负整数"。
    let mut raw: Vec<(u64, i64)> = Vec::with_capacity(pairs.len());
    for (index, pair) in pairs.iter().enumerate() {
        let items = some_or_return!(
            pair.as_array(),
            Err(pitch_bend_shape_error(
                field,
                index,
                format!("`{field}[{index}]` 必须是 [tick, cents] 二元组, 实际收到 {pair}"),
            ))
        );
        if items.len() != 2 {
            return Err(pitch_bend_shape_error(
                field,
                index,
                format!(
                    "`{field}[{index}]` 必须恰好 2 个元素 [tick, cents], 实际 {} 个",
                    items.len()
                ),
            ));
        }
        let tick = some_or_return!(
            items[0].as_u64(),
            Err(pitch_bend_shape_error(
                field,
                index,
                format!(
                    "`{field}[{index}][0]` 的 tick 必须是非负整数, 实际收到 {}",
                    items[0]
                ),
            ))
        );
        let cents = some_or_return!(
            items[1].as_i64(),
            Err(pitch_bend_shape_error(
                field,
                index,
                format!(
                    "`{field}[{index}][1]` 的 cents 必须是整数, 实际收到 {}",
                    items[1]
                ),
            ))
        );
        raw.push((tick, cents));
    }
    // 第二遍：tick 严格升序（D3；顺序照抄模型 D7：升序先于 cents）。
    for index in 1..raw.len() {
        let (previous, _) = raw[index - 1];
        let (tick, _) = raw[index];
        if tick <= previous {
            return Err(fault_json!(invalid_param, format!(
                    "`{field}[{index}]` 的 tick 必须严格大于前一个 tick: {tick} 不大于 {previous}"
                ), "field": field,
                    "index": index,
                    "previousTick": previous,
                    "tick": tick,));
        }
    }
    // 第三遍：`cents` 闭区间 ±`PITCH_BEND_CENTS_MAX_ABS`（D2）。
    let bound = i64::from(PITCH_BEND_CENTS_MAX_ABS);
    let mut curve = Vec::with_capacity(raw.len());
    for (index, (tick, cents)) in raw.into_iter().enumerate() {
        if !(-bound..=bound).contains(&cents) {
            return Err(fault_json!(out_of_range, format!(
                    "`{field}[{index}][1]` 的 cents 越界: {cents} 不在 {}..={}",
                    -bound, bound
                ), "field": field,
                    "index": index,
                    "tick": tick,
                    "value": cents,
                    "min": -bound,
                    "max": bound,));
        }
        // 区间已判（±1200 必然落进 i16），这里的 `unwrap_or` 只是不 panic 的构造。
        curve.push((
            tick,
            i16::try_from(cents).unwrap_or(PITCH_BEND_CENTS_MAX_ABS),
        ));
    }
    Ok(curve)
}

/// 读一个**必填但可为 `null`** 的弯音音分（`null` = 删除该 tick 的点）。
///
/// 值域与 [`read_pitch_bend_curve_value`] 的 `cents` 那一遍**同一份**
/// （±`PITCH_BEND_CENTS_MAX_ABS`，`ADR-0012` D2）；⛔ 不写第二张值域表。
fn read_required_pitch_bend_cents(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<i16>, Fault> {
    let raw = object.get(field).ok_or_else(|| {
        missing(
            field,
            "整数音分或 null（null = 删除该 tick 的点；缺键 ⛔ 不等于 null）",
        )
    })?;
    if raw.is_null() {
        return Ok(None);
    }
    let cents = raw.as_i64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是整数音分, 实际收到 {raw}"), "field": field,
                "reason": "centsMustBeInteger",
                "received": raw,)
    })?;
    let bound = i64::from(PITCH_BEND_CENTS_MAX_ABS);
    if !(-bound..=bound).contains(&cents) {
        return Err(fault_json!(out_of_range, format!(
                "`{field}` 的 cents 越界: {cents} 不在 {}..={}",
                -bound, bound
            ), "field": field,
                "value": cents,
                "min": -bound,
                "max": bound,));
    }
    // 区间已判（±1200 必然落进 i16）⇒ 这里的构造不会失败。
    Ok(Some(
        i16::try_from(cents).unwrap_or(PITCH_BEND_CENTS_MAX_ABS),
    ))
}

/// 读可选的 `note.slide`（缺省 = `None` = 无滑音）。
///
/// ⚠ 这是**可选**那一半（`add` 的既有语义）。`setNotePitchShape` 的**一个**滑音字段
/// （`newSlide`）是**必填**的，它走 [`read_required_nullable_slide`]；两者共用同一个
/// 核心 [`read_slide_value`]（⛔ 不写第二份解析器）。
fn read_slide(object: &Map<String, Value>) -> Result<Option<SlideConfig>, Fault> {
    let value = some_or_return!(object.get(SLIDE_FIELD), Ok(None));
    read_slide_value(value, SLIDE_FIELD).map(Some)
}

/// 读一个**必填但可为 `null`** 的滑音字段（`null` = 清空 = 模型的 `None`）。
fn read_required_nullable_slide(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<SlideConfig>, Fault> {
    match object.get(field) {
        None => Err(missing(
            field,
            "滑音对象或 null（null = 清空 = 无滑音；缺键 ⛔ 不等于 null）",
        )),
        Some(Value::Null) => Ok(None),
        Some(value) => read_slide_value(value, field).map(Some),
    }
}

/// 滑音对象解析的**唯一**核心。
///
/// 形状：`{ "durationTicks": <非零 tick>, "targetPitch": <0..=127>, "curve": <规范名?> }`。
///
/// - `durationTicks` / `targetPitch` **必填**（决定 + 理由）：没有目标的滑音不是滑音，
///   没有时值也无从排程；缺键 ⛔ 不折算成模型默认（`SlideConfig::default()` 的
///   `target_pitch = 0` 是"由调用方随后覆盖"的占位值，不是作者选择）。
/// - `curve` 可选，缺省 `Linear`（模型 `CurveType::default`）。
/// - 未知键**响亮拒绝**并列出 [`SLIDE_FIELDS`]（与 `note` 顶层同一口径）。
/// - 值域照抄模型 `SlideConfig::validate`，且**检查顺序一致**：先 `targetPitch`、
///   后 `durationTicks`（`ADR-0012` D9 之下 `SlideConfig` 是唯一语义源）。
/// - `curve` 的拼写/别名判定**复用** `crate::domain::automation::parse_curve`
///   （名字表 `extension_pure::CURVE_NAMES`），⛔ 不复制第二套。
fn read_slide_value(value: &Value, field: &str) -> Result<SlideConfig, Fault> {
    let slide = some_or_return!(
        value.as_object(),
        Err(fault_json!(invalid_param, format!(
                "`{field}` 必须是对象 {{durationTicks, targetPitch, curve?}}, 实际收到 {value}"
            ), "field": field,
                "supportedSlideFields": SLIDE_FIELDS,))
    );
    if let Some(unknown) = slide
        .keys()
        .find(|key| !SLIDE_FIELDS.contains(&key.as_str()))
    {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 不接受字段 `{unknown}`（不是可选项缺失, 而是拼写/不支持）"), "field": format!("{field}.{unknown}"),
                "supportedSlideFields": SLIDE_FIELDS,
                "hint": "未知键不静默忽略: 去掉它, 或改用 supportedSlideFields 里的字段",),
        );
    }
    let target_raw = slide.get(SLIDE_TARGET_PITCH_FIELD).ok_or_else(|| {
        missing(
            &format!("{field}.{SLIDE_TARGET_PITCH_FIELD}"),
            "整数 MIDI 音高 0..=127（滑音没有目标就不是滑音）",
        )
    })?;
    let duration_raw = slide
        .get(SLIDE_DURATION_FIELD)
        .ok_or_else(|| missing(&format!("{field}.{SLIDE_DURATION_FIELD}"), "非零整数 tick"))?;
    let target = target_raw.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{field}.{SLIDE_TARGET_PITCH_FIELD}` 必须是整数, 实际收到 {target_raw}"
        ))
    })?;
    let duration = duration_raw.as_u64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{field}.{SLIDE_DURATION_FIELD}` 必须是非负整数 tick, 实际收到 {duration_raw}"
        ))
    })?;
    // 顺序照抄 `SlideConfig::validate`：先 targetPitch，再 durationTicks。
    if !(0..=i64::from(MIDI_PITCH_MAX)).contains(&target) {
        return Err(fault_json!(out_of_range, format!(
                "`{field}.{SLIDE_TARGET_PITCH_FIELD}` 越界: {target} 不在 0..={MIDI_PITCH_MAX}"
            ), "field": format!("{field}.{SLIDE_TARGET_PITCH_FIELD}"),
                "value": target,
                "min": 0,
                "max": MIDI_PITCH_MAX,));
    }
    if duration == 0 {
        return Err(
            fault_json!(out_of_range, format!("`{field}.{SLIDE_DURATION_FIELD}` 越界: 0 不在 1..=u64::MAX"), "field": format!("{field}.{SLIDE_DURATION_FIELD}"),
                "value": 0,
                "min": 1,),
        );
    }
    let curve = super::automation::parse_curve(slide.get(SLIDE_CURVE_FIELD), field)?;
    Ok(SlideConfig {
        duration_ticks: duration,
        // 区间已判（0..=127），`unwrap_or` 只是不 panic 的构造。
        target_pitch: u8::try_from(target).unwrap_or(MIDI_PITCH_MAX),
        curve,
    })
}

/// 读可选的 `note.probability`（缺省 = `None` = 必然触发）。
///
/// 取值的**权威**判定在模型层（[`MidiNote::validate`] 的 `0.0..=1.0` 与有限性）；
/// 这里额外拦一次同类区间，好让越界带上 `field` / `value` / `min` / `max` 的 `data`
/// 载荷（与 `pitch` / `velocity` 的既有口径一致），并把"不是数字"这类 JSON 形状
/// 错误与区间错误分成两个契约码。
fn read_probability(object: &Map<String, Value>) -> Result<Option<f32>, Fault> {
    let value = some_or_return!(object.get(PROBABILITY_FIELD), Ok(None));
    let raw = value.as_f64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PROBABILITY_FIELD}` 必须是数字, 实际收到 {value}"
        ))
    })?;
    if raw.is_nan() || raw < f64::from(PROBABILITY_MIN) || raw > f64::from(PROBABILITY_MAX) {
        return Err(Fault::out_of_range(
            // `{:?}` 对 f32 打印 `0.0` / `1.0`（Display 会打印 `0` / `1`）⇒ 报文逐字不变。
            format!(
                "`{PROBABILITY_FIELD}` 越界: {raw} 不在 {PROBABILITY_MIN:?}..={PROBABILITY_MAX:?}"
            ),
            serde_json::json!({
                "field": PROBABILITY_FIELD,
                "value": raw,
                "min": PROBABILITY_MIN,
                "max": PROBABILITY_MAX,
            }),
        ));
    }
    // `MidiNote::probability` 的类型就是 `f32`，所以这一步的 f64 → f32 舍入是**模型
    // 类型本身**要求的（不是本层多加的一次精度损失）：JSON 数字先按 f64 读出、判完区间
    // 再落到 f32，舍入是 IEEE 最近偶数（确定性），存进工程的就是判定用的那个值。
    #[allow(clippy::cast_possible_truncation)]
    Ok(Some(raw as f32))
}

/// 把"整片段"形态的 `NoteOp` 在**当前投影**上展开成音符级条目。
///
/// 返回 `None` = 该 op 不是展开形态（走主 match 臂）；`Some(vec)` 就是
/// `queue.splice` 要原位替换进去的展开批 —— 空 `Vec` 也合法
/// （空片段 ⇒ `appliedOps: 0`，与 `transposeClip` 同口径）。
///
/// ⭐ 展开只做"点名哪些音符"这一件事：越界报文、撤销载荷、投影推进全部复用
/// 各音符级 `NoteOp` 的编译臂 —— ⛔ 第二份语义。
///
/// # Errors
/// - 目标片段不是 MIDI / 不在池里 → `CLIP_NOT_FOUND`（与循环头那道 MIDI 门
///   逐字同一的报文）；
/// - `invertClip` 镜像后音高越出 `0..=127` → `OUT_OF_RANGE`（点名轴与音高）。
fn expand_clip_level_op(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    op: &NoteOp,
) -> Result<Option<Vec<NoteOp>>, Fault> {
    // ⭐ T-FIX-831：批量加音形态（`addChord` / `addNotes`）**自带**音符，不读片段的
    // 音符集合 ⇒ 在"要不要查池"那道门之前就展开成 per-note 的 `add`；越界报文、
    // 撤销载荷、投影推进全部复用 `add` 臂 —— ⛔ 第二份语义。
    if let NoteOp::AddChord { notes } | NoteOp::AddNotes { notes } = op {
        return Ok(Some(
            notes
                .iter()
                .map(|note| NoteOp::Add {
                    note: Box::new(note.clone()),
                })
                .collect(),
        ));
    }
    // 先判"是不是展开形态"，再取音符集合：非展开形态连池都不查。
    let needs_notes = matches!(
        op,
        NoteOp::TransposeClip { .. }
            | NoteOp::QuantizeClip { .. }
            | NoteOp::InvertClip { .. }
            | NoteOp::RetrogradeClip
            | NoteOp::HumanizeClip { .. }
            | NoteOp::VelocityShapeClip { .. }
            | NoteOp::ChordStaggerClip { .. }
    );
    if !needs_notes {
        return Ok(None);
    }
    let notes = project
        .clip_pool
        .get(clip_id)
        .and_then(|clip| clip.content.notes())
        .ok_or_else(|| {
            // 与循环头那道 MIDI 门**逐字同一**的报文（那里已经拦过一遍；
            // 这里是为了⛔ 不 unwrap 一个 `Option`，⛔ 不是第二条口径）。
            Fault::clip_not_found_msg(format!("片段 {clip_id} 不是 MIDI 片段, 没有音符集合"))
        })?;
    // `BTreeMap` 的键序 = 身份序 ⇒ 展开顺序跨进程确定（红线 4）。
    let expanded: Vec<NoteOp> = match op {
        NoteOp::TransposeClip { delta_pitch } => notes
            .keys()
            .map(|note_id| NoteOp::Move {
                note_id: *note_id,
                delta_tick: 0,
                delta_pitch: *delta_pitch,
            })
            .collect(),
        NoteOp::QuantizeClip {
            grid_ticks,
            strength_permille,
        } => {
            // T-FIX-675：起点吸附与微时值缩放同一强度口径 —— 每颗音符先算吸附起点，
            // 再算缩放后的微时值；同一颗音符的两条 op 顺序固定是 `SetTiming` 在前、
            // `SetNoteExpression` 在后，与宿主 `quantize_clip_ops_for` 的产物逐条一致。
            // 微时值只在缩放后变了时才产 op（已在格上但带微时值的音符只产这一条）。
            let mut expanded = Vec::new();
            for (note_id, note) in notes.iter() {
                let snapped = quantize_tick(note.start_tick, *grid_ticks, *strength_permille);
                // 已在格上的音符不产生 op —— 空动只涨日志不涨音乐。
                if snapped != note.start_tick {
                    expanded.push(NoteOp::SetTiming {
                        note_id: *note_id,
                        start_tick: snapped,
                        duration_ticks: note.duration_ticks,
                    });
                }
                let scaled = quantize_micro_timing(note.micro_timing_ticks, *strength_permille);
                if scaled != note.micro_timing_ticks {
                    expanded.push(NoteOp::SetNoteExpression {
                        note_id: *note_id,
                        new_probability: note.probability,
                        new_ratchet: note.ratchet,
                        new_micro_timing_ticks: scaled,
                    });
                }
            }
            expanded
        }
        NoteOp::InvertClip { axis_pitch } => {
            let axis = match axis_pitch {
                Some(axis) => *axis,
                None => {
                    // 缺省轴 = 片段音域中点（min+max)/2 —— 镜像后音域形状不变、
                    // 只在区内翻转，天然不越界。
                    let (mut lo, mut hi) = (u8::MAX, 0u8);
                    for note in notes.values() {
                        lo = lo.min(note.pitch);
                        hi = hi.max(note.pitch);
                    }
                    lo.saturating_add(hi) / 2
                }
            };
            let mut pairs = Vec::with_capacity(notes.len() * 2);
            for (note_id, note) in notes {
                // `Op::MoveNote` 的 `delta_pitch` 是 `i8`，倒影差值 ±254 装不下 ⇒
                // 展开成 delete+add 对（克隆 `MidiNote` 只改 `pitch`）。
                let mirrored = 2 * i16::from(axis) - i16::from(note.pitch);
                if !(0..=i16::from(MIDI_PITCH_MAX)).contains(&mirrored) {
                    return Err(fault_json!(out_of_range, format!(
                            "倒影后音高越界: axis={axis} 把 {} 映到 {mirrored} (不在 0..={MIDI_PITCH_MAX})",
                            note.pitch
                        ), "noteId": note_id.to_canonical_string(),
                            "pitch": note.pitch,
                            "axisPitch": axis,
                            "mirroredPitch": mirrored,));
                }
                pairs.push(NoteOp::Delete {
                    note_id: *note_id,
                    clip_id: None,
                });
                let mut note = note.clone();
                note.pitch = mirrored as u8;
                pairs.push(NoteOp::Add {
                    note: Box::new(note),
                });
            }
            pairs
        }
        NoteOp::RetrogradeClip => {
            // 逆行镜像轴 = 片段占用区间的两端：`new_start = span_end − (start + dur)`
            // 让最早开始的音符变成最后结束（区间内整体翻转，时值不变）。
            let span_start = notes.values().map(|note| note.start_tick).min();
            let span_end = notes
                .values()
                .map(|note| note.start_tick + note.duration_ticks)
                .max();
            match (span_start, span_end) {
                (Some(lo), Some(hi)) => notes
                    .iter()
                    .map(|(note_id, note)| NoteOp::SetTiming {
                        note_id: *note_id,
                        // lo + (hi − (start + dur))：等价于把 [start,end) 映到
                        // [lo + hi − end, lo + hi − start)。
                        start_tick: lo + hi - note.start_tick - note.duration_ticks,
                        duration_ticks: note.duration_ticks,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        }
        NoteOp::HumanizeClip {
            seed,
            time_jitter_ticks,
            velocity_jitter,
            model,
            timing_std_ticks,
            velocity_std,
            ar_alpha_permille,
            hmm_stay_permille,
            hurst_permille,
            fgn_weight_permille,
        } => {
            // 有效种子按轨派生（Wang 2026-11-11 定）：同（seed，轨）同抖动，
            // 不同轨即使音符相同、seed 相同，抖动序列也不同。
            // ⚠ 旧均匀路径的抖动值因此改变（金向量按测试自带机制重钉）；
            // op 契约（字段名、缺省值、校验）不变，只有派生出的值变。
            let effective_seed = humanize::derive_track_seed(*seed, track_id);
            let mut pairs = Vec::with_capacity(notes.len() * 2);
            let push_pair = |pairs: &mut Vec<NoteOp>,
                             note_id: &EntityId,
                             note: &MidiNote,
                             micro: i16,
                             velocity: u8| {
                pairs.push(NoteOp::SetNoteExpression {
                    note_id: *note_id,
                    new_probability: note.probability,
                    new_ratchet: note.ratchet,
                    new_micro_timing_ticks: Some(micro),
                });
                pairs.push(NoteOp::Velocity {
                    note_id: *note_id,
                    velocity,
                });
            };
            match model {
                HumanizeModel::Uniform => {
                    for (index, (note_id, note)) in notes.iter().enumerate() {
                        // 确定性抖动：splitmix64(effective_seed ⊕ index ⊕ 通道) —— 同
                        // （`seed`，轨）永远给出同一份"手感"，跨进程/重放稳定（红线 4）。
                        // 迭代序与映射与旧版逐位一致（BTreeMap 序），只换种子。
                        let jitter = |channel: u64| -> i64 {
                            let mut x = effective_seed
                                .wrapping_add(0x9E37_79B9_7F4A_7C15)
                                .wrapping_add((index as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
                                .wrapping_add(channel.wrapping_mul(0x94D0_49BB_1331_11EB));
                            x ^= x >> 30;
                            x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                            x ^= x >> 27;
                            x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
                            x ^= x >> 31;
                            // 把高 33 位压成有偏的 ±区间：[0, 2n] − n。
                            (x >> 33) as i64
                        };
                        let micro = if *time_jitter_ticks == 0 {
                            note.micro_timing_ticks.unwrap_or(0)
                        } else {
                            let span = (*time_jitter_ticks)
                                .min(u64::try_from(MICRO_TIMING_MAX_ABS).unwrap_or(240));
                            let jitter = (jitter(0) % (2 * span as i64 + 1)) - span as i64;
                            let base = i64::from(note.micro_timing_ticks.unwrap_or(0));
                            (base + jitter).clamp(
                                -i64::from(MICRO_TIMING_MAX_ABS),
                                i64::from(MICRO_TIMING_MAX_ABS),
                            ) as i16
                        };
                        let velocity = if *velocity_jitter == 0 {
                            note.velocity
                        } else {
                            let span = i64::from(*velocity_jitter);
                            let jitter = (jitter(1) % (2 * span + 1)) - span;
                            (i64::from(note.velocity) + jitter)
                                .clamp(1, i64::from(MIDI_VELOCITY_MAX))
                                as u8
                        };
                        push_pair(&mut pairs, note_id, note, micro, velocity);
                    }
                }
                HumanizeModel::Structured => {
                    // AR 按 tick 顺序生成：BTreeMap 序是身份序、不是时序，
                    // 先按 (start_tick, pitch, 身份) 稳定排序。
                    let mut ordered: Vec<(&EntityId, &MidiNote)> = notes.iter().collect();
                    ordered.sort_by(|left, right| {
                        left.1
                            .start_tick
                            .cmp(&right.1.start_tick)
                            .then(left.1.pitch.cmp(&right.1.pitch))
                            .then(left.0.cmp(right.0))
                    });
                    let params = StructuredParams::resolve(
                        *time_jitter_ticks,
                        *velocity_jitter,
                        *timing_std_ticks,
                        *velocity_std,
                        *ar_alpha_permille,
                        humanize::LayerParams::resolve(
                            *hmm_stay_permille,
                            *hurst_permille,
                            *fgn_weight_permille,
                        ),
                    );
                    let deviations = humanize::structured_deviations(
                        effective_seed,
                        ordered.len(),
                        *time_jitter_ticks,
                        *velocity_jitter,
                        &params,
                    );
                    for (index, (note_id, note)) in ordered.iter().enumerate() {
                        let micro = if *time_jitter_ticks == 0 {
                            note.micro_timing_ticks.unwrap_or(0)
                        } else {
                            let base = i64::from(note.micro_timing_ticks.unwrap_or(0));
                            (base + deviations.timing[index]).clamp(
                                -i64::from(MICRO_TIMING_MAX_ABS),
                                i64::from(MICRO_TIMING_MAX_ABS),
                            ) as i16
                        };
                        let velocity = if *velocity_jitter == 0 {
                            note.velocity
                        } else {
                            (i64::from(note.velocity) + deviations.velocity[index])
                                .clamp(1, i64::from(MIDI_VELOCITY_MAX))
                                as u8
                        };
                        push_pair(&mut pairs, note_id, note, micro, velocity);
                    }
                }
            }
            pairs
        }
        NoteOp::VelocityShapeClip {
            seed,
            comfort_min,
            comfort_max,
            accent_min,
            ghost_min,
            ghost_max,
            strength_permille,
            jitter,
        } => {
            // 有效种子按轨派生（与 `humanizeClip` 同一条：同（seed，轨）同塑形）。
            let effective_seed = humanize::derive_track_seed(*seed, track_id);
            // 纯计算要求 (start_tick, pitch, 身份) 序：BTreeMap 序是身份序，
            // 先排（与结构化人性化臂同一段排序）。
            let mut ordered: Vec<(&EntityId, &MidiNote)> = notes.iter().collect();
            ordered.sort_by(|left, right| {
                left.1
                    .start_tick
                    .cmp(&right.1.start_tick)
                    .then(left.1.pitch.cmp(&right.1.pitch))
                    .then(left.0.cmp(right.0))
            });
            let params = VelocityShapeParams {
                comfort_min: *comfort_min,
                comfort_max: *comfort_max,
                accent_min: *accent_min,
                ghost_min: *ghost_min,
                ghost_max: *ghost_max,
                strength_permille: *strength_permille,
                jitter: *jitter,
            };
            let refs: Vec<&MidiNote> = ordered.iter().map(|(_, note)| *note).collect();
            let shaped = shape_velocities(&refs, effective_seed, &params);
            // 力度不变的音符不产 op —— 空动只涨日志不涨音乐（与 `quantizeClip` 同口径）。
            ordered
                .iter()
                .zip(shaped.iter())
                .filter(|((_, note), new_velocity)| **new_velocity != note.velocity)
                .map(|((note_id, _), new_velocity)| NoteOp::Velocity {
                    note_id: **note_id,
                    velocity: *new_velocity,
                })
                .collect()
        }
        NoteOp::ChordStaggerClip {
            seed,
            stagger_ticks,
            direction,
            jitter_ticks,
        } => {
            // 有效种子按轨派生（与 `humanizeClip` 同一条）。
            let effective_seed = humanize::derive_track_seed(*seed, track_id);
            let mut ordered: Vec<(&EntityId, &MidiNote)> = notes.iter().collect();
            ordered.sort_by(|left, right| {
                left.1
                    .start_tick
                    .cmp(&right.1.start_tick)
                    .then(left.1.pitch.cmp(&right.1.pitch))
                    .then(left.0.cmp(right.0))
            });
            let params = ChordStaggerParams {
                stagger_ticks: *stagger_ticks,
                direction: *direction,
                jitter_ticks: *jitter_ticks,
            };
            let refs: Vec<&MidiNote> = ordered.iter().map(|(_, note)| *note).collect();
            let micros = stagger_micro_offsets(&refs, effective_seed, &params);
            // 微时值不变的音符（单音组、和弦首音）不产 op。
            ordered
                .iter()
                .zip(micros.iter())
                .filter(|((_, note), new_micro)| {
                    **new_micro != note.micro_timing_ticks.unwrap_or(0)
                })
                .map(|((note_id, note), new_micro)| NoteOp::SetNoteExpression {
                    note_id: **note_id,
                    new_probability: note.probability,
                    new_ratchet: note.ratchet,
                    new_micro_timing_ticks: Some(*new_micro),
                })
                .collect()
        }
        _ => return Ok(None),
    };
    Ok(Some(expanded))
}

/// 把解析过的操作编译成 [`Op`]（**读文档**补齐撤销载荷，但绝不改文档）。
///
/// `Delete` / `Move` / `Velocity` 需要当前音符状态：`DeleteNote` 自带
/// `previous_note`，`MoveNote` 与 `ModifyNoteVelocity` 的前置条件会核对
/// "音符此刻确实存在且内容一致"。
///
/// `SetParam` 是**音轨级**的：目标缺省由 `track_id` 给出、`ops[].trackId` 可逐条覆盖，
/// `old_val` 从当前文档读（[`AutomationTarget::static_value`]，与 `yeban_edit_automation`
/// 的 `staticValue` 读数同一个入口），因此模型的 `OpStateMismatch` 前置条件天然成立。
///
/// [`NoteOp::SetTrackFlag`] 同样是**音轨级**的（同一套 `ops[].trackId` 覆盖 + 顶层回退）：
/// `old_mute` / `old_solo` 由 [`TrackFlag::read`] 从当前文档读
/// （模型 `apply` 的前置条件读的是同一个字段）。
///
/// [`NoteOp::RemovePoint`] 也是**音轨级**的：目标是一条泳道上的**一个点**；
/// `tick` 寻址在**文档**上解析（恰好一个落在该 tick 的点），`pointId` 寻址用模型身份；
/// `previous_point` 从当前文档读（模型 `RemoveAutomationPoint` 的前置条件读的是同一个字段）。
///
/// 三个**路由级**形态都自带寻址（与 `track_id` / `clip_id` 无关）：
/// [`NoteOp::SetRoutingGain`] 与 [`NoteOp::DisconnectRouting`] 从当前文档读**边**的现值
/// （`old_gain_db` / `previous_edge`），[`NoteOp::RemoveRoutingNode`] 的载荷是空的
/// —— 它只查"节点在 `nodes` 里"与"不是主总线"两条（见该分支的注释）。
///
/// **段落级**形态 [`NoteOp::RemoveSection`] 同样自带寻址（`sectionId`，与
/// `track_id` / `clip_id` 无关）：它从当前文档读**整条**段落当撤销载荷
/// （`previous_section`），并且**先**查"段落真的在 `project.sections` 里"
/// —— 那一条模型也会报（`SectionNotFound`），但那条路径只在提案模拟里跑。
///
/// **场景级**形态 [`NoteOp::RemoveScene`] 与它同形：自带寻址（`sceneId`），
/// 从当前文档读**整条**场景当撤销载荷（`previous_scene`），并且**先**查"场景真的在
/// `project.scenes` 里"（模型报的是 `SceneNotFound`，同样只在提案模拟那一步跑）。
///
/// ⭐ 第五份报告 A-3：一次 `setParam`（`DeviceParam` 泳道）在编译期命中的参数回显。
///
/// 名字与下标都来自编译期那一次解析（[`resolve_set_param_device`]，与
/// `yeban_edit_automation` 共用 [`super::automation::resolve_device_param_address`]），
/// ⛔ 不在响应层重算 —— 回执说的就是编译时真正落盘的那个参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamEcho {
    /// 目标音轨（逐条 `ops[].trackId` 优先于顶层 `trackId`，与编译口径一致）。
    pub track_id: EntityId,
    /// 设备槽位下标。
    pub slot_index: usize,
    /// 命中的参数下标（解析后）。
    pub param_index: usize,
    /// 命中的参数**规范名**（设备定义里存的原文；与母带回执
    /// `data.automation[].resolvedParamName` 同名同义）。
    pub resolved_param_name: String,
}

impl ParamEcho {
    /// 进响应的 JSON 形状（`data.resolvedParams[]` 的一个元素）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "trackId": self.track_id.to_canonical_string(),
            "slotIndex": self.slot_index,
            "paramIndex": self.param_index,
            "resolvedParamName": self.resolved_param_name,
        })
    }
}

/// `clipPlacementNotFound` 的 hint：点明摆放身份取 `tracks[].clips` 里各摆放对象
/// 的 `id`（又名 `placement_id`），不是材质 `clip_id`。
///
/// 传入的身份若恰好是该轨上某摆放的材质 `clip_id`，再点出同对象在该轨上的摆放身份
/// （确定性查得才给，不猜：只查**本轨**的摆放，别的轨不认；一材多摆时全列）。
/// 候选只写进 hint 文案，不加新的 data 键 ⇒ `fault_vocabulary` 的 reason 面摘要不动。
fn clip_placement_not_found_hint(track: &TrackV3, placement_id: &EntityId) -> String {
    const BASE: &str = "摆放身份是 `yeban_query_project` 的 `tracks[].clips` 里各摆放对象的 `id`（又名 `placement_id`），不是材质 `clip_id`";
    let matched: Vec<String> = track
        .clips
        .values()
        .filter(|placement| placement.clip_id == *placement_id)
        .map(|placement| placement.id.to_canonical_string())
        .collect();
    if matched.is_empty() {
        BASE.to_owned()
    } else {
        format!(
            "{BASE}；传入的 `{}` 是材质 `clip_id`，同对象在该轨上的摆放身份：{}",
            placement_id.to_canonical_string(),
            matched.join("、")
        )
    }
}

/// [`compile`] 的带回显变体（第五份报告 A-3）：除编译出的 `Op` 外，还按出现顺序
/// 返回每条 `setParam`（`DeviceParam`）命中的参数回显（[`ParamEcho`]）。
///
/// # Errors
///
/// 与 [`compile`] 相同。
pub fn compile_with_param_echoes(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Result<(Vec<Op>, Vec<ParamEcho>), Fault> {
    let mut echoes = Vec::new();
    let compiled = compile_inner(project, track_id, clip_id, ops, Some(&mut echoes), None)?;
    Ok((compiled, echoes))
}

/// 同 [`compile_with_param_echoes`]，并携带“当前活跃历史已删除音符”集合。
///
/// T-FIX-957：第二次删同一个 `noteId` 时，查找失败若命中该集合 ⇒
/// `CONFLICT`/`noteAlreadyDeleted`，与“从未存在”的 `ENTITY_NOT_FOUND` 分开。
pub fn compile_with_param_echoes_and_deleted(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    deleted_notes: &BTreeSet<(EntityId, EntityId)>,
) -> Result<(Vec<Op>, Vec<ParamEcho>), Fault> {
    let mut echoes = Vec::new();
    let compiled = compile_inner(
        project,
        track_id,
        clip_id,
        ops,
        Some(&mut echoes),
        Some(deleted_notes),
    )?;
    Ok((compiled, echoes))
}

/// 把一批 [`NoteOp`] 编译成模型 `Op`（错误表见 [`compile_inner`]）。
///
/// 需要 `setParam` 命中回显的调用方走 [`compile_with_param_echoes`]。
///
/// # Errors
///
/// 与 [`compile_inner`] 相同。
pub fn compile(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Result<Vec<Op>, Fault> {
    compile_inner(project, track_id, clip_id, ops, None, None)
}

fn require_track<'a>(
    project: &'a YebanProjectV1,
    track_id: impl std::borrow::Borrow<EntityId>,
    reason: &'static str,
    detail: &str,
) -> Result<&'a yeban_model::TrackV3, Fault> {
    let track_id = *track_id.borrow();
    project.track(&track_id).map_err(|_| {
        fault_json!(entity_not_found, format!("工程里没有身份 {track_id} 的音轨, {detail}"), "trackId": track_id.to_canonical_string(),
                "reason": reason,
                "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",)
    })
}

/// `compile` 的实现本体（错误表见此）。
///
/// # Errors
///
/// - 音轨不存在 → `TRACK_NOT_FOUND`；
/// - 片段不存在 → `CLIP_NOT_FOUND`；**有音符操作**且片段不是 MIDI → `CLIP_NOT_FOUND`
///   （纯 `setParam` / 纯开关 / 纯路由 / 纯段落 / 纯场景调用不要求片段是 MIDI：
///   它们不读片段内容）；
/// - 音符不存在 → `ENTITY_NOT_FOUND`；自动化泳道或点不存在 → `ENTITY_NOT_FOUND`；
///   路由边或路由节点不存在 → `ENTITY_NOT_FOUND`（`routingEdgeNotFound` /
///   `routingNodeNotFound`）；曲式段落不存在 → `ENTITY_NOT_FOUND`（`sectionNotFound`）；
///   场景不存在 → `ENTITY_NOT_FOUND`（`sceneNotFound`）；
///   ⭐ G7（`ADR-0025`）：这些**预检**读的是**批内逐条投影**后的文档 ——
///   同批更早的 op 建的节点 / 轨 / 边算"已存在"，`addRoutingNode → connectRouting`
///   一批即可；顺序不对仍按本表响亮拒绝。
/// - 目标是主总线（`removeRoutingNode`）→ `CONFLICT`（`masterBusNodeCannotBeRemoved`）；
/// - 模型层校验失败 → [`super::error::code_for_model`] 给出的契约码。
fn compile_inner(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    mut param_echoes: Option<&mut Vec<ParamEcho>>,
    deleted_notes: Option<&BTreeSet<(EntityId, EntityId)>>,
) -> Result<Vec<Op>, Fault> {
    // 音轨实体级形态（`removeTrack`）自带寻址，而且一个音符都不读：它不需要顶层
    // `trackId` / `clipId`（那两个是"目标片段所在的音轨"的寻址）。判据
    // `remove_track_does_not_need_midi_and_ignores_the_envelope` 钉住这条。
    // 空批不算"全是"（`parse_ops` 本来就挡空数组）。
    // 寻址自带的形态（`removeTrack`、**逐条给了** `trackId` 的两个设备形态、
    // `addTrack`，以及**逐条给了** `trackId` 的 `setParam` / `setTrackMute` /
    // `setTrackSolo` / `setTrackName` / `setTrackColor`）不读工具顶层的 `trackId` / `clipId`：它们的寻址在操作对象
    // 自己身上。设备形态**省略** `ops[].trackId` 时（T-FIX-652）本判据为假 ⇒
    // 顶层 `trackId` 被当作回退值读。判据
    // `remove_track_does_not_need_midi_and_ignores_the_envelope` 与
    // `device_ops_do_not_need_the_envelope_ids_or_midi` 钉住这条。
    // ⚠ 那三个音轨属性形态与两个设备形态**没给** `trackId` 时本判据为假 ⇒
    // 顶层 `trackId` 照旧被查、照旧是唯一目标（旧调用逐字节不变）。
    // 空批不算"全是"（`parse_ops` 本来就挡空数组）。
    let self_addressed_only = NoteOp::all_ops_address_their_own_track(ops);
    // ⭐ `#177` 坑④：片段池查找**只**在批里真的有形态读顶层 `clipId` 时发生。
    // 这正是"`clipId` 按 `ops[].kind` 条件必需"在编译层的另一半：不读它的形态
    // （`addTrack` / 路由级 / 段落级 / 场景级 / 资产级 / 文档级 / 音轨属性级）拿到的是
    // 占位身份 ⇒ 这里**不查池**，因此"省略 `clipId`"不会变成 `CLIP_NOT_FOUND`。
    // ⚠ 调用方（`domain::plan_edit_notes`）用**同一个**谓词决定要不要响亮拒绝缺参，
    // 因此"谁需要它"只有一份真相。
    let reads_clip = NoteOp::envelope_clip_required(ops);
    // T-FIX-1151：池级 `removeClip` 只读顶层 `clipId` 与片段池；调用方没有轨可借时
    // 传占位轨身份，这里不查音轨。片段池查找仍照旧（`reads_clip` 为真）。
    let pool_only_remove = matches!(ops, [NoteOp::RemoveClip]) && track_id == &EntityId::default();
    let track = if self_addressed_only || pool_only_remove {
        None
    } else {
        Some(
            project
                .track(track_id)
                .map_err(|error| from_model("音轨查找", &error))?,
        )
    };
    let entry = if self_addressed_only || !reads_clip {
        None
    } else {
        Some(
            project
                .clip_pool
                .get(clip_id)
                .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?,
        )
    };
    // "必须是 MIDI 片段"这条断言只在**真的有音符操作**时成立：`setParam` 一个音符都不读。
    // 五个音符形态的调用因此逐字节等于旧行为（它们总是走到这条断言）。
    // ⚠ `#177` 之后 `entry` 只在读 `clipId` 的批里是 `Some`，而五个音符形态是它的
    // 子集 ⇒ 这条断言的可达集合逐条不变（`removeClip` 不读音符，故不受影响）。
    // ⭐ `#179` 把 `is_note_level` 收窄到**恰好**这四个（见 `NOTE_LEVEL_KINDS`）：
    // 六个属性级形态（名字 / 旁通 / 静音 / 颜色 / 时长）与 `setTrackName` 不再被算作
    // 音符级 —— 它们在 `#177` 之后本来就走不到这里（`entry == None`），本票只是让
    // 谓词与语义对齐（判据 `note_level_is_exactly_the_four_note_forms` 钉住）。
    if ops.iter().any(NoteOp::is_note_level)
        && entry.is_some_and(|entry| entry.content.notes().is_none())
    {
        return Err(Fault::clip_not_found_msg(format!(
            "片段 {clip_id} 不是 MIDI 片段, 没有音符集合"
        )));
    }

    let mut compiled = Vec::with_capacity(ops.len());
    // ⭐ G7（审计 2026-10-27）：**批内投影**。此前各分支一律按**批前**文档校验，
    // 同批新建的节点 / 轨 / 边对后面的 op 不可见 ⇒ `addTrack + addRoutingNode +
    // connectRouting` 三联被 `routingNodeNotFound` 挡下，白白多一轮提案
    // （而 `propose_draft` 的 `Op::Batch` 模拟**本来就支持**顺序施加）。
    // 现在 match 臂读的是这份逐条投影的克隆：每条编译出的 `Op` 立刻最佳努力
    // 施加到克隆上（见循环末尾），后面的 op 因此能看见前面 op 造出的实体，
    // 撤销载荷也取自**该条在序列中的当时值**（与合并期重放同一口径）。
    // ⚠ 施加失败（顺序不对 / 前置不满足）**不在这里报错**：预检只是提前给
    // `reason` + `hint` 的友好层，真判据仍由 `propose_draft` 的模拟按原口径报。
    let mut project = project.clone();
    // ⭐ `ADR-0034` D1：`transposeClip` 是**寻址粒度**形态（整片段），模型层没有对应的
    // 新 `Op` ⇒ 在**本批的当前投影**上就地展开成 N 条 `move`。展开只做"点名哪些音符"
    // 这一件事，越界报文、撤销载荷、投影推进全部复用 `move` 臂 —— ⛔ 第二份语义。
    // 因此循环⛔ 不能是 `for op in ops`：展开出来的条目必须**在原位置**接着被编译，
    // 同批里"先 `add` 再 `transposeClip`"才转得到刚建的那个音（在投影上展开 ⇒ 天然成立）。
    let mut queue: Vec<NoteOp> = ops.to_vec();
    // T-FIX-957：同批里第二次删同一个音符也要可区分（不依赖已提交历史）。
    let mut batch_deleted: BTreeSet<(EntityId, EntityId)> = BTreeSet::new();
    // ⭐ 同批 `addTrack` 自动接线的节点身份：后续 `addRoutingNode` 撞
    // `routingNodeAlreadyExists` 时用它把 hint 指向“去掉重复 op”，而不是只让
    // 调用方猜。只记录本次 `addTrack` 真的自动补了节点的情形；节点原本就在图里
    // 或没有主总线而不接线时不算。
    let mut auto_wired_add_track_nodes: Vec<EntityId> = Vec::new();
    let mut index = 0usize;
    while index < queue.len() {
        // ⚠ 先把增量**抄出来**再去改 `queue`：`if let ... = queue[index]` 会在整个
        // `if let` 体上保留对 `queue` 的借用，下面的 `splice`（可变借用）因此编译不过。
        // 所有"整片段"形态（`transposeClip` / `quantizeClip` / `invertClip` /
        // `retrogradeClip` / `humanizeClip` / `velocityShapeClip` /
        // `chordStaggerClip`）与批量加音形态（`addChord` / `addNotes`）共用这一条
        // 展开通道：[`expand_clip_level_op`] 在**当前投影**上把形态换成音符级条目。
        if let Some(expanded) = expand_clip_level_op(&project, track_id, clip_id, &queue[index])? {
            let _ = queue.splice(index..index + 1, expanded);
            // ⛔ 不推进下标：下一次迭代编译的就是刚展开的**第一条** `move`。
            continue;
        }
        let op = &queue[index];
        let compiled_op = match op {
            NoteOp::Add { note } => Op::AddNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note: (**note).clone(),
            },
            NoteOp::Delete {
                note_id,
                clip_id: op_clip_id,
            } => {
                // ⭐ 第五份报告 B-4：目标片段 = 操作自带（优先）或顶层缺省。
                let target_clip = op_clip_id.unwrap_or(*clip_id);
                let previous_note = match project.note(&target_clip, note_id) {
                    Ok(note) => note.clone(),
                    Err(yeban_model::ModelError::NoteNotFound { .. })
                        if batch_deleted.contains(&(target_clip, *note_id))
                            || deleted_notes.is_some_and(|deleted| {
                                deleted.contains(&(target_clip, *note_id))
                            }) =>
                    {
                        return Err(
                            fault_json!(conflict, format!("音符 {note_id} 已在当前活跃历史中被删除，不能重复删除"), "reason": "noteAlreadyDeleted",
                                "alreadyDeleted": true,
                                "stateChanged": false,
                                "noteId": note_id.to_canonical_string(),
                                "clipId": target_clip.to_canonical_string(),
                                "trackId": track_id.to_canonical_string(),
                                "nextStep": {
                                    "tool": "yeban_undo",
                                    "action": "若要恢复该音符，调用 yeban_undo 撤销最近一次编辑（仅当这次删除就是最近一步时直接恢复）；其后还有编辑时先确认再撤销",
                                },),
                        );
                    }
                    Err(error) => return Err(from_model("音符查找", &error)),
                };
                let _ = batch_deleted.insert((target_clip, *note_id));
                Op::DeleteNote {
                    track_id: *track_id,
                    clip_id: target_clip,
                    note_id: *note_id,
                    previous_note,
                }
            }
            NoteOp::Move {
                note_id,
                delta_tick,
                delta_pitch,
            } => {
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                // 音域与时间轴越界在**这里**就报 OUT_OF_RANGE（§7.2 给本工具声明的码），
                // 而不是让模型层的 OpStateMismatch 冒泡成 CONFLICT。
                let shifted_pitch = i16::from(current.pitch) + i16::from(*delta_pitch);
                if !(0..=i16::from(MIDI_PITCH_MAX)).contains(&shifted_pitch) {
                    return Err(fault_json!(out_of_range, format!(
                            "平移后音高越界: {} + {} = {shifted_pitch}",
                            current.pitch, delta_pitch
                        ), "noteId": note_id.to_canonical_string(), "pitch": current.pitch, "deltaPitch": delta_pitch));
                }
                let shifted_tick = i128::from(current.start_tick) + i128::from(*delta_tick);
                if !(0..=i128::from(u64::MAX)).contains(&shifted_tick) {
                    return Err(fault_json!(out_of_range, format!(
                            "平移后 tick 越界: {} + {} = {shifted_tick}",
                            current.start_tick, delta_tick
                        ), "noteId": note_id.to_canonical_string(), "startTick": current.start_tick, "deltaTick": delta_tick));
                }
                Op::MoveNote {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    delta_tick: *delta_tick,
                    delta_pitch: *delta_pitch,
                }
            }
            NoteOp::TransposeClip { .. }
            | NoteOp::QuantizeClip { .. }
            | NoteOp::InvertClip { .. }
            | NoteOp::RetrogradeClip
            | NoteOp::HumanizeClip { .. }
            | NoteOp::VelocityShapeClip { .. }
            | NoteOp::ChordStaggerClip { .. }
            | NoteOp::AddChord { .. }
            | NoteOp::AddNotes { .. } => {
                // ⭐ 展开路径**只**在上面的 `if let`（同一形态 ⇒ 就地换成音符级条目
                // 并 `continue`）。本臂因此拿不到"一条 `Op`"可返回 —— 用 `continue`
                // 而不是 `unreachable!`：⛔ 在编译路径上留一条 panic。
                continue;
            }
            NoteOp::DuplicateClip {
                new_clip_id,
                name,
                track_id: target_track_id,
                start_tick,
                duration_ticks,
            } => {
                // 克隆池条目（MIDI/音频通吃：clone `ClipContent` 而不是只搬音符）。
                let source = project
                    .clip_pool
                    .get(clip_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;
                let resolved_name = name
                    .clone()
                    .unwrap_or_else(|| format!("{} copy", source.name));
                let new_id = new_clip_id.unwrap_or_else(|| {
                    deterministic_id(&format!(
                        "clip-copy:{}:{resolved_name}",
                        clip_id.to_canonical_string()
                    ))
                });
                if project.clip_pool.contains_key(&new_id) {
                    return Err(
                        fault_json!(conflict, format!("片段池里已经有身份 {new_id}, `duplicateClip` 不覆盖既有片段"), "clipId": new_id.to_canonical_string(),
                            "reason": "clipAlreadyExists",),
                    );
                }
                let mut batch_ops = vec![Op::AddClip {
                    clip: ClipPoolEntry {
                        id: new_id,
                        name: resolved_name,
                        content: source.content.clone(),
                    },
                }];
                if let (Some(target_track), Some(start)) = (target_track_id, start_tick) {
                    // 音轨必须在投影里真的存在（与 `setParam` 逐条目标同口径）。
                    project
                        .track(target_track)
                        .map_err(|error| from_model("音轨查找", &error))?;
                    // 摆放时值：显式给了用它；缺省 = 源片段内容跨度
                    // （MIDI = 最右端音符的 end；音频 = 0 回退为非法 ⇒ 模型拒绝）。
                    let span = duration_ticks.unwrap_or_else(|| {
                        source
                            .content
                            .notes()
                            .and_then(|notes| {
                                notes
                                    .values()
                                    .map(|note| note.start_tick + note.duration_ticks)
                                    .max()
                            })
                            .unwrap_or(0)
                    });
                    batch_ops.push(Op::AddClipPlacement {
                        track_id: *target_track,
                        placement: ClipPlacement {
                            id: deterministic_id(&placement_label(
                                &new_id.to_canonical_string(),
                                &target_track.to_canonical_string(),
                                *start,
                            )),
                            clip_id: new_id,
                            start_tick: *start,
                            duration_ticks: span,
                            loop_config: LoopConfig::default(),
                            muted: false,
                            offset_samples: None,
                            fade_in_ticks: None,
                            fade_out_ticks: None,
                            source_start_samples: None,
                        },
                    });
                }
                Op::Batch {
                    ops: batch_ops,
                    description: format!(
                        "duplicateClip {} → {}",
                        clip_id.to_canonical_string(),
                        new_id.to_canonical_string()
                    ),
                }
            }
            NoteOp::Velocity { note_id, velocity } => {
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::ModifyNoteVelocity {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    old_vel: current.velocity,
                    new_vel: *velocity,
                }
            }
            NoteOp::SetTiming {
                note_id,
                start_tick,
                duration_ticks,
            } => {
                // 撤销载荷来自**当前文档**（模型前置条件逐字段比较旧值）⇒ 本层
                // ⛔ 不采信调用方声明的旧状态。`0` 时值也交给模型拒绝，好让
                // 错误码只有一份真相（`ZeroDuration` ⇒ `OUT_OF_RANGE`）。
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNoteTiming {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    old_start_tick: current.start_tick,
                    old_duration_ticks: current.duration_ticks,
                    new_start_tick: *start_tick,
                    new_duration_ticks: *duration_ticks,
                }
            }
            NoteOp::SetNoteExpression {
                note_id,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
            } => {
                // 三个旧值都来自**当前文档**（模型前置条件逐位/逐值比较）⇒ 本层
                // ⛔ 不采信调用方声明的旧状态。缺失的音符由 `project.note` 报
                // `NoteNotFound` ⇒ `ENTITY_NOT_FOUND`（既有错误，⛔ 新码）。
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNoteExpression {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    old_probability: current.probability,
                    old_ratchet: current.ratchet,
                    old_micro_timing_ticks: current.micro_timing_ticks,
                    new_probability: *new_probability,
                    new_ratchet: *new_ratchet,
                    new_micro_timing_ticks: *new_micro_timing_ticks,
                }
            }
            NoteOp::SetNotePitchShape {
                note_id,
                new_bend,
                new_slide,
            } => {
                // ⚠ 两个旧值**从当前文档读**（与 `setNoteExpression` 的三个旧值同一条
                // 纪律）：载荷里没有旧值字段，所以本层没有"调用方声明"可采信 ——
                // 模型 `OpStateMismatch` 仍然守着撤销/重放时的陈旧载荷（同一批里对同一
                // 音符连写两次时，第二次的前置条件会对不上）。
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNotePitchShape {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    old_bend: current.pitch_bend_curve.clone(),
                    old_slide: current.slide,
                    new_bend: new_bend.clone(),
                    new_slide: *new_slide,
                }
            }
            NoteOp::SetNotePitchBendPoint {
                note_id,
                tick,
                cents,
            } => {
                // 撤销载荷来自**当前文档**（模型 `apply` 的前置条件读同一个点、且
                // 逐位比较）⇒ 本层不采信调用方声明的旧状态。
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                let old_cents = current
                    .pitch_bend_curve
                    .iter()
                    .find_map(|&(t, cents)| (t == *tick).then_some(cents));
                // ⚠ "删除一个不存在的点"（旧值与新值都是 `None`）在这里就报
                // `pitchBendPointNotFound` —— 模型侧同一条形状报的是泛化的
                // `OpStateMismatch`，而本层能给出**带 tick 的结构化理由**
                // （与 `setTempoPoint` 的 `tempoPointNotFound` 同口径）。
                if old_cents.is_none() && cents.is_none() {
                    return Err(
                        fault_json!(entity_not_found, format!("音符 {note_id} 的弯音曲线在 tick {tick} 没有点, 没有东西可以删除"), "reason": "pitchBendPointNotFound",
                            "tick": tick,
                            "hint": "曲线现值由 `yeban_query_project` 的 `pitchBendCurve` 报出; 新增请用整数音分, 删除用 null",),
                    );
                }
                Op::SetNotePitchBendPoint {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    tick: *tick,
                    old_cents,
                    new_cents: *cents,
                }
            }
            NoteOp::SetParam {
                lane,
                value,
                track_id: op_track_id,
            } => {
                // 逐条目标音轨：`ops[].trackId` 给了就以它为目标；没给则回退到顶层
                // `trackId`（旧调用逐字节不变）。显式点名时**先**核验音轨真的在
                // `project.tracks` 里 —— 不存在必须在这里就报 `TRACK_NOT_FOUND`
                // （与入口那次顶层查找同一个错误码、同一个 `from_model` 入口），
                // ⛔ 不让它冒泡成更难懂的静态值/设备寻址错误。
                let target_track = op_track_id.unwrap_or(*track_id);
                if op_track_id.is_some() {
                    project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?;
                }
                // 设备参数先过 render 的**唯一**解析入口（越界 / 名字不在白名单都在这里
                // 变成带 `reason` 的领域错误），再落到模型目标上。
                let lane = match lane {
                    StaticLane::DeviceParam {
                        slot_index,
                        param_index,
                        param_name,
                    } => {
                        let (resolved_lane, resolved_param_name) = resolve_set_param_device(
                            &project,
                            target_track,
                            *slot_index,
                            *param_index,
                            param_name.as_deref(),
                        )?;
                        // ⭐ 第五份报告 A-3：命中回显（只要调用方要，就把这一次解析
                        // 命中的下标与规范名记下来 ⇒ 进 `data.resolvedParams`）。
                        if let Some(echoes) = param_echoes.as_deref_mut() {
                            let StaticLane::DeviceParam {
                                slot_index: echo_slot,
                                param_index: echo_index,
                                ..
                            } = resolved_lane
                            else {
                                unreachable!("resolve_set_param_device 恒返回 DeviceParam 泳道");
                            };
                            echoes.push(ParamEcho {
                                track_id: target_track,
                                slot_index: echo_slot,
                                param_index: echo_index.expect("解析后的 DeviceParam 下标必然已定"),
                                resolved_param_name,
                            });
                        }
                        resolved_lane
                    }
                    other => other.clone(),
                };
                let target = lane.target(target_track);
                // 撤销载荷来自**唯一**的静态值入口 (`AutomationTarget::static_value`)：
                // 本层不自己读 `track.volume_db` / `track.pan` / 设备参数（那会是第二份真相）。
                let old_val = target
                    .static_value(&project)
                    .map_err(|error| from_model("静态值读取", &error))?;
                Op::SetParam {
                    target,
                    old_val,
                    new_val: *value,
                }
            }
            NoteOp::SetTrackFlag {
                flag,
                value,
                track_id: op_track_id,
            } => {
                // 撤销载荷来自**当前文档**（模型 `apply` 的前置条件读同一个字段）；
                // 本层不自己写 `Op::invert`（那是模型的唯一事实源）。
                // 逐条目标音轨：`ops[].trackId` 优先于顶层 `trackId`（同 `SetParam`）。
                let target_track = op_track_id.unwrap_or(*track_id);
                let current = match op_track_id {
                    // 显式点名：目标必须真的在 `project.tracks` 里，否则 `TRACK_NOT_FOUND`
                    // （与入口那次顶层查找同一错误码、同一 `from_model` 入口）。
                    Some(_) => project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?,
                    // 没点名：`track` 在这里必然是 `Some` —— 批内只要有**一条**回退形态，
                    // `all_ops_address_their_own_track` 就为假，入口那条分支一定取了音轨。
                    None => track.expect("批内有回退形态时必查顶层音轨"),
                };
                flag.compile(target_track, flag.read(current), *value)
            }
            NoteOp::SetTrackDelay {
                track_id: op_track_id,
                delay_samples,
                delay_ms,
            } => {
                // 目标音轨解析与 `SetTrackFlag` 同一条（逐条 `trackId` 优先于顶层）。
                let target_track = op_track_id.unwrap_or(*track_id);
                let current = match op_track_id {
                    Some(_) => project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?,
                    None => track.expect("批内有回退形态时必查顶层音轨"),
                };
                // 单位换算：毫秒 → 采样（工程采样率，四舍五入）；采样直接用。
                // ⚠ 换算在编译期做：模型只认采样，毫秒是表现层单位。
                let new_delay_samples = match (delay_samples, delay_ms) {
                    (Some(samples), None) => *samples,
                    (None, Some(ms)) => {
                        let hz = f64::from(project.sample_rate().hz());
                        (ms * hz / 1000.0).round() as i32
                    }
                    _ => unreachable!("parse_one 已保证二选一恰好一个"),
                };
                // ⚠ 区间在**这里提前拒**（与 `SetTempo` 的"提前拒"同口径）：模型自己也会拒
                // 同一区间（`TrackDelayOutOfRange`），这里让越界在编译期就带上 `reason`。
                if !(-yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                    ..=yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                    .contains(&new_delay_samples)
                {
                    return Err(from_model(
                        "轨延时",
                        &yeban_model::ModelError::TrackDelayOutOfRange {
                            value: new_delay_samples,
                        },
                    ));
                }
                Op::SetTrackDelay {
                    track_id: target_track,
                    old_delay_samples: current.delay_samples.unwrap_or(0),
                    new_delay_samples,
                }
            }
            NoteOp::SetTrackTune {
                track_id: op_track_id,
                new_tune_cents,
                ..
            } => {
                // 目标音轨解析与 `SetTrackDelay` 同一条（逐条 `trackId` 优先于顶层）。
                let target_track = op_track_id.unwrap_or(*track_id);
                let current = match op_track_id {
                    Some(_) => project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?,
                    None => track.expect("批内有回退形态时必查顶层音轨"),
                };
                // ⚠ 区间在**这里提前拒**（与 `SetTempo` 的"提前拒"同口径）：模型自己也会拒
                // 同一区间（`TrackTuneOutOfRange`），这里让越界在编译期就带上 `reason`。
                // `new_tune_cents` 已在解析期判过有限（`read_required_finite_f64`），
                // 这里只判区间。
                if !(-yeban_model::music::TRACK_TUNE_MAX_ABS_CENTS
                    ..=yeban_model::music::TRACK_TUNE_MAX_ABS_CENTS)
                    .contains(new_tune_cents)
                {
                    return Err(from_model(
                        "轨调律偏移",
                        &yeban_model::ModelError::TrackTuneOutOfRange {
                            value: *new_tune_cents,
                        },
                    ));
                }
                Op::SetTrackTune {
                    track_id: target_track,
                    old_tune_cents: current.tune_offset_cents.unwrap_or(0.0),
                    new_tune_cents: *new_tune_cents,
                }
            }
            NoteOp::SetTempo { new_bpm, .. } => {
                // 撤销载荷来自**当前文档**（模型的前提条件读同一个字段、且是**逐位**比较）
                // ⇒ 本层不采信调用方声明的旧状态。
                //
                // ⚠ 区间与有限性**在这里提前拒**（模型自己也会拒同一区间）：让越界在
                // **编译期**就带上 `reason`，而不是在提案模拟那一步冒出一个泛化消息。
                if !new_bpm.is_finite()
                    || !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM)
                        .contains(new_bpm)
                {
                    return Err(fault_json!(invalid_param, format!(
                            "速度必须在 {}..={} BPM 且有限, 实际收到 {new_bpm}",
                            yeban_model::project::MIN_BPM,
                            yeban_model::project::MAX_BPM
                        ), "reason": "bpmOutOfRange",
                            "received": new_bpm,
                            "min": yeban_model::project::MIN_BPM,
                            "max": yeban_model::project::MAX_BPM,));
                }
                // ⚠ 当前速度已是**合法文档**的一部分（`YebanProjectV1::validate` 早已
                // 钉住同一区间）⇒ 这里只搬现值，⛔ 不再重复校验它。
                Op::SetTempo {
                    old_bpm: project.bpm,
                    new_bpm: *new_bpm,
                }
            }
            // ⭐ T-FIX-650：这两个纯音轨元数据形态与 `compile_create` 共用同一份
            // 编译（撤销载荷取自当前文档），⛔ 不写第二份语义。
            NoteOp::SetTrackName { .. } | NoteOp::SetTrackColor { .. } => {
                compile_track_metadata_op(&project, op)?.expect("音轨元数据形态必须编译出一条 Op")
            }
            NoteOp::SetClipPlacementDuration {
                track_id,
                placement_id,
                new_duration_ticks,
                ..
            } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，值比较）。
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改长度",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementDuration {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_duration_ticks: placement.duration_ticks,
                    new_duration_ticks: *new_duration_ticks,
                }
            }
            NoteOp::SetClipPlacementOffset {
                track_id,
                placement_id,
                new_offset_samples,
                ..
            } => {
                // 撤销载荷来自**当前文档**（与 `SetClipPlacementDuration` 同一条，模型只查
                // "陈旧载荷"这一条，值比较）。寻址失败的错误码与 `hint` 与长度形态**同一份**。
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改偏移",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementOffset {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_offset_samples: placement.offset_samples.unwrap_or(0),
                    new_offset_samples: *new_offset_samples,
                }
            }
            NoteOp::SetClipPlacementFade {
                track_id,
                placement_id,
                new_fade_in_ticks,
                new_fade_out_ticks,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改淡入淡出",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                let entry = project.clip_pool.get(&placement.clip_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!(
                            "摆放 {placement_id} 引用的片段 {} 不在片段池里, 不能改淡入淡出",
                            placement.clip_id
                        ), "reason": "placementClipNotFound",
                            "placementId": placement_id.to_canonical_string(),
                            "clipId": placement.clip_id.to_canonical_string(),)
                })?;
                if !matches!(entry.content, ClipContent::Audio { .. }) {
                    return Err(reject_set_clip_placement_fade_on_non_audio(
                        &placement.clip_id,
                    ));
                }
                let fade_in = new_fade_in_ticks.unwrap_or(0);
                let fade_out = new_fade_out_ticks.unwrap_or(0);
                if *new_fade_in_ticks == Some(0)
                    || *new_fade_out_ticks == Some(0)
                    || fade_in
                        .checked_add(fade_out)
                        .is_none_or(|total| total > placement.duration_ticks)
                {
                    return Err(fault_json!(out_of_range, format!(
                            "摆放淡入淡出越界: fadeIn={fade_in}, fadeOut={fade_out}，摆放长度={} (每端必须 > 0 且两端之和 <= 长度)",
                            placement.duration_ticks
                        ), "reason": "clipFadeOutOfRange",
                            "fadeInTicks": fade_in,
                            "fadeOutTicks": fade_out,
                            "durationTicks": placement.duration_ticks,));
                }
                Op::SetClipPlacementFade {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_fade_in_ticks: placement.fade_in_ticks,
                    old_fade_out_ticks: placement.fade_out_ticks,
                    new_fade_in_ticks: *new_fade_in_ticks,
                    new_fade_out_ticks: *new_fade_out_ticks,
                }
            }
            NoteOp::SetTrackSampler {
                track_id,
                new_sampler,
                ..
            } => {
                // 撤销载荷来自**当前文档**（模型的前置条件只查"陈旧载荷"这一条，
                // `Option<SamplerBinding>` 逐字节比对）。
                let track = require_track(&project, track_id, "trackNotFound", "没有采样器可以绑")?;
                // ⭐ 存入归一化（Wang 2026-11-01 定）：新值若是落在采样库根之下的
                // 绝对路径，改写成 `assets/samples/` ＋ 库根下相对部分再存入
                // （换机器仍可经规则 2 解析回原文件）；其余形式原样。
                // `old_sampler` 读文档原样，⛔ 不经过归一化；已存的绝对路径不迁移。
                let new_sampler = new_sampler
                    .as_ref()
                    .map(|binding| yeban_model::SamplerBinding {
                        // ⭐ 八度覆盖 (c) 是绑定的另一半：归一化只动路径，
                        //    覆盖必须**原样带过** —— 在此之前它在这里被写死
                        //    成 `None`，解析层就算收下了也会在编译期丢掉。
                        note_octave_override: binding.note_octave_override,
                        path: yeban_model::sampler_path::normalize_sampler_path_for_storage(
                            &super::sample_roots::library_root(),
                            &binding.path,
                        ),
                    });
                Op::SetTrackSampler {
                    track_id: *track_id,
                    old_sampler: track.sampler.clone(),
                    new_sampler,
                }
            }
            NoteOp::SetClipPlacementMuted {
                track_id,
                placement_id,
                new_muted,
                ..
            } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，值比较）。
                // ⚠ 模型本实体有**专用**错误 `ClipPlacementNotFound`（与 `MoveClipPlacement` 同一条）。
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以切换静音",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementMuted {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_muted: placement.muted,
                    new_muted: *new_muted,
                }
            }
            NoteOp::SetClipPlacementLoop {
                track_id,
                placement_id,
                new_loop_config,
                ..
            } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，`LoopConfig`
                // 是 `PartialEq + Eq` ⇒ 逐字段值比较）。⛔ 不信调用方 —— 线上没有
                // 旧值键可给（`reject_set_clip_placement_loop_fields` 会拒）。
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改循环",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementLoop {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_loop_config: placement.loop_config,
                    new_loop_config: *new_loop_config,
                }
            }
            NoteOp::SetDeviceBypassed {
                track_id,
                device_id,
                new_bypassed,
                ..
            } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，值比较）。
                // ⚠ 与 [`Self::RemoveDevice`] / [`Self::SetDeviceName`] **同一形状**。
                let track = require_track(
                    &project,
                    track_id,
                    "deviceTrackNotFound",
                    "没有设备链可以切换旁通",
                )?;
                let device = track
                    .devices
                    .iter()
                    .find(|device| device.id == *device_id)
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("音轨 {track_id} 的设备链里没有身份 {device_id} 的设备"), "trackId": track_id.to_canonical_string(),
                                "deviceId": device_id.to_canonical_string(),
                                "reason": "deviceNotFound",
                                "hint": "`yeban_query_engine_state` 的 \
                                         `tracks[].devices[]` 逐槽报出 `deviceId`",)
                    })?;
                Op::SetDeviceBypassed {
                    track_id: *track_id,
                    device_id: *device_id,
                    old_bypassed: device.bypassed,
                    new_bypassed: *new_bypassed,
                }
            }
            NoteOp::SetDeviceName {
                track_id,
                device_id,
                new_name,
                ..
            } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，逐字节比较）。
                // ⚠ 与 [`Self::RemoveDevice`] **同一形状**：按 id 找、缺失报 `deviceNotFound`。
                let track = require_track(
                    &project,
                    track_id,
                    "deviceTrackNotFound",
                    "没有设备链可以改名",
                )?;
                let device = track
                    .devices
                    .iter()
                    .find(|device| device.id == *device_id)
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("音轨 {track_id} 的设备链里没有身份 {device_id} 的设备"), "trackId": track_id.to_canonical_string(),
                                "deviceId": device_id.to_canonical_string(),
                                "reason": "deviceNotFound",
                                "hint": "`yeban_query_engine_state` 的 \
                                         `tracks[].devices[]` 逐槽报出 `deviceId`",)
                    })?;
                Op::SetDeviceName {
                    track_id: *track_id,
                    device_id: *device_id,
                    old_name: device.name.clone(),
                    new_name: new_name.clone(),
                }
            }
            NoteOp::SetClipName {
                clip_id, new_name, ..
            } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，逐字节比较）。
                let clip = project
                    .clip_pool
                    .get(clip_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;
                Op::SetClipName {
                    clip_id: *clip_id,
                    old_name: clip.name.clone(),
                    new_name: new_name.clone(),
                }
            }
            NoteOp::SetClipGain {
                clip_id,
                new_gain_db,
                ..
            } => {
                // 撤销载荷来自**当前文档**，⛔ 不信调用方声明。
                let clip = project
                    .clip_pool
                    .get(clip_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;
                // ⚠ 内容类型门必须**早于**构造 `Op`：MIDI 片段**没有** `gain_db` 可读，
                // `old_gain_db` 无从取得 ⇒ ⛔ 用占位 0.0 冒充（那会让撤销把 MIDI 片段
                // 的"假旧值"写回一个不存在的字段）；⭐ 这是「必须早」的机械理由，
                // 不是礼貌。模型侧同一道门报 `ClipContentKindMismatch`。
                let ClipContent::Audio { gain_db, .. } = &clip.content else {
                    return Err(Fault::clip_not_found_msg(format!(
                        "片段 {clip_id} 不是音频片段, 没有 gain_db 可改"
                    )));
                };
                Op::SetClipGain {
                    clip_id: *clip_id,
                    old_gain_db: *gain_db,
                    new_gain_db: *new_gain_db,
                }
            }
            NoteOp::SetAuthor { new_author, .. } => {
                // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，且是**逐字节**比较）。
                // ⚠ 模型**没有**空串/长度校验 ⇒ 本层也⛔ 不发明（`new_author` 原样收下）。
                Op::SetAuthor {
                    old_author: project.author.clone(),
                    new_author: new_author.clone(),
                }
            }
            NoteOp::SetTitle { new_title, .. } => {
                // 撤销载荷来自**当前文档**（照 `setAsset` 的 `old_asset` 口径，⛔ 不信调用方）。
                // 模型只查"陈旧载荷"这一条，且是**逐字节**比较。
                Op::SetTitle {
                    old_title: project.title.clone(),
                    new_title: new_title.clone(),
                }
            }
            NoteOp::SetLyrics {
                new_lines,
                lrc_text,
                ..
            } => {
                // `lrcText` 形态在**编译期**才解析：`parse_lrc` 需要工程的
                // 速度映射与采样率（解析期没有工程在手）。
                let resolved: Vec<yeban_model::lyrics::LyricLine> = match lrc_text {
                    Some(text) => yeban_model::lyrics::parse_lrc(
                        text,
                        &project.tempo(),
                        project.audio_config.sample_rate.hz(),
                    )
                    .map_err(|error| {
                        fault_json!(invalid_param, format!("`{SET_LYRICS_LRC_FIELD}` 解析失败: {error}"), "reason": "lyricsParseFailed")
                    })?,
                    None => new_lines.clone(),
                };
                // 值域走模型**唯一**校验器（与 `Op::SetLyrics` 前置条件同一份，
                // 在这里提前拒是为了不编译出一条 `apply` 必被拒的 op，
                // 与 `setTimeSignature` 在 `compile` 里重查同一条口径）。
                yeban_model::lyrics::validate_lyrics(&resolved)
                    .map_err(|error| from_model("歌词校验", &error))?;
                Op::SetLyrics {
                    old_lines: project.lyrics.clone(),
                    new_lines: resolved,
                }
            }
            NoteOp::SetTimeSignature {
                new_time_signature, ..
            } => {
                // 撤销载荷来自**当前文档**（⛔ 不信调用方声明 —— 线上也没有旧值键）。
                // ⚠ 值域已由 `parse_time_signature` → `TimeSignature::validate` 判过；
                // 这里对**同一个**校验器再走一遍，是为了让"手工构造的 `NoteOp`"
                // （绕过解析器的路径，判据会这么用）也不会编译出一条 `apply` 必被拒的 op
                // —— 与 `setTempo` 在 `compile` 里重查区间同一条口径。
                new_time_signature
                    .validate()
                    .map_err(|error| from_model("拍号校验", &error))?;
                Op::SetTimeSignature {
                    old_time_signature: project.time_signature,
                    new_time_signature: *new_time_signature,
                }
            }
            NoteOp::SetKeySignature {
                new_key_signature, ..
            } => {
                if let Some(ks) = new_key_signature {
                    ks.validate()
                        .map_err(|error| from_model("调号校验", &error))?;
                }
                Op::SetKeySignature {
                    old_key_signature: project.key_signature,
                    new_key_signature: *new_key_signature,
                }
            }
            NoteOp::SetTempoPoint { tick, new_bpm, .. } => {
                // ⚠ tick 0 在 `compile` 里**重查**（与 `setTempo` 重查区间同一条口径）：
                // 手工构造的 `NoteOp`（判据会这么用）也不许编译出一条 `apply` 必被拒的 op。
                if *tick == 0 {
                    return Err(fault_json!(invalid_param, format!(
                            "`{SET_TEMPO_POINT_TICK_FIELD}` 必须 ≥ 1: tick 0 的时间点由 `{SET_TEMPO_KIND}` 形态写"
                        ), "reason": "tempoMapZeroTick",
                            "tick": tick,));
                }
                // ⚠ 区间与有限性**在这里提前拒**（模型自己也会拒同一区间）。
                if new_bpm.is_some_and(|bpm| {
                    !bpm.is_finite()
                        || !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM)
                            .contains(&bpm)
                }) {
                    let bpm = new_bpm.unwrap_or(f64::NAN);
                    return Err(fault_json!(invalid_param, format!(
                            "速度映射点必须在 {}..={} BPM 且有限, 实际收到 {bpm}",
                            yeban_model::project::MIN_BPM,
                            yeban_model::project::MAX_BPM
                        ), "reason": "bpmOutOfRange",
                            "received": bpm,
                            "min": yeban_model::project::MIN_BPM,
                            "max": yeban_model::project::MAX_BPM,));
                }
                // 撤销载荷来自**当前文档**（模型 `apply` 的前置条件读同一个映射点、
                // 且是**逐位**比较）⇒ 本层不采信调用方声明的旧状态。
                let old_bpm = project.tempo_map.get(tick).copied();
                // ⚠ "删除一个不存在的映射点"（旧值与新值都是 `None`）在这里就报
                // `tempoPointNotFound` —— 模型侧同一条形状报的是泛化的 `OpStateMismatch`，
                // 而本层能给出**带 tick 的结构化理由**（与 `removeAutomationPoint`
                // 的 `automationLaneNotFound` 同口径）。
                if old_bpm.is_none() && new_bpm.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程的 `tempo_map` 里 tick {tick} 没有速度映射点, 没有东西可以删除"
                        ), "reason": "tempoPointNotFound",
                            "tick": tick,
                            "hint": "映射点身份由 `yeban_query_project` 的 `tempoMap` 报出; 新增请用数字载荷, 删除用 null",));
                }
                Op::SetTempoPoint {
                    tick: *tick,
                    old_bpm,
                    new_bpm: *new_bpm,
                }
            }
            NoteOp::SetTimeSignaturePoint {
                tick,
                new_time_signature,
                ..
            } => {
                // ⚠ tick 0 在 `compile` 里**重查**（与 `setTempoPoint` 同口径）。
                if *tick == 0 {
                    return Err(fault_json!(invalid_param, format!(
                            "`{SET_TIME_SIGNATURE_POINT_TICK_FIELD}` 必须 ≥ 1: tick 0 的拍号由 `{SET_TIME_SIGNATURE_KIND}` 形态写"
                        ), "reason": "tempoMapZeroTick",
                            "tick": tick,));
                }
                // ⚠ 值域对**同一个**校验器再走一遍（与 `setTimeSignature` 在 `compile`
                // 里重查 `TimeSignature::validate` 同一条口径）。
                if let Some(ts) = new_time_signature {
                    ts.validate()
                        .map_err(|error| from_model("拍号校验", &error))?;
                }
                let old_time_signature = project.time_signature_map.get(tick).copied();
                if old_time_signature.is_none() && new_time_signature.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程的 `time_signature_map` 里 tick {tick} 没有拍号映射点, 没有东西可以删除"
                        ), "reason": "timeSignaturePointNotFound",
                            "tick": tick,
                            "hint": "映射点身份由 `yeban_query_project` 的 `timeSignatureMap` 报出; 新增用 \"N/D\" 文本或 {\"numerator\":N,\"denominator\":D} 对象, 删除用 null",));
                }
                Op::SetTimeSignaturePoint {
                    tick: *tick,
                    old_time_signature,
                    new_time_signature: *new_time_signature,
                }
            }
            NoteOp::SetTransportConfig { new_config } => {
                // 撤销载荷来自**当前文档**（模型 `apply` 的前置条件读同一个字段）；
                // 本层不自己写 `Op::invert`（那是模型的唯一事实源）。
                // ⚠ 本形态**不是**音轨实体级、也不寻址音轨 ⇒ 只用 `project.transport`。
                Op::SetTransportConfig {
                    old_config: project.transport,
                    new_config: TransportConfig {
                        // 音量不是 `setTransportConfig` 的三个入参之一 ⇒ 从当前文档继承，
                        // 避免控制面改开关/量化时把用户调好的音量静默打回 100%。
                        metronome_volume: project.transport.metronome_volume,
                        punch_in_tick: project.transport.punch_in_tick,
                        punch_out_tick: project.transport.punch_out_tick,
                        // playhead 同样不在入参里 ⇒ 从当前文档继承，⛔ 不让一次改开关悄悄抹掉已保存的播放头。
                        playhead_ticks: project.transport.playhead_ticks,
                        ..*new_config
                    },
                }
            }
            NoteOp::SetLane { edit } => {
                let target = edit.spec.target(*track_id);
                // 撤销载荷来自**当前文档**：模型 `SetAutomationLane` 的前置条件要求
                // `old_lane` 等于文档现值（`RemoveAutomationLane` 同理要求
                // `previous_lane`），因此这里不采信调用方声明的"旧状态"。
                let current = track
                    .expect("非音轨实体级必查音轨")
                    .automation_lanes
                    .get(&target)
                    .cloned();
                match edit.change {
                    LaneChange::Remove => {
                        let previous_lane = current.ok_or_else(|| {
                            fault_json!(entity_not_found, format!("这条自动化泳道不存在, 没有东西可以取走: {target:?}"), "lane": edit.spec.kind.as_str(),
                                    "reason": "automationLaneNotFound",)
                        })?;
                        Op::RemoveAutomationLane {
                            target,
                            previous_lane,
                        }
                    }
                    LaneChange::Set(patch) => {
                        // 基础 = 文档现值；没有泳道时用模型的**隐式**默认形状
                        // （`read_enabled = true` / `write_mode = Off` / `domain = None`）
                        // —— 那是"这条泳道还不存在"的规范含义，不是本层发明的默认值。
                        let (old_lane, base) = match current {
                            Some(lane) => (Some(lane.clone()), lane),
                            None => (None, AutomationLane::implicit(target)),
                        };
                        Op::SetAutomationLane {
                            target,
                            old_lane,
                            new_lane: patch.apply_to(&base),
                        }
                    }
                }
            }
            NoteOp::RemovePoint { spec, address } => {
                let target = spec.target(*track_id);
                let lane = track
                    .expect("非音轨实体级必查音轨")
                    .automation_lanes
                    .get(&target)
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("这条自动化泳道不存在, 没有点可以取走: {target:?}"), "lane": spec.kind.as_str(),
                                "reason": "automationLaneNotFound",)
                    })?;
                // 按 tick 寻址 = "文档里那一个**恰好**落在该 tick 上的点"：
                // 0 个是 `ENTITY_NOT_FOUND`，≥2 个是**响亮拒绝**（不挑一个）。
                // 模型只保证 `point.id` 唯一，**不保证** tick 唯一
                // （`AutomationLane::validate` 只查键/身份一致与取值有限），
                // 因此"tick 上恰好一个点"必须在**这里**判，不能假定。
                let point_id = match address {
                    PointAddress::Id(id) => *id,
                    PointAddress::Tick(tick) => unique_point_at(lane, *tick, spec.kind)?,
                };
                let previous_point = lane.points.get(&point_id).copied().ok_or_else(|| {
                    fault_json!(entity_not_found, format!(
                            "这条泳道上没有身份 {point_id} 的点 (取走必须指向一个**存在**的点)"
                        ), "lane": spec.kind.as_str(),
                            "pointId": point_id.to_canonical_string(),
                            "reason": "automationPointNotFound",)
                })?;
                // 撤销载荷来自**当前文档**（模型 `RemoveAutomationPoint` 的前置条件要求
                // `previous_point` 等于文档现值），因此本层不采信调用方声明的旧状态。
                Op::RemoveAutomationPoint {
                    target,
                    point_id,
                    previous_point,
                }
            }
            NoteOp::RemoveClip => {
                // 撤销载荷来自**当前文档**：`entry` 就是池子里那一条（上面已经查过，
                // 因此"池里没有这条片段"在这一行之前就已经是 `CLIP_NOT_FOUND`）。
                // 模型 `RemoveClip` 的 `validate` 要求 `previous_clip` **逐字段**等于
                // 文档现值，并且**没有任何摆放引用它**（否则 `ClipInUse`）—— 那两条
                // 都不在本层复制，模型是唯一事实源。
                Op::RemoveClip {
                    clip_id: *clip_id,
                    previous_clip: entry.expect("非音轨实体级必查片段池").clone(),
                }
            }
            NoteOp::SetRoutingGain { edge_id, gain_db } => {
                // 撤销载荷来自**当前文档**，而且读的是 `RoutingGraph::edge` 的
                // **原样** `Option<f32>`（**不**走 `AutomationTarget::static_value`：
                // 那个唯一静态值入口把 `None` 折算成 `0.0`，而模型的 `same_gain`
                // 逐位比较 —— `None` 与 `Some(0.0)` 不是同一个值）。用折算过的值会让
                // 模型的前置条件在"文档里是单位增益"的边上失败（`OpStateMismatch`
                // ⇒ `CONFLICT`），也就是改不了最常见的那一类边。
                let edge = project.routing_graph.edge(edge_id).ok_or_else(|| {
                    fault_json!(entity_not_found, format!("工程里没有身份 {edge_id} 的路由边, 没有增益可以写"), "edgeId": edge_id.to_canonical_string(),
                            "reason": "routingEdgeNotFound",
                            "hint": "路由边的身份由 `yeban_query_project` 的 \
                                     `routing_graph` 字段报出",)
                })?;
                Op::SetRoutingGain {
                    edge_id: *edge_id,
                    old_gain_db: edge.gain_db,
                    new_gain_db: *gain_db,
                }
            }
            NoteOp::ConnectRouting {
                edge_id,
                source_node,
                destination_node,
                kind,
                gain_db,
            } => {
                // 载荷**自带**：模型 `ConnectRouting` 有全部字段，逆操作是
                // `DisconnectRouting`（它也自带 `previous_edge`）⇒ 本层不读文档现值。
                //
                // 两条提前拒绝（与 `removeRoutingNode` 的 `routingNodeNotFound` 同一
                // 纪律）：① 两端都必须在 `nodes` 里；② `edge.id` 不在 `edges` 里。
                // ⚠ "增益有限"由模型 `edge.validate()` 报；"节点类型与 edgeKind 匹配"
                // **模型没有**这条 ⇒ 本层不发明。
                for endpoint in [*source_node, *destination_node] {
                    if !project.routing_graph.nodes.contains(&endpoint) {
                        return Err(fault_json!(entity_not_found, format!(
                                "工程的 routing_graph.nodes 里没有身份 {endpoint} 的节点, \
                                 不能连边"
                            ), "nodeId": endpoint.to_canonical_string(),
                                "reason": "routingNodeNotFound",
                                "hint": "连边之前两端都必须已经在 `nodes` 里 —— 先调 \
                                         `addRoutingNode` 把节点加进图（放在同批 `ops[]` \
                                         的更早位置**也算**，见 `ADR-0025` 的批内投影）; \
                                         节点身份由 `yeban_query_project` 的 \
                                         `routing_graph.nodes` 报出",));
                    }
                }
                if project.routing_graph.edges.contains_key(edge_id) {
                    return Err(
                        fault_json!(conflict, format!("工程的 routing_graph.edges 里已经有身份 {edge_id} 的边"), "edgeId": edge_id.to_canonical_string(),
                            "reason": "routingEdgeAlreadyExists",
                            "hint": "建边是**幂等拒绝**的 (模型 `ConnectRouting` 的前置条件\
                                     是 `edge.id` 不在 `edges` 里); 要改一条已有边的增益用 \
                                     `setRoutingGain`, 要取走它用 `disconnectRouting`",),
                    );
                }
                // 第三条提前拒绝：端点 + `edgeKind` 已经存在，但 `edgeId` 是新身份。
                // 模型 `ConnectRouting` 只拒绝 `edge.id` 重复；这种"换一个 id 再连同一
                // 条连接"会静默插出一条平行边（实测活尖端 2f3d6882：autoMerge 成功、
                // 图里多一条同端点同 kind 的边），比报 `ENTITY_NOT_FOUND` 更坏。这里按
                // `addRoutingNode` 的重复口径报 `CONFLICT`，并点名已有边身份。
                //
                // ⚠ `connectRouting` 的载荷没有 lane 字段，永远建节点级边；若已有的是
                // `Sidechain` 的 lane 级边（`source_lane` / `dest_lane` 非空），它和新
                // 建的节点级边是两种连接，不按重复拒绝。
                if let Some(existing) = project.routing_graph.edges.values().find(|existing| {
                    existing.source_node == *source_node
                        && existing.destination_node == *destination_node
                        && existing.kind == *kind
                        && existing.source_lane.is_none()
                        && existing.dest_lane.is_none()
                }) {
                    return Err(fault_json!(conflict, format!(
                            "工程的 routing_graph 里已经有 {} → {} 的 {:?} 边 (身份 {}), \
                             不能用新 edgeId {} 再连一条相同连接",
                            source_node, destination_node, kind, existing.id, edge_id
                        ), "edgeId": edge_id.to_canonical_string(),
                            "existingEdgeId": existing.id.to_canonical_string(),
                            "sourceNode": source_node.to_canonical_string(),
                            "destinationNode": destination_node.to_canonical_string(),
                            "edgeKind": format!("{kind:?}"),
                            "reason": "routingEdgeDuplicate",
                            "hint": "端点与 edgeKind 相同的边已经存在; 要改它的增益用 \
                                     `setRoutingGain`, 要取走它用 `disconnectRouting`; \
                                     需要另一条独立连接请改端点或 edgeKind",));
                }
                Op::ConnectRouting {
                    edge: RoutingEdge {
                        id: *edge_id,
                        source_node: *source_node,
                        destination_node: *destination_node,
                        kind: *kind,
                        gain_db: *gain_db,
                        source_lane: None,
                        dest_lane: None,
                    },
                }
            }
            NoteOp::DisconnectRouting { edge_id } => {
                // 撤销载荷来自**当前文档**的**整条**边：模型 `DisconnectRouting` 的
                // 前置条件要求 `previous_edge` 逐字段等于文档现值（`RoutingEdge` 是
                // `Copy`，因此这里是值搬运），因此本层不采信调用方声明的旧状态，
                // 也不接受调用方送来的载荷（`reject_disconnect_routing_fields` 只认
                // `kind` 与 `edgeId`）。`nodes` 一个字都不动 —— 取走节点是
                // `Op::RemoveRoutingNode` 的事，它有"没有任何边引用它"的前置条件。
                let previous_edge =
                    project
                        .routing_graph
                        .edge(edge_id)
                        .copied()
                        .ok_or_else(|| {
                            fault_json!(entity_not_found, format!("工程里没有身份 {edge_id} 的路由边, 没有边可以断开"), "edgeId": edge_id.to_canonical_string(),
                                    "reason": "routingEdgeNotFound",
                                    "hint": "路由边的身份由 `yeban_query_project` 的 \
                                             `routing_graph` 字段报出",)
                        })?;
                Op::DisconnectRouting {
                    edge_id: *edge_id,
                    previous_edge,
                }
            }
            NoteOp::AddTrack {
                track,
                derived_id_from_batch,
            } => {
                // T-FIX-1731：省略 `ops[].trackId` 时在编译期确定性派生（与
                // `insertDevice` 的 `deviceId` 同一条纪律：显式身份逐字保留；
                // 派生身份按冲突序号递增重派，⛔ 不静默换随机身份、⛔ 不吞冲突）。
                let mut track = track.clone();
                if let Some(batch_index) = derived_id_from_batch {
                    track.id = derived_track_id(&track.name, track.kind, *batch_index, 0);
                    let mut salt = 0_u64;
                    while project.tracks.contains_key(&track.id) {
                        salt = salt.checked_add(1).ok_or_else(|| {
                            Fault::invalid_param_msg(
                                "确定性音轨身份重派次数耗尽，拒绝新建".to_owned(),
                            )
                        })?;
                        track.id = derived_track_id(&track.name, track.kind, *batch_index, salt);
                    }
                }
                // 载荷就是整条 `TrackV3`（四个集合与两个可选字段已是空形状），
                // 因此这里**没有**撤销载荷要读：`AddTrack` 的逆操作是 `RemoveTrack`
                // （它自带整条 `previous_track`），模型那两条互为逆。
                //
                // 一条提前拒绝（与 `removeTrack` 的 `trackNotFound` 同一纪律 ——
                // 让"身份打错 / 重复"在**编译期**就带上 `reason` 与 `hint`，而不是在
                // 提案模拟那一步冒出一个泛化消息）：这个身份**必须不在** `tracks` 里。
                // 派生身份已在上面的递增序列里避开既有身份，因此这里只会命中**显式**
                // 给出的重复身份。
                if project.tracks.contains_key(&track.id) {
                    return Err(
                        fault_json!(conflict, format!("工程的 tracks 里已经有身份 {} 的音轨", track.id), "trackId": track.id.to_canonical_string(),
                            "reason": "trackAlreadyExists",
                            "hint": "新建音轨是**幂等拒绝**的 (模型 `AddTrack` 的前置条件\
                                     是身份不在 `tracks` 里); 已有的音轨身份由 \
                                     `yeban_query_project` 的 `tracks` 报出。若你想改一条\
                                     已有音轨, 用 `setParam` (音量/声相) / `setTrackMute` / \
                                     `setTrackSolo` / `setTrackName` / `setTrackColor` / \
                                     `setTrackSampler`; 若想**再建一条新轨**, 省略 \
                                     `ops[i].trackId` 让服务端确定性派生, 或换一个未被占用的 \
                                     26 字符 ULID",),
                    );
                }
                // ⭐ **自动补图**（实测报告 P0-① 的行为变更）：模型 `Op::AddTrack`
                // 本身**不改**（它只 `insert_track`；改它会让其逆操作 `RemoveTrack`
                // 留下孤儿节点）⇒ 接线在本编译层展开：一条 `addTrack` 编译成一个
                // `Op::Batch`［`AddTrack`, `AddRoutingNode`(新轨),
                // (主总线不在图里时) `AddRoutingNode`(主总线),
                // `ConnectRouting`(新轨 → 主总线)］。批次逆操作按序反转
                // （断边 → 摘节点 → 删轨）⇒ 撤销不留孤儿节点。
                // 形状照抄既有全套（`project_create.rs` 的建批与 app
                // `bridge::track_create_ops`）：边增益 `None`、边身份确定性派生。
                // 边 kind 按轨 kind 分派（照抄 UI 侧 `routing_kind()`）：
                // `Midi` / `Audio` ⇒ `TrackToBus`；`AuxReturn` ⇒ `BusToMaster`；
                // `Master` **不接线**（主总线身份由 `master_bus_track_id` 决定，
                // UI 建轨先例里没有 `Master`，第二条 Master 轨不是声学出口）。
                // 缺项补齐（照抄配器 `section_build.rs` 的写法）：节点已在图里
                // 或同源同宿同 kind 的边已存在 ⇒ 不重复发那一条；工程没有主总线
                // 轨时无从接线 ⇒ 退回单条 `AddTrack`（渲染时由 `unroutedTracks`
                // 预警点名，不在这里发明失败）。
                // ⚠ 幂等冲突面：已有脚本在 `addTrack` 后显式再补 `addRoutingNode`
                // 会撞 `routingNodeAlreadyExists` 的既有响亮拒绝 —— 那是**预期**
                // 行为（`addTrack` 已含接线，见工具说明）。
                let master_id = project.master_bus_track_id;
                let routing_kind = match track.kind {
                    TrackKind::Midi | TrackKind::Audio => Some(RoutingKind::TrackToBus),
                    TrackKind::AuxReturn => Some(RoutingKind::BusToMaster),
                    TrackKind::Master => None,
                };
                let wiring_kind = routing_kind.filter(|_| project.tracks.contains_key(&master_id));
                if wiring_kind.is_some() && !project.routing_graph.nodes.contains(&track.id) {
                    auto_wired_add_track_nodes.push(track.id);
                }
                match wiring_kind {
                    None => Op::AddTrack {
                        track: track.clone(),
                        index: None,
                    },
                    Some(kind) => {
                        let mut batch: Vec<Op> = vec![Op::AddTrack {
                            track: track.clone(),
                            index: None,
                        }];
                        if !project.routing_graph.nodes.contains(&track.id) {
                            batch.push(Op::AddRoutingNode { node: track.id });
                        }
                        if !project.routing_graph.nodes.contains(&master_id) {
                            batch.push(Op::AddRoutingNode { node: master_id });
                        }
                        let edge_id = deterministic_id(&format!(
                            "add-track-route:{}:{}",
                            track.id.to_canonical_string(),
                            master_id.to_canonical_string()
                        ));
                        let edge_exists = project.routing_graph.edges.values().any(|edge| {
                            edge.source_node == track.id
                                && edge.destination_node == master_id
                                && edge.kind == kind
                        }) || project.routing_graph.edges.contains_key(&edge_id);
                        if !edge_exists {
                            batch.push(Op::ConnectRouting {
                                edge: RoutingEdge {
                                    id: edge_id,
                                    source_node: track.id,
                                    destination_node: master_id,
                                    kind,
                                    gain_db: None,
                                    source_lane: None,
                                    dest_lane: None,
                                },
                            });
                        }
                        if batch.len() == 1 {
                            Op::AddTrack {
                                track: track.clone(),
                                index: None,
                            }
                        } else {
                            Op::Batch {
                                description: format!(
                                    "addTrack {}（含路由接线）",
                                    track.id.to_canonical_string()
                                ),
                                ops: batch,
                            }
                        }
                    }
                }
            }
            NoteOp::AddRoutingNode { node_id } => {
                // 载荷是**空**的（模型 `AddRoutingNode` 只有节点身份，且它与
                // `RemoveRoutingNode` 互为逆操作），因此这里没有撤销载荷可读。
                //
                // 一条提前拒绝（与 `removeRoutingNode` 的 `routingNodeNotFound` 同一
                // 纪律 —— 让"身份打错"在**编译期**就带上 `reason` 与 `hint`，而不是在
                // 提案模拟那一步冒出一个泛化消息）：这个身份**必须不在** `nodes` 里。
                // 模型那条前置条件在 `Op::validate` 里报 `DuplicateEntityId`
                // （`error.rs` 把它映射到 `CONFLICT`），但那条路径只在提案模拟里跑、
                // 消息里没有本层的 `reason` / `hint`。
                //
                // ⚠ **⛔ 不**在这里要求"这个身份是一条真实音轨"：模型只做数据层校验
                // （`RoutingGraph::validate` 查节点重复、以及每条边的两端都在 `nodes`
                // 里），它⛔ 不要求节点能对应到 `project.tracks` —— 而同一族的先例是
                // 模型 `Op::AddTrack` 只把音轨加进 `tracks`（接线由 `addTrack`
                // 形态的编译层展开，模型层两份集合各有自己的 `Op`）。
                // 本层照抄模型口径（见 `NoteOp::AddRoutingNode` 的文档）。
                if project.routing_graph.nodes.contains(node_id) {
                    let auto_wired = auto_wired_add_track_nodes.contains(node_id);
                    let hint = if auto_wired {
                        "同批更早的 `addTrack` 已自动把这条轨加入 `routing_graph.nodes`\
                         并连到主总线；请**去掉重复的 `addRoutingNode`**（不要重复补接线）。\
                         若确实要单独建节点, 不要在同批同时对该轨用 `addTrack`"
                    } else {
                        "新建节点是**幂等拒绝**的 (模型 `AddRoutingNode` 的前置\
                         条件是身份不在 `nodes` 里); 节点身份由 \
                         `yeban_query_project` 的 `routing_graph.nodes` 报出。\
                         若你以为它是一条还没进图的音轨, 请先确认 `tracks` 里\
                         确实有它 —— 模型**不**要求节点对应真实音轨"
                    };
                    return Err(
                        fault_json!(conflict, format!("工程的 routing_graph.nodes 里已经有身份 {node_id} 的节点"), "nodeId": node_id.to_canonical_string(),
                            "reason": "routingNodeAlreadyExists",
                            "hint": hint,),
                    );
                }
                Op::AddRoutingNode { node: *node_id }
            }
            NoteOp::RemoveRoutingNode { node_id } => {
                // 载荷是**空**的（模型 `RemoveRoutingNode` 只有节点身份，且它与
                // `AddRoutingNode` 互为逆操作），因此这里没有撤销载荷可读。
                //
                // 两条提前拒绝（与 `setRoutingGain` / `disconnectRouting` 的
                // `routingEdgeNotFound` 同一纪律 —— 让"身份打错"在**编译期**就带上
                // `reason` 与 `hint`，而不是在提案模拟那一步冒出一个泛化消息）：
                //
                // 1. 节点必须已经在 `routing_graph.nodes` 里（模型 `Op::validate`
                //    报的是 `RoutingNodeNotFound`，契约码相同, 但那条路径只在提案
                //    模拟里跑，消息里没有本层的 `reason` / `hint`）。
                // 2. 主总线**不能**被取走：`YebanProjectV1::validate` 要求有音轨时
                //    主总线在 `nodes` 里（`yeban-engine` 的 `PdcPlan::compute` 以它
                //    为前置条件）。模型把这条不变量复用了 `RoutingNodeNotFound`
                //    （见 `project.rs` 里那段注释的理由），于是"取走主总线"会以
                //    "节点不存在"告终 —— 而节点刚刚被自己取走。这里用一个说得通的
                //    契约码（`CONFLICT`）报同一个结论。
                //
                // "没有任何边引用它"**不在这里**复制：那是 `Op::validate` 的
                // `RoutingNodeInUse`（带 `edge_count`），由提案模拟报出。
                if !project.routing_graph.nodes.contains(node_id) {
                    return Err(
                        fault_json!(entity_not_found, format!("工程的 routing_graph.nodes 里没有身份 {node_id} 的节点"), "nodeId": node_id.to_canonical_string(),
                            "reason": "routingNodeNotFound",
                            "hint": "节点的身份由 `yeban_query_project` 的 \
                                     `routing_graph.nodes` 数组报出",),
                    );
                }
                if *node_id == project.master_bus_track_id {
                    return Err(fault_json!(conflict, format!(
                            "身份 {node_id} 是工程的主总线, 模型要求主总线留在 \
                             routing_graph.nodes 里, 不能取走"
                        ), "nodeId": node_id.to_canonical_string(),
                            "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                            "reason": "masterBusNodeCannotBeRemoved",
                            "hint": "主总线是唯一的声学出口 (`PdcPlan::compute` 以\
                                     「主总线在 nodes 里」为前置条件); 本形态只取走**非**\
                                     主总线节点, 并且在取走之前必须先断开引用它的每一条边",));
                }
                Op::RemoveRoutingNode { node: *node_id }
            }
            NoteOp::RemoveSection {
                section_id,
                section_name,
            } => {
                // ⭐ T-FIX-563：防御性守卫 —— `sectionName` 必须在规划期解析完；
                // 名字还挂在身上说明规划漏了这一步（绝不把未解析的名字静默当成
                // "没有身份"去查一个占位身份）。
                if section_name.is_some() {
                    return Err(Fault::invalid_param_msg("`removeSection.sectionName` 未在规划期解析（内部错误：名字未解析就进了编译）"
                            .to_owned(),
                    ));
                }
                // 撤销载荷来自**当前文档**的**整条**段落：模型 `RemoveSection` 的前置条件
                // 要求 `previous_section` 逐字段等于文档现值，因此本层不采信调用方声明的
                // 旧状态，也不接受调用方送来的载荷（`reject_remove_section_fields` 只认
                // `kind` 与 `sectionId`）。`SectionV3` 不与别的实体交叉引用，因此这里
                // **没有**"还被谁引用"这一类前置条件要查（与 `RemoveClip` /
                // `RemoveRoutingNode` 不同 —— 那两条的模型前置条件真的存在，本层不复制）。
                let previous_section =
                    project.sections.get(section_id).cloned().ok_or_else(|| {
                        fault_json!(entity_not_found, format!("工程里没有身份 {section_id} 的曲式段落, 没有段落可以取走"), "sectionId": section_id.to_canonical_string(),
                                "reason": "sectionNotFound",
                                "hint": "段落的身份由 `yeban_query_project` 的 `entities[]` 里 \
                                         `kind == \"section\"` 的条目报出",)
                    })?;
                Op::RemoveSection {
                    section_id: *section_id,
                    previous_section,
                }
            }
            NoteOp::SetAsset { asset_hash, patch } => {
                // 撤销载荷来自**当前文档**（模型 `SetAsset` 的前置条件要求
                // `old_asset` 逐字段等于文档现值）⇒ 本层不采信调用方声明。
                //
                // ⚠⭐ **步 ③ 的许可判定必须同样适用于这条通路**：否则新增的"改"通路
                // 会**绕过**刚建的工程层判定 ⇒ 一个非商用许可可以经 `setAsset` 写进去。
                if let Some(license) = &patch.license {
                    require_allowed_licence(license)?;
                }
                let current = project.assets.get(asset_hash).cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!(
                            "工程的 assets 索引里没有身份 {} 的资产",
                            asset_hash.as_str()
                        ), "assetHash": asset_hash.as_str(),
                            "reason": "assetNotFound",
                            "hint": "资产身份由 `yeban_query_project` 的 `assets` 字段报出; \
                                     要**声明**一条新资产请用 `yeban_import_audio`",)
                })?;
                Op::SetAsset {
                    asset_hash: asset_hash.clone(),
                    old_asset: Some(current.clone()),
                    new_asset: patch.apply_to(&current),
                }
            }
            NoteOp::RemoveAsset { asset_hash } => {
                // 撤销载荷来自**当前文档**（模型 `RemoveAsset` 的 `validate` 要求
                // `previous_asset` 逐字段等于文档现值）⇒ 本层不采信调用方声明。
                //
                // 两条提前拒绝（与 `removeClip` 的 `CLIP_NOT_FOUND` / 模型
                // `ClipInUse` 同一纪律 —— 让"哈希打错"与"资产还在被引用"在**编译期**
                // 就带上 `reason`，而不是在提案模拟那一步冒出一个泛化消息）：
                //
                // 1. 该索引项必须在 `project.assets` 里（否则 `assetNotFound`）。
                // 2. ⚠ **没有任何 `clip_pool` 条目引用它**（否则 `assetInUse`）。
                //    `project.assets` 是 `ClipContent::Audio` 的许可留痕 ⇒ 取走一个
                //    仍被引用的哈希会留下**指向不存在资产的片段**，而
                //    `YebanProjectV1::validate` **不查**这条（实测：`project.rs` 里
                //    `assets.get` / `assets.contains_key` 零命中）⇒ ⛔ 模型不会替我们拦。
                let current = project.assets.get(asset_hash).cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!(
                            "工程的 assets 索引里没有身份 {} 的资产",
                            asset_hash.as_str()
                        ), "assetHash": asset_hash.as_str(),
                            "reason": "assetNotFound",
                            "hint": "资产身份由 `yeban_query_project` 的 `assets` 字段报出",)
                })?;
                let referencing: Vec<String> = project
                    .clip_pool
                    .values()
                    .filter(|entry| match &entry.content {
                        ClipContent::Audio { asset, .. } => asset == asset_hash,
                        ClipContent::Midi { .. } => false,
                    })
                    .map(|entry| entry.id.to_canonical_string())
                    .collect();
                if !referencing.is_empty() {
                    return Err(fault_json!(conflict, format!(
                            "资产 {} 还被 {} 条片段引用, 不能取走它的索引项",
                            asset_hash.as_str(),
                            referencing.len()
                        ), "assetHash": asset_hash.as_str(),
                            "reason": "assetInUse",
                            "clipCount": referencing.len(),
                            "clipIds": referencing,
                            "hint": "先取走引用它的片段 (`removeClip`), 再取走这条索引项                                      (与 `removeClip` 要求先取走摆放是同一条顺序纪律)",));
                }
                Op::RemoveAsset {
                    asset_hash: asset_hash.clone(),
                    previous_asset: current,
                }
            }
            NoteOp::RemoveScene { scene_id } => {
                // 撤销载荷来自**当前文档**的**整条**场景：模型 `RemoveScene` 的前置条件
                // 要求 `previous_scene` 逐字段等于文档现值，因此本层不采信调用方声明的
                // 旧状态，也不接受调用方送来的载荷（`reject_remove_scene_fields` 只认
                // `kind` 与 `sceneId`）。`SceneV3` 不与别的实体交叉引用：全仓
                // `git grep -nE '(scene_id|sceneId)' -- 'crates/**/*.rs'` 的命中只落在
                // 三个文件 —— `yeban-model` 的 `ops.rs`（`Op` 自己的载荷与校验/应用/取反）、
                // `yeban-render` 的 `als.rs`（导出 .als 时**本地**生成 XML 场景号的变量）、
                // 以及本文件；没有任何**实体**持有场景身份。因此这里**没有**
                // "还被谁引用"这一类前置条件要查（与 `RemoveClip` / `RemoveRoutingNode`
                // 不同 —— 那两条的模型前置条件真的存在，本层不复制）。
                let previous_scene = project.scenes.get(scene_id).cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!("工程里没有身份 {scene_id} 的场景, 没有场景可以取走"), "sceneId": scene_id.to_canonical_string(),
                            "reason": "sceneNotFound",
                            "hint": "场景的身份由 `yeban_query_project` 的 `entities[]` 里 \
                                     `kind == \"scene\"` 的条目报出",)
                })?;
                Op::RemoveScene {
                    scene_id: *scene_id,
                    previous_scene,
                }
            }
            NoteOp::SetSection {
                section_id,
                create,
                patch,
            } => {
                // 与 `setScene` **逐条同口径**: 新建与更新由**显式**的 `create` 区分
                // (⛔ 不靠「文档里没有这个身份就当作新建」—— 那会让一个打错的
                // `sectionId` 静默建出一个新段落); 两条前置条件都在这里提前报
                // (模型 `Op::validate` 只在提案模拟那一步跑, 消息里没有本层的
                // `reason` / `hint`)。
                let current = project.sections.get(section_id).cloned();
                if *create {
                    if current.is_some() {
                        return Err(fault_json!(conflict, format!(
                                "工程里已经有身份 {section_id} 的段落, \
                                 `{SECTION_CREATE_FIELD}: true` 不覆盖既有段落"
                            ), "sectionId": section_id.to_canonical_string(),
                                "reason": "sectionAlreadyExists",
                                "hint": "把 `create` 去掉就是一次普通更新; \
                                         要新建请换一个 `sectionId`",));
                    }
                } else if current.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程里没有身份 {section_id} 的段落, 没有段落可以更新 \
                             (新建请给 `{SECTION_CREATE_FIELD}: true`)"
                        ), "sectionId": section_id.to_canonical_string(),
                            "reason": "sectionNotFound",
                            "hint": "段落的身份由 `yeban_query_project` 的 `sections` \
                                     字段报出",));
                }
                // 撤销载荷来自**当前文档**: 模型 `SetSection` 的前置条件要求
                // `old_section` **逐字段**等于文档现值 (`None` = 新建), 因此本层不采信
                // 调用方声明的旧状态。基础 = 文档现值; 新建时用 `SectionV3` 的**空形状**
                // (区间两端都是 0 ⇒ 不给合法区间时模型的 `ZeroDuration` 会拒;
                // `name` 由 `create` 分支强制要求, 因此不可能落下一个空名)。
                let base = current.clone().unwrap_or(SectionV3 {
                    id: *section_id,
                    name: String::new(),
                    start_tick: 0,
                    end_tick: 0,
                    color: None,
                });
                Op::SetSection {
                    section_id: *section_id,
                    old_section: current,
                    new_section: patch.apply_to(&base),
                }
            }
            NoteOp::SetScene {
                scene_id,
                create,
                patch,
            } => {
                // 新建与更新由**显式**的 `create` 区分（不靠"文档里没有这个身份就当作
                // 新建" —— 那会让一个打错的 `sceneId` 静默建出一个新场景）。
                // 两条前置条件都在这里提前报（模型 `Op::validate` 只在提案模拟那一步
                // 跑，消息里没有本层的 `reason` / `hint`）。
                let current = project.scenes.get(scene_id).cloned();
                if *create {
                    if current.is_some() {
                        return Err(fault_json!(conflict, format!(
                                "工程里已经有身份 {scene_id} 的场景, `{SCENE_CREATE_FIELD}: true` \
                                 不覆盖既有场景"
                            ), "sceneId": scene_id.to_canonical_string(),
                                "reason": "sceneAlreadyExists",
                                "hint": "把 `create` 去掉就是一次普通更新; 要新建请换一个 `sceneId`",));
                    }
                } else if current.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程里没有身份 {scene_id} 的场景, 没有场景可以更新 \
                             (新建请给 `{SCENE_CREATE_FIELD}: true`)"
                        ), "sceneId": scene_id.to_canonical_string(),
                            "reason": "sceneNotFound",
                            "hint": "场景的身份由 `yeban_query_project` 的 `entities[]` 里 \
                                     `kind == \"scene\"` 的条目报出",));
                }
                // 撤销载荷来自**当前文档**：模型 `SetScene` 的前置条件要求
                // `old_scene` **逐字段**等于文档现值（`None` = 新建），因此本层不采信
                // 调用方声明的旧状态。基础 = 文档现值；新建时用 `SceneV3` 的**空形状**
                // （`name` 由 `create` 分支强制要求，因此不可能落下一个空名）。
                let base = current.clone().unwrap_or(SceneV3 {
                    id: *scene_id,
                    name: String::new(),
                    tempo: None,
                    color: None,
                    slots: Default::default(),
                });
                Op::SetScene {
                    scene_id: *scene_id,
                    old_scene: current,
                    new_scene: patch.apply_to(&base),
                }
            }
            NoteOp::RemoveTrack { track_id: target } => {
                // 撤销载荷来自**当前文档**的**整条**音轨：模型 `RemoveTrack` 的前置条件
                // 要求 `previous_track` 逐字段等于文档现值（`TrackV3` 不是 `Copy`，
                // 因此这里是克隆），本层因此不采信调用方声明的旧状态，也不接受调用方
                // 送来的载荷（`reject_remove_track_fields` 只认 `kind` 与 `trackId`）。
                //
                // 两条提前拒绝（与 `removeRoutingNode` 的主总线拒绝同一纪律 —— 让身份
                // 打错 / 取走主总线在**编译期**就带上 `reason` 与 `hint`，而不是在提案
                // 模拟那一步冒出一个泛化消息）：
                //
                // 1. 主总线**不能**被取走：`Op::validate` 用它自己的错误词
                //    （`OpStateMismatch`）报这条模型不变量，而 `YebanProjectV1::validate`
                //    要求"有音轨时主总线在 `tracks` 里且 `kind == Master`" —— 主总线被
                //    取走之后工程立刻不合法，且 `master_bus_track_id` 会悬空。
                //    这里用一个说得通的契约码（`CONFLICT`）报同一个结论。
                // 2. 音轨必须**存在**（模型报 `TrackNotFound`）。
                //
                // "还有谁来引用它"（别的音轨的 `folder_id` / 路由图里的边与节点）
                // 这里**不**复制到 `previous_track`：`YebanProjectV1::validate` 会自己报
                // `TrackNotFound`（悬空的 `folder_id`）。工具面没有任何形态能设置
                // `folder_id`（模型 `Op` 全集里没有这个变体）。
                // ⚠ 路由图是另一件事：孤儿节点/悬空边会让 `yeban_render_master` **整体
                // 失败**（G2 实测：删 6 条轨 ⇒ 6 个孤儿节点 + 6 条悬空边、渲染全挂）。
                // T-FIX-2005376 起，`RemoveTrack` 的撤销载荷直接带删除前的路由快照；
                // 模型原子清理节点/边，一条 op 的逆操作就同时回轨、回图。
                let current = project.tracks.get(target);
                if let Some(master) = current
                    && *target == project.master_bus_track_id
                    && !target.is_nil()
                {
                    return Err(fault_json!(conflict, format!(
                            "身份 {target} 是工程的主总线 (名字 `{}`), 模型要求主总线留在 \
                             `tracks` 里, 不能取走",
                            master.name
                        ), "trackId": target.to_canonical_string(),
                            "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                            "reason": "masterBusTrackCannotBeRemoved",
                            "hint": "主总线是唯一的声学出口 (`PdcPlan::compute` 以\
                                     「主总线在 tracks 里且 kind == Master」为前置条件); \
                                     本形态只取走**非**主总线音轨",));
                }
                let previous_track = current.cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!("工程里没有身份 {target} 的音轨, 没有音轨可以取走"), "trackId": target.to_canonical_string(),
                            "reason": "trackNotFound",
                            "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",)
                })?;
                let previous_index = project
                    .display_track_ids()
                    .iter()
                    .position(|id| id == target);
                // ⭐ T-FIX-2005376：撤销载荷带删除前的路由快照；`RemoveTrack`
                // 自己原子断边/取节点，撤销一条 op 就同时回轨、回图。
                let (previous_routing_node, previous_routing_edges) =
                    project.routing_removal_snapshot(target);
                Op::RemoveTrack {
                    track_id: *target,
                    previous_track,
                    previous_index,
                    previous_routing_node,
                    previous_routing_edges,
                }
            }
            NoteOp::InsertDevice {
                track_id: op_track_id,
                slot_index,
                device,
                derive_device_id_from_batch,
            } => {
                // T-FIX-652：逐条 `ops[].trackId` 优先；省略回退顶层 `trackId`。
                let target = op_track_id.unwrap_or(*track_id);
                let mut device = device.clone();
                // 撤销载荷由模型从**这一条** op 自己反转（`Op::invert` 把 `InsertDevice`
                // 换成 `RemoveDevice`，两个载荷本来就都在插入这一条上），因此本层
                // 不需要从文档读任何"旧状态"；要读的是**前**置条件。
                let track = require_track(
                    &project,
                    target,
                    "deviceTrackNotFound",
                    "没有设备链可以插入",
                )?;
                // 槽位：缺省 = 追加到链尾。给出的值 `> len` 是**响亮**失败，不夹紧
                // —— 夹紧会让"插到第 7 槽"变成"插到链尾"，而 PDC 的关键路径按链上
                // 位置算，位置错了相位就错了。
                let resolved = slot_index.unwrap_or(track.devices.len());
                if resolved > track.devices.len() {
                    return Err(fault_json!(out_of_range, format!(
                            "`{DEVICE_SLOT_FIELD}` 越界: {resolved} 不在 0..={} (链长)",
                            track.devices.len()
                        ), "field": DEVICE_SLOT_FIELD,
                            "reason": "deviceSlotOutOfRange",
                            "value": resolved,
                            "len": track.devices.len(),
                            "hint": "缺省 (不给 `slotIndex`) 就等于追加到链尾 (= len)",));
                }
                // T-FIX-732：省略 deviceId 的身份是确定性派生的初值；与既有
                // 身份冲突时按确定性序号递增重派（⛔ 不静默换随机身份、⛔ 不吞冲突）。
                if let Some(batch_index) = derive_device_id_from_batch {
                    // T-FIX-652/732：解析期 trackId 可省略（占位派生），这里按
                    // 解析后的目标轨重派一次（同输入同值，给了 trackId 时不变）。
                    device.id = derived_device_id(
                        &target,
                        &device.name,
                        &device.kind,
                        device.bypassed,
                        device.latency_samples,
                        &device.params,
                        *batch_index,
                        0,
                    );
                    let taken: Vec<EntityId> = track.devices.iter().map(|item| item.id).collect();
                    let mut salt = 0_u64;
                    while taken.contains(&device.id) {
                        salt = salt.checked_add(1).ok_or_else(|| {
                            Fault::invalid_param_msg(
                                "确定性设备身份重派次数耗尽，拒绝插入".to_owned(),
                            )
                        })?;
                        device.id = derived_device_id(
                            &target,
                            &device.name,
                            &device.kind,
                            device.bypassed,
                            device.latency_samples,
                            &device.params,
                            *batch_index,
                            salt,
                        );
                    }
                }
                // 同一条音轨上设备身份不得重复（模型 `Op::validate` 的
                // `DuplicateEntityId`）。显式身份仍在这里响亮拒绝；派生身份
                // 已按上面的确定性序列避开既有身份。
                if let Some(existing) = track.devices.iter().position(|it| it.id == device.id) {
                    return Err(fault_json!(conflict, format!(
                            "音轨 {target} 的第 {existing} 槽已经有身份 {} 的设备",
                            device.id
                        ), "trackId": target.to_canonical_string(),
                            "deviceId": device.id.to_canonical_string(),
                            "existingSlotIndex": existing,
                            "reason": "deviceIdAlreadyInTrack",
                            "hint": "⭐ `setParam` 现在可以写目标 `DeviceParam`: \
                                     `{\"kind\":\"setParam\",\"lane\":\"DeviceParam\",\
                                     \"slotIndex\":<槽位>,\"paramIndex\":<参数下标>,\"value\":<数字>}`; \
                                     要改现有设备的静态参数就用它, ⛔ 不必先 `removeDevice` 再重插; \
                                     想**换一台设备**才需要先 `removeDevice`(那会丢掉整台设备的其它参数)",));
                }
                // 参数值的有限性（模型 `DeviceDefinition::validate` 的
                // `NonFiniteValue`）。解析期已经逐条判过收窄后的 f32，
                // 这里再判一次是因为**设备对象也可能由别的路径构造**，
                // 而这条闸门是"进提案之前"的最后一道。
                device.validate().map_err(|error| {
                    fault_json!(invalid_param, format!("设备定义不合法: {error}"), "reason": "invalidDeviceDefinition",
                            "deviceId": device.id.to_canonical_string(),)
                })?;
                // 后槽位通道条参数不硬拒绝（T-FIX-2014226：多源已执行，提案侧遮挡警告已删除）：
                // 编译照常产出 InsertDevice。
                Op::InsertDevice {
                    track_id: target,
                    slot_index: resolved,
                    device: device.clone(),
                }
            }
            NoteOp::RemoveDevice {
                track_id: op_track_id,
                device_id,
            } => {
                // T-FIX-652：逐条 `ops[].trackId` 优先；省略回退顶层 `trackId`。
                let target = op_track_id.unwrap_or(*track_id);
                let track = require_track(
                    &project,
                    target,
                    "deviceTrackNotFound",
                    "没有设备链可以取走",
                )?;
                // 撤销载荷来自**当前文档**的那一台设备：模型 `RemoveDevice` 的前置条件
                // 要求 `previous_device` 逐字段等于文档现值，因此本层不采信调用方
                // 声明的旧状态（`reject_remove_device_fields` 也不接受 `device` 键）。
                let (slot_index, previous_device) = track
                    .devices
                    .iter()
                    .enumerate()
                    .find(|(_slot, device)| device.id == *device_id)
                    .map(|(slot, device)| (slot, device.clone()))
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("音轨 {target} 的设备链里没有身份 {device_id} 的设备"), "trackId": target.to_canonical_string(),
                                "deviceId": device_id.to_canonical_string(),
                                "reason": "deviceNotFound",
                                "hint": "`yeban_query_engine_state` 的 \
                                         `tracks[].devices[]` 逐槽报出 `deviceId`",)
                    })?;
                Op::RemoveDevice {
                    track_id: target,
                    slot_index,
                    previous_device,
                }
            }
            NoteOp::MoveDevice {
                track_id: target,
                from_slot,
                to_slot,
            } => Op::MoveDevice {
                track_id: *target,
                from_slot: *from_slot,
                to_slot: *to_slot,
            },
        };
        // 最佳努力推进投影（见循环头的 G7 注释）：失败不报，模拟才是判据。
        let _ = compiled_op.apply(&mut project);
        compiled.push(compiled_op);
        index += 1;
    }
    Ok(compiled)
}

/// 文档里**恰好一个**落在 `tick` 上的点，返回它的身份（[`PointAddress::Tick`] 的解析）。
///
/// 三个分支都是**响亮**的：0 个 → `ENTITY_NOT_FOUND`（`automationPointNotFound`）；
/// 1 个 → 该身份；≥2 个 → `INVALID_PARAMETER_RANGE`（`automationTickAmbiguous`，
/// `data.candidatePointIds` 列出全部候选）。
///
/// 为什么 ≥2 个不是"取第一个"：模型只保证 `point.id` 唯一
/// （[`AutomationLane::validate`] 查键/身份一致与取值有限），**不保证**同一泳道内
/// tick 唯一 —— 显式 `pointId` 的写入可以在同一 tick 上留下两个点。
/// 静默挑一个会删掉调用方**没指名**的那个点，而撤销载荷（`previous_point`）
/// 只记被删的那个 ⇒ 调用方无从发现。
fn unique_point_at(lane: &AutomationLane, tick: u64, kind: LaneKind) -> Result<EntityId, Fault> {
    let candidates: Vec<EntityId> = lane
        .points
        .values()
        .filter(|point| point.tick == tick)
        .map(|point| point.id)
        .collect();
    match candidates.as_slice() {
        [only] => Ok(*only),
        [] => Err(
            fault_json!(entity_not_found, format!("这条泳道上没有落在 tick {tick} 上的点"), "lane": kind.as_str(),
                "tick": tick,
                "reason": "automationPointNotFound",),
        ),
        many => Err(fault_json!(invalid_param, format!(
                "这条泳道上有 {} 个点落在 tick {tick} 上, `tick` 不足以指名一个点 \
                 (请改用 `{REMOVE_POINT_ID_FIELD}`)",
                many.len()
            ), "lane": kind.as_str(),
                "tick": tick,
                "reason": "automationTickAmbiguous",
                "candidatePointIds": many
                    .iter()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>(),)),
    }
}

/// 拒绝"同一次调用里把同一条泳道写了两次"。
///
/// 为什么这是**响亮失败**而不是"后一条赢"：批里的每一条 `setAutomationLane` 的
/// `old_lane` 都从**调用前**的文档读，因此第二条的前置条件必然与第一条施加后的
/// 状态不符（模型报 `OpStateMismatch` ⇒ `CONFLICT`，一个说不清是哪条 op 的错）。
/// 在**建提案之前**用 `INVALID_PARAMETER_RANGE` 点名重复的目标，调用方才知道
/// 要拆成两次调用。
///
/// 只在真的出现 `SetLane` 时才做（其余形态逐字节等于接线之前的行为）。
///
/// # Errors
///
/// 同一目标的 `SetLane` 出现两次以上 → `INVALID_PARAMETER_RANGE`
/// （`data.reason = "duplicateLaneTarget"`，`data.lane` = 目标变体名）。
pub fn reject_duplicate_lane_targets(track_id: &EntityId, ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<AutomationTarget> = Vec::new();
    for op in ops {
        let NoteOp::SetLane { edit } = op else {
            continue;
        };
        let target = edit.spec.target(*track_id);
        if seen.contains(&target) {
            return Err(fault_json!(invalid_param, format!(
                    "同一次调用里同一条自动化泳道被写了两次: {} \
                     (批内每条的撤销载荷都从调用前的文档读, 第二条必然对不上状态)",
                    edit.spec.kind.as_str()
                ), "reason": "duplicateLaneTarget",
                    "lane": edit.spec.kind.as_str(),));
        }
        seen.push(target);
    }
    Ok(())
}

/// 拒绝**同一次调用里同一个场景被写两次**（`setScene`）。
///
/// 与 [`reject_duplicate_lane_targets`] **逐条同因**：批内每一条的撤销载荷
/// （`old_scene`）都是 [`compile`] 从**调用前**的文档读的，而批是顺序施加的 ⇒
/// 第二条的 `old_scene` 必然与那一刻的文档现值不符，模型会报
/// `OpStateMismatch`（契约码 `CONFLICT`）。那条消息说不清是哪一条 op 的错，
/// 因此在**建提案之前**就响亮拒绝。
///
/// 只在真的出现 `setScene` 时才做（其余形态逐字节等于接线之前的行为）。
///
/// # Errors
///
/// 同一场景身份的 `setScene` 出现两次以上 → `INVALID_PARAMETER_RANGE`
/// （`data.reason = "duplicateSceneTarget"`，`data.sceneId` = 那个身份）。
pub fn reject_duplicate_scene_targets(ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<EntityId> = Vec::new();
    for op in ops {
        let NoteOp::SetScene { scene_id, .. } = op else {
            continue;
        };
        if seen.contains(scene_id) {
            return Err(fault_json!(invalid_param, format!(
                    "同一次调用里同一个场景被写了两次: {scene_id} \
                     (批内每条的撤销载荷都从调用前的文档读, 第二条必然对不上状态)"
                ), "reason": "duplicateSceneTarget",
                    "sceneId": scene_id.to_canonical_string(),
                    "hint": "同一个场景的多处修改请折成**一条** `setScene` \
                             (三个属性键可以一起给), 而不是两条",));
        }
        seen.push(*scene_id);
    }
    Ok(())
}

/// 拒绝**池级形态**（`removeClip`）与另外三路混用。
///
/// 池级取走把顶层 `clipId` 那条**片段池条目**取走：它既不读不写音符，也不碰摆放，
/// 因此它必须**单独**出现在 `ops` 里，也不能和 `placement`（动时间轴上的摆放）
/// 同给。两条规则都在**建提案之前**响亮拒绝 —— 让一个自相矛盾的批走到模型层，
/// 撞到的会是一个说不清是哪条 op 的错。
///
/// 与 [`reject_duplicate_lane_targets`] 同一条纪律：只在真的出现 `removeClip` 时才做事
/// （其余形态逐字节等于接线之前的行为）。
///
/// # Errors
///
/// - `removeClip` 与别的 `kind` 同给 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "removeClipTakesNoOtherOps"`，`data.opKinds` = 本次真给的 `kind` 列表）；
/// - `removeClip` 与 `placement` 同给 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "removeClipIsNotPlacement"`）。
pub fn reject_remove_clip_conflicts(ops: &[NoteOp], placement_present: bool) -> Result<(), Fault> {
    let removing_clip = matches!(ops, [NoteOp::RemoveClip]);
    if ops.iter().any(|op| matches!(op, NoteOp::RemoveClip)) && !removing_clip {
        return Err(
            fault_json!(invalid_param, "`removeClip` 只能**单独**出现: 同一次调用不能既编辑一条片段又把它取走", "reason": "removeClipTakesNoOtherOps",
                "opKinds": ops.iter().map(NoteOp::kind_name).collect::<Vec<_>>(),
                "hint": "先做音符 / 音轨级编辑, 再单独一次调用取走池里那条材料",),
        );
    }
    if removing_clip && placement_present {
        return Err(
            fault_json!(invalid_param, "`removeClip` 与 `placement` 不能同给: 前者取走池里的材料, 后者动时间轴上的摆放", "reason": "removeClipIsNotPlacement",
                "hint": "先 `placement.kind: \"remove\"` 取走摆放, 再单独一次调用取走池里的材料",),
        );
    }
    Ok(())
}

/// 拒绝**音轨实体级形态**（`removeTrack`）与另外几路混用。
///
/// 音轨实体级取走把一条**音轨本身**（连带它自己的 `clips` 摆放与 `automation_lanes`）
/// 取走。它必须**单独**出现在 `ops` 里，也不能和 `placement` 同给 —— 那两件事都在
/// 同一个对象上做相反的动作（摘掉它 / 在它上面摆片段），让它们同时在场等于让调用方
/// 猜哪一个先发生。所有规则都在**建提案之前**响亮拒绝：一个自相矛盾的批走到模型层，
/// 撞到的会是一个说不清是哪条 op 的错（第一条 `RemoveTrack` 真的摘掉音轨之后，
/// 第二条对同一条轨的 `old_*` 必然与"调用前的文档"不符 ⇒ `OpStateMismatch`）。
///
/// 与 [`reject_remove_clip_conflicts`] 同一条纪律：只在真的出现 `removeTrack` 时才做事
/// （其余形态逐字节等于接线之前的行为）。
///
/// # Errors
///
/// - `removeTrack` 与别的 `kind` 同给 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "removeTrackTakesNoOtherOps"`，`data.opKinds` = 本次真给的 `kind`
///   列表，`data.trackId` = 被取走的那条音轨）；
/// - `removeTrack` 与 `placement` 同给 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "removeTrackIsNotPlacement"`）。
pub fn reject_remove_track_conflicts(ops: &[NoteOp], placement_present: bool) -> Result<(), Fault> {
    let removed = ops.iter().find_map(|op| match op {
        NoteOp::RemoveTrack { track_id } => Some(*track_id),
        _ => None,
    });
    let track_id = some_or_return!(removed, Ok(()));
    if ops.len() > 1 {
        return Err(
            fault_json!(invalid_param, "`removeTrack` 只能**单独**出现: 同一次调用不能既取走一条音轨、又对它\
             (或对别的东西) 做别的编辑", "reason": "removeTrackTakesNoOtherOps",
                "trackId": track_id.to_canonical_string(),
                "opKinds": ops.iter().map(NoteOp::kind_name).collect::<Vec<_>>(),
                "hint": "取走音轨请单独一次调用; 要先把这条轨上的摆放/泳道清掉, 也请各自\
                         单独成一次调用 (批内每条的撤销载荷都从调用前的文档读)",),
        );
    }
    if placement_present {
        return Err(
            fault_json!(invalid_param, "`removeTrack` 与 `placement` 不能同给: 前者取走整条音轨, 后者在音轨上动摆放", "reason": "removeTrackIsNotPlacement",
                "trackId": track_id.to_canonical_string(),
                "hint": "先 `placement.kind: \"remove\"` 取走摆放, 再单独一次调用取走音轨",),
        );
    }
    Ok(())
}

/// 旧版工具层的**显式路由清理操作**：先断开端点命中该轨的边，再移除它的节点。
///
/// ⚠ T-FIX-2005376 起，`removeTrack` 不再调用本函数：[`Op::RemoveTrack`] 已把
/// 节点与全部入/出边收进**自己的**撤销载荷，模型原子清理、一次逆操作还原。
/// 保留本函数只为既有调用面/判据兼容；新代码不要再用它拼删轨批次，否则会和
/// 原子 `RemoveTrack` 重复断边/取节点。
#[must_use]
pub fn routing_cleanup_ops(project: &YebanProjectV1, track_id: &EntityId) -> Vec<Op> {
    let mut ops = Vec::new();
    for edge in project.routing_graph.edges.values() {
        if edge.source_node == *track_id || edge.destination_node == *track_id {
            ops.push(Op::DisconnectRouting {
                edge_id: edge.id,
                previous_edge: *edge,
            });
        }
    }
    if project.routing_graph.nodes.contains(track_id) {
        ops.push(Op::RemoveRoutingNode { node: *track_id });
    }
    ops
}

/// 编译**纯音轨元数据**形态（`setTrackName` / `setTrackColor`）。
///
/// 这两个形态只读写一条音轨的展示属性（名字 / 色标），一个音符、一条摆放、
/// 一个设备节点、一条自动化状态都不读；撤销载荷一律取自**当前文档**。
/// 普通编辑（[`compile_inner`]）与材料创建（[`compile_create`]）共用本函数，
/// 避免"创建路径放行一套、普通路径又是另一套"的第二份语义。
///
/// 返回 `None` 表示传入的不是这两个形态（调用方按自己的分发继续处理）。
fn compile_track_metadata_op(project: &YebanProjectV1, op: &NoteOp) -> Result<Option<Op>, Fault> {
    match op {
        NoteOp::SetTrackName {
            track_id, new_name, ..
        } => {
            // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，逐字节比较）。
            let track = require_track(project, track_id, "trackNotFound", "没有名字可以改")?;
            Ok(Some(Op::SetTrackName {
                track_id: *track_id,
                old_name: track.name.clone(),
                new_name: new_name.clone(),
            }))
        }
        NoteOp::SetTrackColor {
            track_id,
            new_color,
            ..
        } => {
            // 撤销载荷来自**当前文档**（模型只查"陈旧载荷"这一条，`Option` 比对）。
            let track = require_track(project, track_id, "trackNotFound", "没有色标可以改")?;
            Ok(Some(Op::SetTrackColor {
                track_id: *track_id,
                old_color: track.color.clone(),
                new_color: new_color.clone(),
            }))
        }
        _ => Ok(None),
    }
}

/// **服务端为 `create: true` 省略 `clipId` 时派生的片段身份**（T-FIX-830）。
///
/// 与 [`parse_note`]（省略 `note.id` ⇒ `deterministic_id("note:{start}:{pitch}:{duration}")`）
/// 和 `DuplicateClip`（省略 `new_clip_id` ⇒ `deterministic_id("clip-copy:{src}:{name}")`）
/// 同一条纪律：**省略的身份是请求内容的纯函数**，不是随机数。`preview()` 与
/// `execute()` 是两次独立的 `plan()` 调用（见 `domain::preview` / `domain::execute`），
/// 随机派生会让 dryRun 预览的 op 与真提交的 op 逐字节不同 —— 那正是 `ids` 模块头
/// 钉住的"同一请求应当产出同一载荷"。
///
/// 标签 = `create-clip:{track}:{notes}`，其中 `notes` 是各条 `add` 音符的
/// 规范 JSON（`serde_json` 序列化，字段顺序稳定），**按音符 JSON 排序后**拼接
/// （`add` 的顺序不改变产出的片段内容，标签也不应随它变）。`clipName` 不参与
/// 身份（`tools.rs` 的 `clipName` 描述：只是给人看的标签）；`setTrackName` /
/// `setTrackColor` 也不参与（它们不依赖新片段）。
///
/// 影响（响亮，不静默）：内容**完全相同**的两次创建命中同一身份，第二份会被
/// [`compile_create`] 以 `clipAlreadyExists` CONFLICT 拒绝 —— 要建内容相同的
/// 第二份请显式给 `clipId`。这与 `duplicateClip` 省略 `newClipId` 时的同形口径一致。
#[must_use]
pub fn mint_create_clip_id(track_id: &EntityId, ops: &[NoteOp]) -> EntityId {
    let mut notes: Vec<String> = Vec::new();
    for op in ops {
        if let NoteOp::Add { note } = op {
            notes.push(serde_json::to_string(&**note).expect("音符序列化不失败"));
        }
    }
    notes.sort_unstable();
    deterministic_id(&format!(
        "create-clip:{}:{}",
        track_id.to_canonical_string(),
        notes.join(",")
    ))
}

/// **材料创建**形态的编译（`arguments.create: true`）：把一组 `add` 折成**一条**
/// [`Op::AddClip`]，可同批携带纯音轨元数据操作。
///
/// T-FIX-1392：把一颗音符放进新片段，重复身份响亮拒绝（整批不建片段）。
fn insert_new_note(notes: &mut BTreeMap<EntityId, MidiNote>, note: MidiNote) -> Result<(), Fault> {
    if notes.insert(note.id, note.clone()).is_some() {
        return Err(
            fault_json!(invalid_param, format!("两个 `add` 用了同一个音符身份 {}", note.id), "reason": "duplicateNoteId",
                "noteId": note.id.to_canonical_string(),),
        );
    }
    Ok(())
}

/// T-FIX-1392：`create: true` 的内容依赖形态统一拒绝口径（含回执 `supportedKindsWhenCreating`）。
fn create_requires_add_ops_fault(received: &str) -> Fault {
    fault_json!(invalid_param, format!(
            "`create: true` 时 `ops` 只允许 `add`/`addNotes`/`addChord`、\
             纯音轨元数据 (`setTrackName`/`setTrackColor`) 与不依赖片段内容的音轨级 \
             `setParam` (`TrackVolume`/`TrackPan`) —— 新片段里还没有音符可以被 \
             `delete`/`move`/`velocity` 指向; 片段级、摆放级、设备级、自动化级形态都依赖既有内容; \
             池级的 `removeClip` 更是与「建」相反的一步。实际收到 `{received}`"
        ), "reason": "createRequiresAddOps",
            "supportedKindsWhenCreating": [
                "add", ADD_NOTES_KIND, ADD_CHORD_KIND,
                SET_TRACK_NAME_KIND, SET_TRACK_COLOR_KIND, SET_PARAM_KIND,
            ],
            "received": received,)
}

/// T-FIX-1392：建片段时随批写入的音轨级参数值域校验（与模型 `validate_param_value`
/// 同口径，但只覆盖放行的两档； DeviceParam 不在这里）。
fn validate_track_level_param(
    target: yeban_model::AutomationTarget,
    value: f32,
) -> Result<(), Fault> {
    if !value.is_finite() {
        return Err(
            fault_json!(invalid_param, "音轨级参数值必须是有限浮点数", "reason": "nonFiniteParamValue"),
        );
    }
    let ok = match target {
        yeban_model::AutomationTarget::TrackPan { .. } => (-1.0..=1.0).contains(&value),
        yeban_model::AutomationTarget::TrackVolume { .. } => {
            (yeban_model::automation::NOMINAL_GAIN_MIN_DB
                ..=yeban_model::automation::NOMINAL_GAIN_MAX_DB)
                .contains(&value)
        }
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(
            fault_json!(invalid_param, format!("音轨级参数值 {value} 超出值域"), "reason": "paramValueOutOfRange", "value": value),
        )
    }
}

/// 与 [`compile`] 的分工：`compile` 改**已存在**的片段（每条 `NoteOp` 一条 `Op`），
/// 本函数建**新**片段（`add` 全部折进 `AddClip` 的初始内容）。纯音轨元数据
/// （`setTrackName` / `setTrackColor`）不依赖新片段，可与建片段同批出现；它们
/// 编译成既有 [`Op::SetTrackName`] / [`Op::SetTrackColor`]，与 `AddClip` 一起由
/// 调用方放进同一条 `Op::Batch` 原子施加。其余形态仍拒绝。
///
/// ⚠ 本函数**不摆放**：新片段只在 `clip_pool` 里。渲染与 `yeban_export_midi` 只遍历
/// `track.clips`，因此未摆放的片段不出声 —— 这是刻意的（"配器材料"只要求池里有材料），
/// 并且如实写在响应 `willCreate.clipPoolEntries` 里，不假装它已经上了时间轴。
///
/// # Errors
///
/// - 音轨不存在 → `TRACK_NOT_FOUND`；
/// - 池里已有该 `clipId` → `CONFLICT`（`data.reason = "clipAlreadyExists"`）；
/// - `ops` 里出现 `add` / `addNotes` / `addChord` / `setTrackName` / `setTrackColor` /
///   音轨级 `setParam` (`TrackVolume`/`TrackPan`) 之外的操作 →
///   `INVALID_PARAMETER_RANGE`（`data.reason = "createRequiresAddOps"`）；
/// - `setTrackName` / `setTrackColor` 指向的音轨不存在 → `ENTITY_NOT_FOUND`
///   （`data.reason = "trackNotFound"`），整批不建片段；
/// - 两个 `add` 用同一个音符身份 → `INVALID_PARAMETER_RANGE`
///   （`data.reason = "duplicateNoteId"`）。
pub fn compile_create(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    clip_name: &str,
    ops: &[NoteOp],
) -> Result<Vec<Op>, Fault> {
    // 与 `compile` 同口径的入口校验：`trackId` 必须是工程里真实存在的音轨。
    project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if project.clip_pool.contains_key(clip_id) {
        return Err(
            fault_json!(conflict, format!("片段池里已经有身份 {clip_id}, `create: true` 不覆盖既有片段"), "clipId": clip_id.to_canonical_string(),
                "reason": "clipAlreadyExists",
                "hint": "把 `create` 去掉就是一次普通编辑; 要新建请换一个 `clipId`",),
        );
    }
    let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
    let mut metadata_ops = Vec::new();
    for op in ops {
        match op {
            NoteOp::Add { note } => insert_new_note(&mut notes, (**note).clone())?,
            // ⭐ T-FIX-1392：批量加音形态语义上就是一批 `add`，展开后走**完全相同**
            // 的重复身份校验与 `AddClip` 初始内容；空批在解析期已被拒绝
            // （`emptyNoteBatch`），这里只防住"展开后为空"的退化路径。
            NoteOp::AddChord { notes: batch } | NoteOp::AddNotes { notes: batch } => {
                if batch.is_empty() {
                    return Err(
                        fault_json!(invalid_param, "批量加音的音符数组为空".to_owned(), "reason": "emptyNoteBatch"),
                    );
                }
                for note in batch {
                    insert_new_note(&mut notes, note.clone())?;
                }
            }
            // ⭐ T-FIX-650：纯音轨元数据不读新片段里的音符、摆放或设备状态，
            // 与"建片段"不矛盾。它们编译成既有 Op，与 `AddClip` 同批原子施加；
            // 目标轨不存在则在这里响亮失败，整批不建片段。
            NoteOp::SetTrackName { .. } | NoteOp::SetTrackColor { .. } => {
                metadata_ops.push(
                    compile_track_metadata_op(project, op)?
                        .expect("音轨元数据形态必须编译出一条 Op"),
                );
            }
            // ⭐ T-FIX-1392：音轨级静态值（音量/声相）不读新片段内容，可与建片段同批。
            // `DeviceParam` 依赖既有设备槽位/参数名，仍按内容依赖形态拒绝。
            NoteOp::SetParam {
                lane,
                value,
                track_id: op_track_id,
            } => {
                let target_track = op_track_id.unwrap_or(*track_id);
                let target = match lane {
                    StaticLane::TrackVolume => yeban_model::AutomationTarget::TrackVolume {
                        track_id: target_track,
                    },
                    StaticLane::TrackPan => yeban_model::AutomationTarget::TrackPan {
                        track_id: target_track,
                    },
                    StaticLane::DeviceParam { .. } => {
                        return Err(create_requires_add_ops_fault("setParam(DeviceParam)"));
                    }
                };
                project
                    .track(&target_track)
                    .map_err(|error| from_model("音轨查找", &error))?;
                validate_track_level_param(target, *value)?;
                let old_val = target
                    .static_value(project)
                    .map_err(|error| from_model("静态值读取", &error))?;
                metadata_ops.push(Op::SetParam {
                    target,
                    old_val,
                    new_val: *value,
                });
            }
            other => return Err(create_requires_add_ops_fault(other.kind_name())),
        }
    }
    // ⭐ T-FIX-41：**空片段合法**。`create: true` 不带 `add` ⇒ 建一条空 MIDI 片段，
    // 它正是 `yeban_import_midi` 缺的那个"新轨落点"：没有它，往一条还没摆放的音轨
    // 导 MIDI 永远只能先手工造一个带音符的片段。
    // 旧的"空片段不是可用材料"担忧（`section_build` 的 `usable_materials`）由配器侧
    // 自己过滤空材料解决 —— 在**写入口**上禁掉空片段，代价是整条导入路径不可达。
    let add_clip = Op::AddClip {
        clip: ClipPoolEntry {
            id: *clip_id,
            name: clip_name.to_owned(),
            content: ClipContent::Midi { notes },
        },
    };
    // `AddClip` 保持在首位（旧响应 / 旧判据逐字节不变），元数据 Op 紧随其后。
    let mut compiled = vec![add_clip];
    compiled.extend(metadata_ops);
    Ok(compiled)
}

/// 一次**摆放**的确定性标签：`(片段身份, 音轨身份, 起始 tick)`。
///
/// 与 `extension_pure::placement_label`（音频导入那一侧）**分开**一个前缀：
/// 两条路径的片段不是同一类材料，标签也不该长得一样（同一份 `deterministic_id`
/// 输入不同的标签 ⇒ 不同的摆放身份）。
///
/// 时值**不在**标签里：同一片段、同一音轨、同一起点是**同一次摆放**，改时值是
/// "改这一次摆放的长度"，不是凭空多出第二条摆放（重复提交同一起点但不同时值由
/// [`parse_placement`] 判成 `CONFLICT`，与"同身份不同内容的片段"同一口径）。
#[must_use]
pub fn placement_label(clip_id: &str, track_id: &str, start_tick: u64) -> String {
    format!("midi-placement:{clip_id}:{track_id}:{start_tick}")
}

/// 解析 `arguments.placement`，按 `placement.kind` 分发到三种**摆放编辑**。
///
/// | `kind` | 载荷 | 编译成 |
/// | :--- | :--- | :--- |
/// | 缺省 / `add` | `startTick?` / `durationTicks?` / `placementId?` / `muted?` | [`Op::AddClipPlacement`] |
/// | `move` | `placementId`（必填）+ `startTick`（必填 = **新**起点） | [`Op::MoveClipPlacement`] |
/// | `remove` | `placementId`（必填） | [`Op::RemoveClipPlacement`] |
///
/// 为什么有 `move` / `remove`：`f1098e2` 让 `create: true` 把材料**建**进池子，
/// `ff23302` 让 `add` 把材料**摆**上时间轴；到此为止工具面能**加**一条摆放，
/// 却**没有任何**工具能挪动或取走它 —— `Op::MoveClipPlacement` 与
/// `Op::RemoveClipPlacement` 在模型层早已实现（各自带自包含撤销载荷），
/// 渲染器也**真的**按 `track.clips` 出片，因此那两个能力在 17 个工具的面上
/// **不可达**：摆错位置只剩"整次调用撤销"一条路，而撤到那一步之前的编辑会一起丢。
/// 同族缺口的先例是 `probability`（`314d2fc`）与 `ratchet`/`microTimingTicks`
/// （`791a571`）—— 都是"模型/渲染器已经做到、工具面够不着"。
///
/// `placementId` 缺省派生**只**属于 `add`：派生一条新身份不可能命中一条已有摆放，
/// 因此 `move` / `remove` 缺它就是 [`require_placement_id`] 的响亮失败。
///
/// # Errors
///
/// - `placement` 不是对象 ⇒ `INVALID_PARAMETER_RANGE`；
/// - `kind` 不是字符串 / 不在 [`PLACEMENT_KINDS`] 里 ⇒ `INVALID_PARAMETER_RANGE`
///   （`reason = "unknownPlacementKind"`，`data` 列出支持集合）；
/// - 键不在本形态的词表里 ⇒ `INVALID_PARAMETER_RANGE`（见 [`reject_placement_fields`]）；
/// - `add` 形态的一切失败 ⇒ 见 [`parse_placement`]；
/// - `move` / `remove` 找不到那条摆放 ⇒ `ENTITY_NOT_FOUND`（`placementNotFound`）；
/// - `clipId` 与文档里那条摆放引用不一致 ⇒ `INVALID_PARAMETER_RANGE`
///   （`placementClipMismatch`）；
/// - `move` 的目标起点等于现值 ⇒ `CONFLICT`（`placementAlreadyAtStartTick`）——
///   没有可提交的改动，不制造一条空提案。
pub fn parse_placement_edit(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    arguments: &Map<String, Value>,
) -> Result<Option<PlacementEdit>, Fault> {
    let raw = some_or_return!(arguments.get(PLACEMENT_FIELD), Ok(None));
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 必须是对象, 实际收到 {raw}"))
    })?;
    let kind = match object.get(PLACEMENT_KIND_FIELD) {
        None => PLACEMENT_KIND_ADD,
        Some(value) => value.as_str().ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 必须是字符串, 实际收到 {value}"
                ), "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                    "supportedPlacementKinds": PLACEMENT_KINDS,)
        })?,
    };
    match kind {
        PLACEMENT_KIND_ADD => {
            Ok(parse_placement(project, track_id, clip_id, arguments)?.map(PlacementEdit::Add))
        }
        PLACEMENT_KIND_MOVE => {
            reject_placement_fields(object, PLACEMENT_MOVE_FIELDS, PLACEMENT_KIND_MOVE)?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_MOVE)?;
            let new_start_tick = some_or_return!(
                read_optional_u64(object, "startTick")?,
                Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_MOVE}` 形态必须给出 `startTick` \
                         (它是**目标**起点)"
                    ), "reason": "moveRequiresStartTick",
                        "field": format!("{PLACEMENT_FIELD}.startTick"),
                        "placementKind": PLACEMENT_KIND_MOVE,))
            );
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_MOVE,
            )?;
            if found.start_tick == new_start_tick {
                return Err(
                    fault_json!(conflict, format!("摆放 {placement_id} 的起点已经是 {new_start_tick}, 没有可提交的改动"), "reason": "placementAlreadyAtStartTick",
                        "placementKind": PLACEMENT_KIND_MOVE,
                        "trackId": track_id.to_canonical_string(),
                        "placementId": placement_id.to_canonical_string(),
                        "startTick": new_start_tick,
                        "hint": "幂等重放请用 `idempotencyKey`; 要挪到别处就给不同的 `startTick`",),
                );
            }
            Ok(Some(PlacementEdit::Move {
                placement_id,
                previous_start_tick: found.start_tick,
                new_start_tick,
            }))
        }
        PLACEMENT_KIND_REMOVE => {
            reject_placement_fields(object, PLACEMENT_REMOVE_FIELDS, PLACEMENT_KIND_REMOVE)?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_REMOVE)?;
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_REMOVE,
            )?;
            Ok(Some(PlacementEdit::Remove {
                placement_id,
                previous_placement: found,
            }))
        }
        PLACEMENT_KIND_RESIZE => {
            reject_placement_fields(object, PLACEMENT_RESIZE_FIELDS, PLACEMENT_KIND_RESIZE)?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_RESIZE)?;
            let new_duration_ticks = some_or_return!(
                read_optional_u64(object, "durationTicks")?,
                Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_RESIZE}` 形态必须给出 `durationTicks`"
                    ), "reason": "placementDurationTicksRequired",
                        "field": "placement.durationTicks",
                        "placementKind": PLACEMENT_KIND_RESIZE,))
            );
            if new_duration_ticks == 0 {
                return Err(
                    fault_json!(invalid_param, "摆放时长 `durationTicks` 必须 ≥ 1".to_owned(), "reason": "zeroPlacementDuration",
                        "field": "placement.durationTicks",
                        "value": new_duration_ticks,),
                );
            }
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_RESIZE,
            )?;
            Ok(Some(PlacementEdit::Resize {
                placement_id,
                old_duration_ticks: found.duration_ticks,
                new_duration_ticks,
            }))
        }
        PLACEMENT_KIND_SOURCE_START => {
            reject_placement_fields(
                object,
                &PLACEMENT_SOURCE_START_FIELDS,
                PLACEMENT_KIND_SOURCE_START,
            )?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_SOURCE_START)?;
            let source_start_samples = some_or_return!(
                read_optional_u64(object, SOURCE_START_SAMPLES_FIELD)?,
                Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_SOURCE_START}` 形态必须给出                          `{SOURCE_START_SAMPLES_FIELD}` (素材内起点, 帧)"
                    ), "reason": "sourceStartRequired",
                        "field": format!("{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}"),
                        "placementKind": PLACEMENT_KIND_SOURCE_START,))
            );
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_SOURCE_START,
            )?;
            let audio = project
                .clip_pool
                .get(clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }));
            if !audio {
                return Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}` 只对音频片段有意义;                          片段 {clip_id} 不是音频"
                    ), "reason": "sourceStartNotAudio",
                        "field": format!("{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}"),
                        "clipId": clip_id.to_canonical_string(),
                        "placementKind": PLACEMENT_KIND_SOURCE_START,));
            }
            if found.source_start_samples == Some(source_start_samples) {
                return Err(fault_json!(conflict, format!(
                        "摆放 {placement_id} 的素材内起点已经是 {source_start_samples}, 没有可提交的改动"
                    ), "reason": "placementAlreadyAtSourceStart",
                        "placementKind": PLACEMENT_KIND_SOURCE_START,
                        "trackId": track_id.to_canonical_string(),
                        "placementId": placement_id.to_canonical_string(),
                        "sourceStartSamples": source_start_samples,));
            }
            Ok(Some(PlacementEdit::SourceStart {
                placement_id,
                previous_placement: found,
                source_start_samples,
            }))
        }
        other => Err(
            fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 不支持 `{other}`"), "reason": "unknownPlacementKind",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                "value": other,
                "supportedPlacementKinds": PLACEMENT_KINDS,
                "hint": "缺省 `kind` 等价于 `add`; 未知形态响亮拒绝, 不静默按 add 处理",),
        ),
    }
}

/// 读 `placement.add` 自带的 `trackId`（可选；给了就是**放置目标轨**）。
///
/// `move` / `remove` 不吃这个键（轨道由已有摆放下定），返回 `Ok(None)` —— 它们的
/// 词表由 [`reject_placement_fields`] 把关，多给的 `trackId` 会被判
/// `placementFieldNotApplicable`。
///
/// # Errors
///
/// - `placement.trackId` 不是字符串 / 不是 ULID ⇒ `INVALID_PARAMETER_RANGE`；
/// - 与工具顶层 `trackId` 同时给出且不一致 ⇒ `INVALID_PARAMETER_RANGE`
///   （`reason = "placementTrackIdMismatch"`，`data` 点名两处身份）。
///   ⛔ 不静默取一：两处身份不一致的载荷说不清要摆到哪条轨。
pub fn placement_target_track(
    envelope: Option<&EntityId>,
    arguments: &Map<String, Value>,
) -> Result<Option<EntityId>, Fault> {
    let raw = some_or_return!(arguments.get(PLACEMENT_FIELD), Ok(None));
    let object = some_or_return!(raw.as_object(), Ok(None));
    let kind = object
        .get(PLACEMENT_KIND_FIELD)
        .and_then(Value::as_str)
        .unwrap_or(PLACEMENT_KIND_ADD);
    if kind != PLACEMENT_KIND_ADD {
        return Ok(None);
    }
    let value = some_or_return!(object.get(PLACEMENT_TARGET_TRACK_FIELD), Ok(None));
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` 必须是字符串, 实际收到 {value}"
            ), "reason": "invalidPlacementTrackId",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),)
    })?;
    let target = text.parse::<EntityId>().map_err(|error| {
        fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` 不是合法 ULID: {error}"), "reason": "invalidPlacementTrackId",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),
                "value": text,)
    })?;
    if let Some(envelope) = envelope
        && *envelope != target
    {
        return Err(fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` ({target}) 与顶层 `trackId` \
                 ({envelope}) 不一致: 两处身份必须指向同一条音轨, ⛔ 不静默取一"
            ), "reason": "placementTrackIdMismatch",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),
                "placementTrackId": target.to_canonical_string(),
                "envelopeTrackId": envelope.to_canonical_string(),
                "hint": "两处 trackId 指向不同音轨: 只写一处, 或让两处一致",));
    }
    Ok(Some(target))
}

/// 解析 `placement` 的 **`add` 形态**（缺省 = 对象不在场 ⇒ `None` ⇒ 不摆放 =
/// 逐字节等于旧行为）。
///
/// ⚠ `create: true` 的那条路走 [`parse_placement_for_create`]：材料还没进池子，
/// 因此不能在这里查 `clip_pool`。两者的字段解析与校验共用 [`build_placement`]。
///
/// ```json
/// {"placement": {"startTick": 0, "durationTicks": 3840,
///                "placementId": "<可选 26 字符 ULID>", "muted": false,
///                "loopEnabled": true, "loopStartTick": 0, "loopEndTick": 960}}
/// ```
///
/// 七个内容键全部**可选**：`startTick` 缺省 0；`durationTicks` 缺省由片段内容推导；
/// `placementId` 缺省由 [`placement_label`] 确定性派生；`muted` 缺省 `false`；
/// `loopEnabled` 缺省 `false`；`loopStartTick` 缺省 0；`loopEndTick` 在启用时
/// 缺省 = 片段内容长度（推不出时 = `durationTicks`）。
///
/// ⭐ `#241`：`loopEnabled: true` + `durationTicks = N * (loopEndTick - loopStartTick)`
/// ⇒ 渲染器把循环区间**真的展开 N 遍**（语义唯一一份在 `crate::domain::render`
/// 的 `ClipPlacement::loop_repeat`）。给区间却不给 `loopEnabled: true` 是自相矛盾的载荷
/// （`placementFieldNotApplicable`：字段已知、但在这个形态下不适用），响亮拒绝。
/// `kind` 可写可不写；写了必须是 [`PLACEMENT_KIND_ADD`]（其余形态由
/// [`parse_placement_edit`] 分发，不走本函数）。
///
/// 三条刻意设成**响亮失败**的口径（绝不静默降级）：
///
/// | 情形 | 结果 |
/// | :--- | :--- |
/// | `placement` 对象里有 [`PLACEMENT_ADD_FIELDS`] 之外的键 | `INVALID_PARAMETER_RANGE`（`reason = "unknownPlacementField"`，列出支持集合） |
/// | `durationTicks` 缺省、而片段**推不出**长度（非 MIDI 片段 / 空 MIDI 片段） | `INVALID_PARAMETER_RANGE`（`reason = "durationNotDerivable"`）—— 不猜一个假长度 |
/// | 目标音轨上**已经有**这个摆放身份 | `CONFLICT`（逐字段相同 ⇒ `reason = "placementAlreadyExists"`；内容不同 ⇒ `reason = "placementIdConflict"`） |
///
/// # Errors
///
/// - `placement` 不是对象 / 键类型不对 / `placementId` 不是 ULID → `INVALID_PARAMETER_RANGE`；
/// - 音轨不存在 → `TRACK_NOT_FOUND`；片段不存在 → `CLIP_NOT_FOUND`；
/// - `durationTicks == 0` → `INVALID_PARAMETER_RANGE`（模型拒绝零时值的摆放）；
/// - 摆放身份已被占用 → `CONFLICT`；
/// - 模型层 [`ClipPlacement::validate`] 失败 → [`from_model`] 给出的契约码。
pub fn parse_placement(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    arguments: &Map<String, Value>,
) -> Result<Option<ClipPlacement>, Fault> {
    let raw = some_or_return!(arguments.get(PLACEMENT_FIELD), Ok(None));
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 必须是对象, 实际收到 {raw}"))
    })?;
    reject_placement_fields(object, PLACEMENT_ADD_FIELDS, PLACEMENT_KIND_ADD)?;
    // T-FIX-709: `placement.trackId` 给出时它就是放置目标（与顶层不一致已在
    // `placement_target_track` 里响亮拒绝）。缺省沿用顶层身份。
    let resolved_track = placement_target_track(Some(track_id), arguments)?.unwrap_or(*track_id);
    let track_id = &resolved_track;
    // 目标音轨与片段都必须**真的存在**：摆放是"把已有材料放到已有轨道上"，
    // 两个端点缺一个都不是一次摆放（`compile` 的编辑路径有同一对前置条件）。
    //
    // ⚠ 音轨句柄**只查一次**并留到函数末尾（摆放身份的占用判定要读它的 `clips`）：
    // 同一处检查写两遍时，删掉前一处**没有任何判据会变红**（实测：注入后全绿）
    // —— 那种守卫是"看起来在守"的装饰，不留。
    let track = project
        .track(track_id)
        .map_err(|error| from_model("摆放的目标音轨", &error))?;
    let entry = project
        .clip_pool
        .get(clip_id)
        .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;

    // 片段内容自己的长度（MIDI = 最后一个音符的结束 tick）；音频片段/空片段 = `None`。
    // 它有两个用途：`durationTicks` 的缺省、以及 `loopEndTick` 的缺省。
    let content_extent = entry.content.notes().and_then(|notes| {
        notes
            .values()
            .map(|note| note.start_tick.saturating_add(note.duration_ticks))
            .max()
    });
    Ok(Some(build_placement(
        object,
        track_id,
        track,
        clip_id,
        content_extent,
        entry.content.notes().is_some(),
        matches!(entry.content, ClipContent::Audio { .. }),
    )?))
}

/// 解析 `create: true` 与 `placement` **同给**时的摆放（`ADR-0018` D1）。
///
/// 与 [`parse_placement`] 的唯一差别是**材料还没进池子**：`clipId` 是本次调用
/// 即将新建的身份，因此不查 `clip_pool`，`durationTicks` 的缺省改由
/// `ops` 里全部 `NoteOp::Add` 的最大结束 tick 推导（新片段的内容就是它们）。
/// 其余字段（`startTick` / `placementId` / `muted` / 循环旋钮）与校验口径
/// 全部复用同一份 [`build_placement`]。
///
/// # Errors
///
/// - `placement` 不在场 / 不是对象 / 键不在 [`PLACEMENT_ADD_FIELDS`] ⇒ `INVALID_PARAMETER_RANGE`；
/// - `placement.kind` 不是 `add`（或省略）⇒ `INVALID_PARAMETER_RANGE`
///   （`reason = "createPlacementKindMustBeAdd"`）；
/// - 目标音轨不存在 ⇒ `TRACK_NOT_FOUND`；
/// - 没有音符可推导长度且未显式给 `durationTicks` ⇒ `INVALID_PARAMETER_RANGE`
///   （`reason = "durationNotDerivable"`）；
/// - 其余同 [`build_placement`]（零时值、摆放身份冲突、模型 `validate` 失败）。
pub fn parse_placement_for_create(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    arguments: &Map<String, Value>,
) -> Result<ClipPlacement, Fault> {
    let raw = arguments
        .get(PLACEMENT_FIELD)
        .ok_or_else(|| Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 不在场")))?;
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 必须是对象, 实际收到 {raw}"))
    })?;
    reject_placement_fields(object, PLACEMENT_ADD_FIELDS, PLACEMENT_KIND_ADD)?;
    // T-FIX-709: `placement.trackId` 与顶层不一致时已在 helper 里响亮拒绝。
    let resolved_track = placement_target_track(Some(track_id), arguments)?.unwrap_or(*track_id);
    let track_id = &resolved_track;
    if let Some(value) = object.get(PLACEMENT_KIND_FIELD) {
        let kind = value.as_str().ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 必须是字符串, 实际收到 {value}"
                ), "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                    "supportedPlacementKinds": [PLACEMENT_KIND_ADD],)
        })?;
        if kind != PLACEMENT_KIND_ADD {
            return Err(fault_json!(invalid_param, format!(
                    "`create: true` 时 `{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 只能是 \
                     `{PLACEMENT_KIND_ADD}`: 新片段还没有可平移 / 取走的摆放"
                ), "reason": "createPlacementKindMustBeAdd",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                    "placementKind": kind,
                    "supportedPlacementKinds": [PLACEMENT_KIND_ADD],
                    "hint": "去掉 `kind` (缺省即 `add`), 或改成 `add`; `move`/`remove` 要等片段已摆放",));
        }
    }
    let track = project
        .track(track_id)
        .map_err(|error| from_model("摆放的目标音轨", &error))?;
    let content_extent = ops
        .iter()
        .filter_map(|op| match op {
            NoteOp::Add { note } => Some(note.start_tick.saturating_add(note.duration_ticks)),
            _ => None,
        })
        .max();
    // `create: true` 同给时，材料就是本次 `ops` 里的音符 ⇒ 一定是 MIDI 片段，
    // fade 在这里同样不适用（响亮拒绝，不写一个永远不生效的旋钮）。
    build_placement(
        object,
        track_id,
        track,
        clip_id,
        content_extent,
        true,
        false,
    )
}

/// `add` 形态的**共同构造器**：`parse_placement`（材料已在池里）与
/// `parse_placement_for_create`（材料本次新建）共用这一份字段解析与校验。
///
/// `content_extent` 是片段内容自己的长度（MIDI = 最后一个音符的结束 tick；
/// 推不出 = `None`）；`is_midi` 只用于 `durationNotDerivable` 的结构化 `data`。
fn build_placement(
    object: &Map<String, Value>,
    track_id: &EntityId,
    track: &TrackV3,
    clip_id: &EntityId,
    content_extent: Option<u64>,
    is_midi: bool,
    is_audio: bool,
) -> Result<ClipPlacement, Fault> {
    reject_fade_on_non_audio_clip(object, clip_id, is_audio)?;
    let start_tick = read_optional_u64(object, "startTick")?.unwrap_or(0);
    let duration_ticks = match read_optional_u64(object, "durationTicks")? {
        Some(0) => {
            return Err(
                fault_json!(invalid_param, "`placement.durationTicks` 必须 >= 1 (模型层拒绝零时值的摆放)", "field": format!("{PLACEMENT_FIELD}.durationTicks"),
                    "value": 0,),
            );
        }
        Some(value) => value,
        // 缺省 = 片段内容自己的长度（MIDI 片段 = 最后一个音符的结束 tick）。
        // **推不出就不猜**：非 MIDI 片段（音频片段由 `yeban_import_audio` 的
        // `durationTicks` 承载，那里的时值来自素材帧数）与空 MIDI 片段都必须显式给。
        None => match content_extent {
            Some(extent) if extent > 0 => extent,
            _ => {
                return Err(
                    fault_json!(invalid_param, "这个片段推不出长度 (非 MIDI 片段或空 MIDI 片段) ⇒ 必须显式给出 \
                     `placement.durationTicks`", "reason": "durationNotDerivable",
                        "field": format!("{PLACEMENT_FIELD}.durationTicks"),
                        "clipId": clip_id.to_canonical_string(),
                        "isMidi": is_midi,),
                );
            }
        },
    };
    // ⭐ `#241`：循环旋钮。只搬字面值进 `LoopConfig`；展开语义在渲染层唯一一份。
    let loop_enabled = read_optional_bool(object, LOOP_ENABLED_FIELD)?.unwrap_or(false);
    let loop_start_tick = read_optional_u64(object, LOOP_START_TICK_FIELD)?.unwrap_or(0);
    let loop_end_tick = read_optional_u64(object, LOOP_END_TICK_FIELD)?;
    if !loop_enabled
        && (object.contains_key(LOOP_START_TICK_FIELD) || object.contains_key(LOOP_END_TICK_FIELD))
    {
        // 与 `reject_placement_fields` 同一句：字段**已知**，但在"循环关闭"这个
        // 形态下不适用。复用既有 `reason`（不新增一个词表外的值）。
        let reason = "placementFieldNotApplicable";
        return Err(fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{LOOP_START_TICK_FIELD}` / `{LOOP_END_TICK_FIELD}` 只在 \
                 `{LOOP_ENABLED_FIELD}: true` 时有意义"
            ), "reason": reason,
                "field": format!("{PLACEMENT_FIELD}.{LOOP_START_TICK_FIELD}"),
                "placementKind": PLACEMENT_KIND_ADD,
                "supportedPlacementFields": [
                    "startTick",
                    "durationTicks",
                    "placementId",
                    "muted",
                ],
                "hint": "给 `loopEnabled: true` 与循环区间; 关闭循环就别给区间（不静默丢弃）",));
    }
    let loop_end_tick = match loop_end_tick {
        Some(value) => value,
        // 启用但没给终点 ⇒ 缺省为片段内容长度（"整段循环"）；推不出就取摆放跨度
        // （此时区间恰好覆盖 ⇒ 单遍，除非调用方另外把 `durationTicks` 拉长）。
        None if loop_enabled => content_extent.unwrap_or(duration_ticks),
        None => 0,
    };
    let placement_id = match object.get("placementId") {
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg("`placement.placementId` 必须是 26 字符 ULID 字符串")
            })?;
            EntityId::from_str(text).map_err(|error| {
                Fault::invalid_param_msg(format!("`placement.placementId` 不是合法 ULID: {error}"))
            })?
        }
        None => deterministic_id(&placement_label(
            &clip_id.to_canonical_string(),
            &track_id.to_canonical_string(),
            start_tick,
        )),
    };
    let placement = ClipPlacement {
        id: placement_id,
        clip_id: *clip_id,
        start_tick,
        duration_ticks,
        // 循环配置是模型的**必需**子结构 [ADR-0001 D43]：缺省 = 关闭（不重复）。
        // ⭐ `#241`：渲染器**真的**展开它（`#246` 起由 `yeban_model::ClipPlacement::loop_repeat` 决定），所以这个旋钮可以暴露。
        loop_config: LoopConfig {
            enabled: loop_enabled,
            start_tick: loop_start_tick,
            end_tick: loop_end_tick,
        },
        muted: read_optional_bool(object, "muted")?.unwrap_or(false),
        offset_samples: None,
        fade_in_ticks: read_optional_u64(object, FADE_IN_TICKS_FIELD)?,
        fade_out_ticks: read_optional_u64(object, FADE_OUT_TICKS_FIELD)?,
        source_start_samples: match read_optional_u64(object, SOURCE_START_SAMPLES_FIELD)? {
            Some(value) => {
                if !is_audio {
                    return Err(fault_json!(invalid_param, format!(
                            "`{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}` 只对音频片段有意义; 片段 {clip_id} 不是音频"
                        ), "reason": "sourceStartNotAudio",
                            "field": format!("{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}"),
                            "clipId": clip_id.to_canonical_string(),
                            "hint": "素材内起点只改音频片段的读取位置; MIDI 片段删掉这个键",));
                }
                Some(value)
            }
            None => None,
        },
    };
    placement
        .validate()
        .map_err(|error| from_model("摆放校验", &error))?;
    // 摆放身份在**目标音轨**的 `clips` 里必须还没有被占用：`AddClipPlacement`
    // 的前置条件拒绝重复身份，在这里先判一次才能给出 `field`/`reason` 的结构化 `data`
    // （与 `compile_create` 的 `clipAlreadyExists` 同一口径）。
    match track.clips.get(&placement.id) {
        None => {}
        Some(existing) if *existing == placement => {
            return Err(fault_json!(conflict, format!(
                    "音轨 {track_id} 上已经有这条摆放 {} (逐字段相同), 没有可提交的改动",
                    placement.id
                ), "reason": "placementAlreadyExists",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string(),
                    "hint": "幂等重放请用 `idempotencyKey`; 要挪位置就换 `placement.startTick`",));
        }
        Some(existing) => {
            return Err(fault_json!(conflict, format!(
                    "音轨 {track_id} 上已有摆放身份 {}, 但内容不同",
                    placement.id
                ), "reason": "placementIdConflict",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string(),
                    "existing": serde_json::to_value(existing).unwrap_or(Value::Null),
                    "requested": serde_json::to_value(placement).unwrap_or(Value::Null),
                    "hint": "换一个 `placement.placementId`/`startTick`, 或给出逐字段相同的载荷",));
        }
    }
    Ok(placement)
}

/// 收 `fadeInTicks` / `fadeOutTicks` 之前先问一句"这个片段真能被 fade 吗"。
///
/// ⚠ **等功率包络只长在音频路径上**：`crates/yeban-app/src/audio_clip.rs`、
/// `crates/yeban-engine/src/audio_clip.rs` 与 `domain::render` 的 `AudioClipSource`
/// 三处读 `fade_in_ticks` / `fade_out_ticks`；`ClipContent::Midi` 的排程路径
/// **没有任何一处**读这两个字段。
/// ⇒ 给 MIDI / 乐器片段写 fade 只会持久化一个**永远不生效**的旋钮（T-FIX-374 的
/// 字段接住了、渲染静默忽略），那正是本单要堵的静默。
///
/// 复用既有 `placementFieldNotApplicable`（"字段已知、但这个目标上不适用"，
/// 与"循环关闭时给区间"同一口径），不新增词表外的 `reason`。
///
/// # Errors
///
/// 非音频片段带 `fadeInTicks` / `fadeOutTicks` ⇒ `INVALID_PARAMETER_RANGE`，
/// `data` 带 `field`（按出现顺序取第一个）、`reason`、`clipId`、`clipContent`
/// （`"midi"`）与 `hint`。
fn reject_fade_on_non_audio_clip(
    object: &Map<String, Value>,
    clip_id: &EntityId,
    is_audio: bool,
) -> Result<(), Fault> {
    if is_audio {
        return Ok(());
    }
    let field = some_or_return!(
        [FADE_IN_TICKS_FIELD, FADE_OUT_TICKS_FIELD]
            .into_iter()
            .find(|field| object.contains_key(*field)),
        Ok(())
    );
    Err(fault_json!(invalid_param, format!(
            "`{PLACEMENT_FIELD}.{field}` 只适用于**音频**片段: 这个片段是 MIDI/乐器内容, \
             渲染路径根本不读 fade (放进来只会持久化一个永远不生效的旋钮)"
        ), "reason": "placementFieldNotApplicable",
            "field": format!("{PLACEMENT_FIELD}.{field}"),
            "placementKind": PLACEMENT_KIND_ADD,
            "clipId": clip_id.to_canonical_string(),
            "clipContent": "midi",
            "supportedPlacementFields": [
                "startTick",
                "durationTicks",
                "placementId",
                "muted",
                "loopEnabled",
                "loopStartTick",
                "loopEndTick",
            ],
            "hint": "去掉 fade 键（MIDI 片段没有可淡的音频包络）；要淡入淡出就把音频片段摆上来",))
}

/// 拒绝 `placement` 对象里 `allowed` 之外的键（与 [`reject_unknown_note_fields`]
/// 同一口径：拼错/不支持的键一律响亮拒绝，绝不静默丢弃）。
///
/// 两种"不在 `allowed` 里"被**分开**报（`kind` 由 `kind` 参数如实带出）：
///
/// | 情形 | `reason` |
/// | :--- | :--- |
/// | 键不在**任何**形态的词表里（拼错 / 根本不支持，例如 `repeatCount`） | `unknownPlacementField` |
/// | 键在别的形态里合法、但**本**形态不适用（例如 `move` 里的 `muted`） | `placementFieldNotApplicable` |
///
/// 分开的理由：把"这个形态改不了静音"报成"静音不是一个键"会让调用方去猜一个不存在的
/// 替代写法。
///
/// 键序是确定性的（`serde_json::Map` 在本 crate 的 feature 集合下是 `BTreeMap`），
/// 因此同一个非法载荷每次报的是**同一个** `field` —— 判据可以逐字钉住它。
///
/// # Errors
///
/// 出现不属于 `allowed` 的键 ⇒ `INVALID_PARAMETER_RANGE`，`data` 带 `field`
/// （第一个这样的键）、`reason`、`placementKind`、`supportedPlacementFields`
/// （本形态的 `allowed`）与 `hint`。
fn reject_placement_fields(
    object: &Map<String, Value>,
    allowed: &[&str],
    kind: &str,
) -> Result<(), Fault> {
    let unknown = some_or_return!(
        object.keys().find(|key| !allowed.contains(&key.as_str())),
        Ok(())
    );
    let known_in_another_shape =
        !allowed.contains(&unknown.as_str()) && PLACEMENT_ADD_FIELDS.contains(&unknown.as_str());
    let reason = if known_in_another_shape {
        "placementFieldNotApplicable"
    } else {
        "unknownPlacementField"
    };
    Err(fault_json!(invalid_param, format!(
            "`{PLACEMENT_FIELD}` 的 `{kind}` 形态不接受字段 `{unknown}` \
             (不是可选项缺失, 而是拼写/不支持/本形态不适用)"
        ), "reason": reason,
            "field": unknown,
            "placementKind": kind,
            "supportedPlacementFields": allowed,
            "hint": "未知键不静默忽略: 去掉它, 或改用 supportedPlacementFields 里的字段",))
}

/// 读 `placement.placementId`（**必填** ULID；缺失 / 非字符串 / 不是 ULID 都拒绝）。
///
/// `move` / `remove` 两个形态都要指名一条**已经存在**的摆放，因此身份是必填的 ——
/// 缺省派生（[`placement_label`]）**只**属于 `add` 形态：派生一条新身份不可能命中
/// 一条已有摆放。
///
/// # Errors
///
/// 缺失 ⇒ `INVALID_PARAMETER_RANGE`（`reason = "{kind}RequiresPlacementId"`）；
/// 形状不对 ⇒ `INVALID_PARAMETER_RANGE`。
fn require_placement_id(object: &Map<String, Value>, kind: &str) -> Result<EntityId, Fault> {
    let Some(value) = object.get("placementId") else {
        return Err(match kind {
            "move" => {
                fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}` 的 `{kind}` 形态必须给出 `placementId`"), "reason": "moveRequiresPlacementId",
                    "field": format!("{PLACEMENT_FIELD}.placementId"),
                    "placementKind": kind,
                    "hint": "`placementId` 缺省派生只属于 `add` 形态; `move`/`remove` 必须指名已有摆放",)
            }
            _ => {
                fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}` 的 `{kind}` 形态必须给出 `placementId`"), "reason": "removeRequiresPlacementId",
                    "field": format!("{PLACEMENT_FIELD}.placementId"),
                    "placementKind": kind,
                    "hint": "`placementId` 缺省派生只属于 `add` 形态; `move`/`remove` 必须指名已有摆放",)
            }
        });
    };
    let text = value.as_str().ok_or_else(|| {
        Fault::invalid_param_msg("`placement.placementId` 必须是 26 字符 ULID 字符串")
    })?;
    EntityId::from_str(text).map_err(|error| {
        Fault::invalid_param_msg(format!("`placement.placementId` 不是合法 ULID: {error}"))
    })
}

/// 在目标音轨上找出 `placement_id` 这条**已经存在**的摆放，并核对调用方报的 `clip_id`。
///
/// `clipId` 是 `yeban_edit_notes` 的**必填**实参（`§7.2` 的参数表），因此 `move` /
/// `remove` 也要求调用方把它写出来；它与文档里那条摆放的 `clip_id` **必须一致** ——
/// 不一致说明调用方手上的摆放和文档里的不是同一条，这时**不**猜、也**不**静默改用文档
/// 里的那一条，而是响亮失败（`reason = "placementClipMismatch"`）。
///
/// # Errors
///
/// - 音轨不存在 ⇒ `TRACK_NOT_FOUND`；
/// - 该音轨上没有这条摆放 ⇒ `ENTITY_NOT_FOUND`（`reason = "placementNotFound"`）；
/// - `clipId` 与文档不一致 ⇒ `INVALID_PARAMETER_RANGE`（`reason = "placementClipMismatch"`）。
fn existing_placement(
    project: &YebanProjectV1,
    track_id: &EntityId,
    placement_id: &EntityId,
    clip_id: &EntityId,
    kind: &str,
) -> Result<ClipPlacement, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("摆放编辑的目标音轨", &error))?;
    let Some(found) = track.clips.get(placement_id) else {
        return Err(
            fault_json!(entity_not_found, format!("音轨 {track_id} 上没有摆放 {placement_id}"), "reason": "placementNotFound",
                "placementKind": kind,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "placementCount": track.clips.len(),
                "hint": "`add` 形态才是新建; `move`/`remove` 只能作用在**已有**的摆放上",),
        );
    };
    if found.clip_id != *clip_id {
        return Err(fault_json!(invalid_param, format!(
                "摆放 {placement_id} 引用的是片段 {}, 不是调用方给出的 `clipId` {clip_id}",
                found.clip_id
            ), "reason": "placementClipMismatch",
                "placementKind": kind,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "clipId": clip_id.to_canonical_string(),
                "placementClipId": found.clip_id.to_canonical_string(),));
    }
    Ok(*found)
}

/// 读一个**可选**的非负整数键（缺省 = `None`；负数、非整数、溢出都拒绝）。
///
/// 与 `import_audio` 的 `parse_optional_u64` 同一条口径（那里读的是顶层实参，名字不带
/// `placement.` 前缀，因此错误的措辞不同）。它只做 **JSON 形状**读取，不携带领域语义 ——
/// "时值必须非零""音轨必须存在"这类裁决分别在 [`parse_placement`] 与模型层。
fn read_optional_u64(object: &Map<String, Value>, field: &str) -> Result<Option<u64>, Fault> {
    let value = some_or_return!(object.get(field), Ok(None));
    value.as_u64().map(Some).ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PLACEMENT_FIELD}.{field}` 必须是非负整数, 实际收到 {value}"
        ))
    })
}

/// 读一个**可选**的千分比键（缺省 = `None`；非整数拒绝；越界用 `OutOfRange` +
/// 字段数据，`min`/`max` 照抄调用方给的界）。
fn read_optional_u16_bounded(
    object: &Map<String, Value>,
    field: &str,
    min: u16,
    max: u16,
) -> Result<Option<u16>, Fault> {
    let value = some_or_return!(read_optional_u64(object, field)?, Ok(None));
    if value < u64::from(min) || value > u64::from(max) {
        return Err(
            fault_json!(out_of_range, format!("`{field}` 越界: {value} 不在 {min}..={max}"), "field": field,
                "value": value,
                "min": min,
                "max": max,),
        );
    }
    Ok(Some(u16::try_from(value).unwrap_or(max)))
}

/// 读一个**可选**的布尔键（缺省 = `None`；非布尔拒绝）。
fn read_optional_bool(object: &Map<String, Value>, field: &str) -> Result<Option<bool>, Fault> {
    let value = some_or_return!(object.get(field), Ok(None));
    value.as_bool().map(Some).ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PLACEMENT_FIELD}.{field}` 必须是布尔值, 实际收到 {value}"
        ))
    })
}

/// 读一个**可选**的字符串键（缺省 = `None`；非字符串拒绝）。
fn read_optional_string(object: &Map<String, Value>, field: &str) -> Result<Option<String>, Fault> {
    let value = some_or_return!(object.get(field), Ok(None));
    value.as_str().map(str::to_owned).map(Some).ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{field}` 必须是字符串, 实际收到 {value}"))
    })
}

/// 峰值同时发声数（在 `[start, start + duration)` 上的最大重叠）。
#[must_use]
pub fn peak_polyphony(notes: impl IntoIterator<Item = (u64, u64)>) -> usize {
    let mut events: Vec<(u64, i64)> = Vec::new();
    for (start, duration) in notes {
        events.push((start, 1));
        events.push((start.saturating_add(duration), -1));
    }
    // 同一 tick 上"结束"排在"开始"之前: 首尾相接的两个音符不算重叠。
    events.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    let mut current = 0_i64;
    let mut peak = 0_i64;
    for (_, delta) in events {
        current += delta;
        peak = peak.max(current);
    }
    usize::try_from(peak).unwrap_or(usize::MAX)
}

/// 检查某片段在施加 `ops` **之后**的发声数（在克隆体上模拟，不改原文档）。
///
/// 这条路径**同时覆盖**两个形态：`ops` 是编辑操作时它读的是既有片段的新状态；
/// `ops` 是 [`compile_create`] 的那一条 `Op::AddClip` 时，模拟里新片段已经存在
/// ⇒ 读到的就是**新片段**的峰值。因此材料创建不需要第二份发声数检查。
///
/// # Errors
///
/// - 模拟时模型层失败 → [`from_model`] 给出的契约码；
/// - 超过 [`MAX_POLYPHONY`] → `OUT_OF_RANGE`（带 `peak` / `limit` / `clipId`）。
pub fn check_polyphony(
    project: &YebanProjectV1,
    clip_id: &EntityId,
    ops: &[Op],
) -> Result<usize, Fault> {
    let mut simulated = project.clone();
    for op in ops {
        op.apply(&mut simulated)
            .map_err(|error| from_model("音符操作模拟", &error))?;
    }
    let notes = simulated
        .clip_pool
        .get(clip_id)
        .and_then(|entry| entry.content.notes())
        .map(|notes| {
            notes
                .values()
                .map(|note| (note.start_tick, note.duration_ticks))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let peak = peak_polyphony(notes);
    if peak > MAX_POLYPHONY {
        return Err(
            fault_json!(out_of_range, format!("片段 {clip_id} 的发声数峰值 {peak} 超过上限 {MAX_POLYPHONY}"), "clipId": clip_id.to_canonical_string(), "peak": peak, "limit": MAX_POLYPHONY),
        );
    }
    Ok(peak)
}

/// 缺字段的统一错误。
///
/// `field` 同时进入人话 `message` 与机器可读 `data`：`data.reason` 固定为
/// `missingField`，`data.field` 点名实际缺失的键。调用方因此不必解析文案就能把
/// 「缺 `loopEnabled`」与「缺 `loopStartTick`」分开处理。
fn missing(field: &str, expected: &str) -> Fault {
    fault_json!(invalid_param, format!("缺少 `{field}`（期望 {expected}）"), "reason": "missingField", "field": field,)
}

/// 读 `0..=max` 的整数。
fn read_range(object: &Map<String, Value>, field: &str, min: u8, max: u8) -> Result<u8, Fault> {
    let value = object.get(field).ok_or_else(|| {
        fault_json!(invalid_param, format!("缺少 `{field}`（期望整数；合法值域 {min}..={max}）"), "field": field,
                "reason": "missingField",
                "min": min,
                "max": max,
                "expected": format!("integer in {min}..={max}"),
                "hint": format!("`{field}` 是必填整数，合法值域 {min}..={max}"),)
    })?;
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{field}` 必须是整数, 实际收到 {value}"))
    })?;
    if !(i64::from(min)..=i64::from(max)).contains(&number) {
        return Err(
            fault_json!(out_of_range, format!("`{field}` 越界: {number} 不在 {min}..={max}"), "field": field, "value": number, "min": min, "max": max),
        );
    }
    Ok(u8::try_from(number).unwrap_or(max))
}

/// 读非负整数。
fn read_u64(object: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    let value = object
        .get(field)
        .ok_or_else(|| missing(field, "非负整数"))?;
    value.as_u64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{field}` 必须是非负整数, 实际收到 {value}"))
    })
}

/// 读一个非负整数并收窄到 `usize`（下标类字段专用）。
///
/// 与 [`read_u64`] 的差别只有收窄那一步：`u64` 在 32 位平台上装不进 `usize`，
/// 静默截断会把 `slotIndex: 4294967296` 变成槽 0（写到**另一台设备**上）。
/// 越界因此是响亮失败（`INVALID_PARAMETER_RANGE`，`reason = "indexTooLarge"`）。
fn read_usize(object: &Map<String, Value>, field: &str) -> Result<usize, Fault> {
    let value = read_u64(object, field)?;
    usize::try_from(value).map_err(|_| {
        fault_json!(invalid_param, format!("`{field}` 超出本机 usize 表示范围: {value}"), "field": field,
                "reason": "indexTooLarge",
                "value": value,)
    })
}

/// 读 `i64`。
fn read_i64(object: &Map<String, Value>, field: &str) -> Result<i64, Fault> {
    let value = object.get(field).ok_or_else(|| missing(field, "整数"))?;
    value
        .as_i64()
        .ok_or_else(|| Fault::invalid_param_msg(format!("`{field}` 必须是整数, 实际收到 {value}")))
}

/// 读 `i8`。
fn read_i8(object: &Map<String, Value>, field: &str) -> Result<i8, Fault> {
    let number = read_i64(object, field)?;
    i8::try_from(number).map_err(|_| {
        fault_json!(out_of_range, format!("`{field}` 越界: {number} 不在 -128..=127"), "field": field, "value": number)
    })
}

/// 读一个**必填**的 `i32` 字段：缺键 ⇒ `missing`；非整数 ⇒ `INVALID_PARAMETER_RANGE`；
/// 出 `i32` ⇒ `OUT_OF_RANGE`（与 [`read_i8`] 同一口径）。
fn read_required_i32(object: &Map<String, Value>, field: &str) -> Result<i32, Fault> {
    let number = read_i64(object, field)?;
    i32::try_from(number).map_err(|_| {
        fault_json!(out_of_range, format!("`{field}` 越界: {number} 不在 -2147483648..=2147483647"), "field": field, "value": number)
    })
}

/// 读一个**可选**的 `i32` 字段：整键缺省 = `None`；给了则按 [`read_required_i32`] 读。
fn read_optional_i32(object: &Map<String, Value>, field: &str) -> Result<Option<i32>, Fault> {
    if !object.contains_key(field) {
        return Ok(None);
    }
    read_required_i32(object, field).map(Some)
}

/// 读一个**可选**的有限 `f64` 字段：整键缺省 = `None`；给了则按
/// [`read_required_finite_f64`] 读（非数 / 非有限一律响亮拒绝）。
fn read_optional_finite_f64(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<f64>, Fault> {
    if !object.contains_key(field) {
        return Ok(None);
    }
    read_required_finite_f64(object, field).map(Some)
}

/// 读一个**可选**的 `EntityId` 字段：整键缺省 = `None`（回退语义）；
/// 给了则按 [`read_id`] 逐字解析（非字符串 / 非法 ULID 都是响亮失败，⛔ 不静默忽略）。
///
/// ⚠ `null` **不是**"省略"：本层的可选一律是"缺键"，写 `null` 会撞 `read_id` 的
/// "必须是字符串"（与 `setScene` 的合并语义同口径 —— 猜调用方意思就是第二份语义）。
fn read_optional_id(object: &Map<String, Value>, field: &str) -> Result<Option<EntityId>, Fault> {
    if object.contains_key(field) {
        Ok(Some(read_id(object, field)?))
    } else {
        Ok(None)
    }
}

/// 读 `EntityId`。
fn read_id(object: &Map<String, Value>, field: &str) -> Result<EntityId, Fault> {
    let value = object
        .get(field)
        .ok_or_else(|| missing(field, "26 字符 ULID 字符串"))?;
    let text = value.as_str().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{field}` 必须是字符串, 实际收到 {value}"))
    })?;
    EntityId::from_str(text)
        .map_err(|error| Fault::invalid_param_msg(format!("`{field}` 不是合法 ULID: {error}")))
}
