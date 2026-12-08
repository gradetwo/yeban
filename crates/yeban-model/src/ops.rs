//! 强类型可逆领域操作日志 [ARCH-OPS-001, ROAD-M1-003]。
//!
//! 所有改变工程文档的动作都被捕获为不可变、强类型、**自包含逆操作**的 [`StampedOp`]。
//!
//! ## 三条设计约束
//!
//! 1. **实时 DSP 事件不是 Op**：`OpOrigin` 严格排除播放/自动化播放这类瞬态渲染流，
//!    数据模型只受版本化领域操作驱动（`ARCH-OPS-001`）。
//! 2. **删除类 Op 自带撤销载荷**：`DeleteNote` 携带 `previous_note`、`RemoveTrack`
//!    携带 `previous_track`…… 撤销因此**不需要**回放历史，单步撤销是 O(log n) 的。
//! 3. **可达性可判定**：[`Op::precondition`] 是只读的"本操作在当前文档上是否可应用"，
//!    [`Op::apply`] 先查前置条件再落盘，[`Op::invert`] 则用逆操作的前置条件反查
//!    "这个 Op 真的作用在这份文档上了吗" —— 于是撤销**不可能**被误打到错误的文档上。
//!
//! ## 规范缺口与裁决（已由 ADR-0001 留痕）
//!
//! 架构 §6.1 给出的 `Op` 全集**无法表达"删除曲式段落 / 删除场景"**：`SetSection`
//! 用 `old_section: Option<SectionV3>` 表示"新建"，但 `old_section == None` 时
//! 它的逆操作必须是删除，而全集里没有对应的变体 —— 这会让
//! `MUST-GATE-010`（状态树逆向幂等性）在"新建段落"这一步必然失败。
//! 因此本模块补上 [`Op::RemoveSection`] 与 [`Op::RemoveScene`] 两个变体，
//! 它们是 `SetSection { old_section: None }` / `SetScene { old_scene: None }` 的逆；
//! 裁决记录见 `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md`
//! **D12**（补两个删除变体，并把 `schemas/ops.schema.json` 的 `op.oneOf` 补齐到 23 个）
//! 与 **D13**（`origin` 改为 `oneOf`：6 个单元变体是纯字符串，
//! `McpProposal` 是外部标签对象，保留 `{proposal_id, agent_name}` 载荷）。
//! 更早的冲突实测留痕见 `docs/ledger/model-core-provenance.md`。
//!
//! **`McpEdit` 的契约（`line/origin-contract`，追平 `line/op-origin-mcp`）**：
//! `OpOrigin` 在 `line/op-origin-mcp` 新增了 [`OpOrigin::McpEdit`]（MCP 直接编辑的作者标签），
//! 而那条线禁改 `schemas/**` ⇒ 漂移当时由测试里的 `PENDING_CONTRACT_ORIGINS` 机械钉住。
//! 现在 `schemas/ops.schema.json` 的 `origin.oneOf` 已在**末尾**补上 `McpEdit` 对象分支
//! （`additionalProperties: false`，只许 `agent_name`），该清单因此清空。
//! **分支顺序不是契约**（⛔ 不要靠"必须放末尾"）：历史上两条判据曾**按下标**读 ——
//! `origin.oneOf[0]` 当单元枚举；把 `McpEdit` 插到 `[0]` 会让它们读到**错的形状**
//! （实测：106 passed / 3 failed）。⚠ 那个"挪动时要同步下标"的约定**⛔ 不是守卫**：
//! 顺序一变，按下标读会**静默**取到 `McpProposal`／`McpEdit` 分支而判据仍绿。
//! ⇒ 现已改成**按内容定位**（谁的 `enum` 是数组，谁就是单元分支；找不到即**响亮失败**），
//! 由 `origin_unit_branch_is_found_regardless_of_branch_order` 钉住顺序无关性。
//! ⚠ 唯一仍按**位置**读的是 `op.oneOf[*].required[0]`（每个分支只需一个变体键 ⇒ 与顺序无关）。
//! 追平原委与证据见 `docs/ledger/origin-contract-notes.md`。
//!
//! 本模块的契约一致性有两条**直接读契约文件**的判据（不手抄第二份事实源）：
//! `op_variants_match_ops_schema_exactly` 与
//! `origin_variants_match_ops_schema_origin_one_of`（另有
//! `mcp_edit_origin_shape_matches_its_contract_branch` 逐字段核对新分支的载荷）。

use serde::{Deserialize, Serialize};

use crate::error::ModelError;
use crate::ids::{AssetHash, EntityId};
use crate::music::{MidiNote, SlideConfig};
use crate::preset::TrackPresetState;
use crate::project::TrackKind;
use crate::project::{
    AssetMetadata, AutomationLane, AutomationPoint, AutomationTarget, ClipContent, ClipPlacement,
    ClipPoolEntry, DeviceDefinition, KeySignature, LaneChainDef, LoopConfig, MAX_BPM, MIN_BPM,
    PlaybackMarker, PluginBinding, ProjectAudioConfig, RoutingEdge, SamplerBinding, SceneV3,
    SectionV3, TakeGroup, TimeSignature, TrackV3, TransportConfig, YebanProjectV1,
    validate_lane_chains,
};

/// 操作来源 [ARCH-OPS-001]。
///
/// 严格排除实时 DSP 播放事件：自动化**播放**属于瞬态渲染流，
/// 绝不进入持久化 Op 日志。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum OpOrigin {
    /// 用户界面直接操作。
    UserUi,
    /// MIDI 硬件输入。
    MidiInput,
    /// MCP 代理提案（保留提案身份与代理名，便于审计与一键回滚定位）。
    McpProposal {
        /// 提案身份。
        proposal_id: EntityId,
        /// 提交提案的代理名。
        agent_name: String,
    },
    /// MCP 代理的**直接编辑**：工具在活跃工程上直接改一位并提交，**不创建提案**。
    ///
    /// 与 [`OpOrigin::McpProposal`] 的唯一区别就是"没有提案身份" —— 载荷因此只剩两档
    /// 共有的 `agent_name`。这条变体是对"来源标签必须如实"的补齐：在它出现之前，
    /// MCP 的直接编辑（`yeban_edit_automation` / `yeban_import_audio`）只能借
    /// [`OpOrigin::AutomationRecord`]（"自动化录制落盘"）与 [`OpOrigin::Import`]
    /// （"外部工程/格式导入"）—— 两档描述的都不是"代理直接改活跃工程"这件事。
    ///
    /// ⚠ **契约已追平**（`line/origin-contract`）：`schemas/ops.schema.json` 的
    /// `origin.oneOf` 末尾已有 `McpEdit` 对象分支（`additionalProperties: false`，
    /// 只许 `agent_name`）—— 与 [`OpOrigin::McpProposal`] 并列的第二个对象标签。
    /// 追平前这份漂移由测试里的 `PENDING_CONTRACT_ORIGINS` 机械钉住，现已清空；
    /// 逐字段对照与三条判据的真实要求见 `docs/ledger/origin-contract-notes.md`。
    McpEdit {
        /// 执行直接编辑的代理名。
        agent_name: String,
    },
    /// 撤销/重做自身产生的操作。
    UndoRedo,
    /// 自动化录制（录制结束后的**落盘**动作，不是实时播放）。
    AutomationRecord,
    /// 外部工程/格式导入。
    Import,
    /// 历史数据迁移器产生。
    Migration,
}

/// 带来源与时间戳的操作日志条目 [ARCH-OPS-001]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StampedOp {
    /// 操作来源。
    pub origin: OpOrigin,
    /// Unix 毫秒时间戳（由调用方提供，模型层不自取时钟以保证可测试性）。
    pub timestamp: u64,
    /// 领域操作本体。
    pub op: Op,
}

impl StampedOp {
    /// 构造一条带戳操作。
    #[must_use]
    pub const fn new(origin: OpOrigin, timestamp: u64, op: Op) -> Self {
        Self {
            origin,
            timestamp,
            op,
        }
    }

    /// 构造一条用户界面来源的操作。
    #[must_use]
    pub const fn user_ui(timestamp: u64, op: Op) -> Self {
        Self::new(OpOrigin::UserUi, timestamp, op)
    }

    /// 应用本体操作。
    ///
    /// # Errors
    ///
    /// 前置条件不成立时返回对应 [`ModelError`]。
    pub fn apply(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        self.op.apply(doc)
    }

    /// 应用本体操作的逆操作（单步撤销）。
    ///
    /// # Errors
    ///
    /// 逆操作不可构造或不可应用时返回对应 [`ModelError`]。
    pub fn apply_inverse(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        self.op.apply_inverse(doc)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 强类型可逆领域操作全集 [ARCH-OPS-001, ROAD-M1-003]。
///
/// 每个**删除/移除**类变体都自带 `previous_*` 撤销载荷，
/// 因此撤销不需要回溯历史，也不会因为历史分支被 GC 而失效。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Op {
    /// 在片段中插入音符。
    AddNote {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 被插入的音符。
        note: MidiNote,
    },
    /// 删除音符（自带撤销载荷）。
    DeleteNote {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 被删除的音符身份。
        note_id: EntityId,
        /// 删除前的完整音符。
        previous_note: MidiNote,
    },
    /// 平移音符（tick 与音高增量）。
    ///
    /// ⚠ **本变体是相对变换之一**（另一条是 [`Op::MoveDevice`]）：载荷是**增量**（`delta_*`）而不是旧值，
    /// 因此前置条件**无法**判定"这一遍是不是重复施加" —— 同一 `MoveNote` 连续施加两次
    /// 会把增量**再加一次**（对比 [`Op::MoveClipPlacement`]：那个携带 `old_start_tick`
    /// 与 `new_start_tick`，第二遍必然被前置条件拒绝）。
    ///
    /// 这是契约本身（字段形状由 `schemas/ops.schema.json` 规定，模型层改不动），
    /// 不是可以在这里修掉的缺陷；但它意味着**调用方不得盲目重试**同一 `MoveNote`。
    /// 工具面的重放由 `yeban-mcp` 的 `idempotencyKey` 缓存挡住（不是本 crate 的职责）。
    /// 该"唯一例外"由判据 `re_applying_the_same_op_is_rejected_and_leaves_the_document_byte_identical`
    /// 双向登记：谁把 `MoveNote` 改成绝对值形态，那条判据会要求同步更新登记表。
    MoveNote {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// tick 增量（可为负）。
        delta_tick: i64,
        /// 半音增量（可为负）。
        delta_pitch: i8,
    },
    /// 修改音符力度。
    ModifyNoteVelocity {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前力度。
        old_vel: u8,
        /// 修改后力度。
        new_vel: u8,
    },
    /// 设置音符的**时间位置**（起点 tick 与时值），不改任何其他字段。
    ///
    /// ⚠ **本变体补上了什么**：⭐ 在它出现之前，[`MidiNote::start_tick`] /
    /// [`MidiNote::duration_ticks`] **只能在 [`Op::AddNote`] 时**给定 ——
    /// [`Op::MoveNote`] 只按增量平移起点、⛔ 改不了时值，而"删 + 加"会在操作日志层
    /// 留下**两条** op，并要求调用方自己把音高 / 力度 / 概率 / 连击 / 微时序 / 滑音 /
    /// 弯音曲线等全部表现力字段抄一遍（漏抄一个就是**静默的表现力丢失**）。
    ///
    /// ⚠ **为何安全（完全可逆）**：⭐ 两个字段都是**标量** ⇒ 自带
    /// `old_start_tick` / `old_duration_ticks` 就能逐字节还原，⛔ 不读历史。
    /// 本变体**只写**这两个字段：⛔ 不碰 `id` / `pitch` / `velocity` / `probability` /
    /// `ratchet` / `micro_timing_ticks` / `slide` / `pitch_bend_curve` / `syllable` /
    /// `phonemes`。
    ///
    /// ⚠ **前置条件**：① 音轨与音符都必须存在；② 文档现值必须**逐字段**等于
    /// `old_start_tick` / `old_duration_ticks`（陈旧载荷 ⇒ [`ModelError::OpStateMismatch`]，
    /// 与 [`Op::ModifyNoteVelocity`] 同口径）；③ `new_duration_ticks` **必须 ≥ 1**
    /// （⭐ 复用 [`MidiNote::validate`] 已有的 [`ModelError::ZeroDuration`]，
    /// ⛔ 不自造新错误变体）。`new_start_tick` 是 `u64` 全域 —— 起点没有上界，
    /// 与 [`Op::AddNote`] 的口径一致。
    ///
    /// ⚠ **与摆放窗口的关系**：音符住在 `ClipPoolEntry::content` 里，播放时引擎把音符
    /// **裁剪到摆放区间** ⇒ 把时值拉长到超出摆放末端**不会**改写摆放，也⛔ 不会让
    /// 文档非法；要改摆放长度请用 [`Op::SetClipPlacementDuration`]。
    SetNoteTiming {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的起点 tick（来自当前文档）。
        old_start_tick: u64,
        /// 修改前的时值 tick（来自当前文档）。
        old_duration_ticks: u64,
        /// 修改后的起点 tick。
        new_start_tick: u64,
        /// 修改后的时值 tick（必须 ≥ 1）。
        new_duration_ticks: u64,
    },
    /// 设置一个**已有音符**的三个表现力字段（`probability` / `ratchet` /
    /// `micro_timing_ticks`，`[MODEL-AST-005]`）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ 这三个字段在**建音符时**由 [`Op::AddNote`] 的载荷收下，
    /// 而 `Op` 全集此前**没有任何变体写得进它们** ⇒ ⭐ **音符建得出、表情改不了**：
    /// 改一个概率只能"删 + 加"，而删除再添加会**换掉 `EntityId`** —— 概率触发的哈希
    /// 恰好只使用 `id`（见 [`MidiNote::triggers`]），所以那还会**改变触发结果**。
    /// 这是 `ARCH-OPS-001` 那一族的又一处（与 [`Op::SetNoteTiming`] /
    /// [`Op::SetClipGain`] 同型）。
    ///
    /// ⚠ **整体替换而不是逐字段**：三个字段是**一个作者选择**（照
    /// [`Op::SetTransportConfig`] 的同一条裁决）—— 拆成三条 `Op` 会让"撤销一步"只回退
    /// 其中一个字段、留下一个作者**从未选过**的组合 ⇒ 故这里是**一条** `Op`。
    ///
    /// ⚠ **三个 `old_*` 从当前文档读**（调用方声明的旧状态一律不被采信）；
    /// 相等判定：`probability` 是 `f32` ⇒ **逐位**（[`same_optional_f32`]，`-0.0` 与
    /// `0.0` 位不同 ⇒ 陈旧载荷必被拒）；`ratchet` / `micro_timing_ticks` 是整数 ⇒ `==`。
    ///
    /// ⚠ **值域照抄 [`MidiNote::validate`]**（⛔ 不发明）：`probability` ∈ `0.0..=1.0`
    /// 且有限（[`ModelError::ProbabilityOutOfRange`]）；`ratchet` ∈ `1..=16`
    /// （[`ModelError::RatchetOutOfRange`]）；`micro_timing_ticks` ∈ `-240..=240`
    /// （[`ModelError::MicroTimingOutOfRange`]）。`None` 是**一等状态**
    /// （必然触发／等价于 1／无偏移）⇒ 载荷里的 `None` ⛔ 不是"缺省"。
    ///
    /// ⚠ 本变体只写这三个字段：⛔ 不碰 `id` / `start_tick` / `duration_ticks` / `pitch` /
    /// `velocity` / `slide` / `pitch_bend_curve` / `syllable` / `phonemes`。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetClipGain`]），⛔ **不是**
    /// `previous_*`（那是 delete / remove 类的惯例）。
    SetNoteExpression {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的触发概率（`None` = 必然触发）。
        old_probability: Option<f32>,
        /// 修改前的连击次数（`None` = 等价于 1）。
        old_ratchet: Option<u8>,
        /// 修改前的微时值偏移（`None` = 无偏移）。
        old_micro_timing_ticks: Option<i16>,
        /// 修改后的触发概率（`None` = 清空 = 必然触发）。
        new_probability: Option<f32>,
        /// 修改后的连击次数（`None` = 清空 = 等价于 1）。
        new_ratchet: Option<u8>,
        /// 修改后的微时值偏移（`None` = 清空 = 无偏移）。
        new_micro_timing_ticks: Option<i16>,
    },
    /// 设置一个**已有音符**的**音高形状**（弯音曲线 ＋ 滑音），一条 `Op` 整体替换。
    ///
    /// ⚠ **本变体补上了什么**：⭐ 这两个字段在**建音符时**能由 [`Op::AddNote`] 的载荷
    /// 收下（`#311c` 起 `pitchBendCurve` / `slide` 是 `add.note` 的成员键），而 `Op` 全集
    /// 此前**没有任何变体写得进它们** ⇒ ⭐ **音符建得出、形状改不了**：改一条弯音曲线
    /// 只能"删 + 加"，而删除再添加会**换掉 `EntityId`** —— 概率触发的哈希恰好只使用
    /// `id`（见 [`MidiNote::triggers`]），所以那还会**改变触发结果**。这是
    /// `ARCH-OPS-001` 那一族的又一处（与 [`Op::SetNoteExpression`] /
    /// [`Op::SetNoteTiming`] 同型）。
    ///
    /// ⚠ **整体替换而不是逐字段**：弯音与滑音是**一个作者选择**（"这个音符的音高
    /// 形状"），照 [`Op::SetTransportConfig`] 的同一条裁决 —— 拆成两条 `Op` 会让
    /// "撤销一步"只回退其中一个字段、留下一个作者**从未选过**的组合 ⇒ 故这里是**一条**
    /// `Op`，两个字段一起移动。
    ///
    /// ⚠ **故意的不对称（字段类型本来就不对称）**：`MidiNote::pitch_bend_curve` 是普通
    /// `Vec`，所以"无弯音"**只有一种拼法 —— 空 `Vec`**，⛔ 不是 `None`；而
    /// `MidiNote::slide` 是 `Option`，`None` 是模型自己定义的一等状态（无滑音）。因此
    /// `new_bend` 的类型是 `Vec<(u64, i16)>`（⛔ **不是** `Option<Vec<…>>`）—— 若做成
    /// `Option`，同一件事会有两种拼法（`None` 与 `Some(vec![])`），而它们在
    /// `MidiNote` 上并不等价（后者序列化成 `[]`、前者不落盘）⇒ 载荷必须与模型字段
    /// 一一对应，只留一个"无弯音"的拼法。
    ///
    /// ⚠ **`old_*` 从当前文档读**：调用方声明的旧状态⛔ **不被采信** —— 模型前置条件
    /// 只拿它做**陈旧载荷**比较（[`ModelError::OpStateMismatch`]）；相等判定是模型字段
    /// 自己的 `==`（`SlideConfig` 与 `CurveType` 都是 `Copy + PartialEq + Eq`，
    /// `Vec<(u64, i16)>` 是值比较）⇒ 逐点、逐字段，⛔ 没有浮点逐位的问题（这里没有
    /// `f32` 字段）。
    ///
    /// ⚠ **值域照抄 [`MidiNote::validate`]**（⛔ 不自造新错误变体）：
    /// `slide.target_pitch` ∈ `0..=127`（[`ModelError::PitchOutOfRange`]）；
    /// `slide.duration_ticks` ≠ 0（[`ModelError::ZeroDuration`]）；
    /// 弯音 tick **严格**升序（[`ModelError::PitchBendTicksNotAscending`]）先于
    /// `cents` ∈ `±1200`（[`ModelError::PitchBendCentsOutOfRange`]）—— 即
    /// `ADR-0012` D7 的**顺序即优先级**，与 `MidiNote::validate` 同一份实现
    /// （[`crate::music::validate_pitch_bend_curve`]）。模型的相对顺序是
    /// **先滑音、后弯音**，本变体照抄。
    ///
    /// ⚠ 本变体只写这两个字段：⛔ 不碰 `id` / `start_tick` / `duration_ticks` /
    /// `pitch` / `velocity` / `probability` / `ratchet` / `micro_timing_ticks` /
    /// `syllable` / `phonemes`。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetNoteExpression`]），⛔ **不是**
    /// `previous_*`（那是 delete / remove 类的惯例）。
    SetNotePitchShape {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的弯音曲线（来自当前文档；空 `Vec` = 无弯音）。
        old_bend: Vec<(u64, i16)>,
        /// 修改前的滑音（来自当前文档；`None` = 无滑音）。
        old_slide: Option<SlideConfig>,
        /// 修改后的弯音曲线（空 `Vec` = 清空 = 无弯音；⛔ 没有第二种拼法）。
        new_bend: Vec<(u64, i16)>,
        /// 修改后的滑音（`None` = 清空 = 无滑音）。
        new_slide: Option<SlideConfig>,
    },
    /// 增删改**单个**弯音点（ADR-0019）。
    ///
    /// 为什么需要独立变体：[`Op::SetNotePitchShape`] 只能**整条重写**曲线，改一个点要
    /// 重传全部点，而"删掉一个点"只能靠"整条里没有那个 tick"表达 ⇒ 调用方必须先读回
    /// 整条曲线。本变体让调用方只描述**这一个**点。
    ///
    /// - `old_cents: None, new_cents: Some(cents)` ⇒ 在 `tick` 插入新点（该 tick 必须**没有**点）；
    /// - `old_cents: Some(old), new_cents: Some(new)` ⇒ 改 `tick` 处的值；
    /// - `old_cents: Some(old), new_cents: None` ⇒ 删除 `tick` 处的点；
    /// - `old_cents: None, new_cents: None` ⇒ 无意义 ⇒ [`ModelError::OpStateMismatch`]。
    ///
    /// 值域照抄 [`crate::music::validate_pitch_bend_curve`] 的 `cents` 那一半
    /// ([`ModelError::PitchBendCentsOutOfRange`])。⚠ 升序由**插入位置**保证：`commit`
    /// 用二分查找定位，⛔ 不重排、⛔ 不覆盖相邻点。
    SetNotePitchBendPoint {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 弯音点所在的 tick（**绝对** tick，与 `pitch_bend_curve` 的键同一坐标系）。
        tick: u64,
        /// 修改前的 `cents`（`None` 表示原先该 tick **没有**点）。
        old_cents: Option<i16>,
        /// 修改后的 `cents`（`None` 表示删除该 tick 的点）。
        new_cents: Option<i16>,
    },
    /// 在音轨时间轴上摆放片段。
    AddClipPlacement {
        /// 目标音轨。
        track_id: EntityId,
        /// 摆放内容。
        placement: ClipPlacement,
    },
    /// 移除摆放（自带撤销载荷）。
    RemoveClipPlacement {
        /// 目标音轨。
        track_id: EntityId,
        /// 摆放身份。
        placement_id: EntityId,
        /// 移除前的摆放。
        previous_placement: ClipPlacement,
    },
    /// 合并同一轨上**相邻、无重叠**的 MIDI 摆放（自带完整撤销载荷）。
    ///
    /// 本变体只做**摆放层**合并：把 `old_placements` 串成一条新的
    /// [`ClipPlacement`]（跨度 = 各段时长之和，⛔ 不允许空隙/重叠），并把它们
    /// 指向的 MIDI 音符按绝对 tick 平移进 `new_clip`。旧 `clip_pool` 条目不删
    /// （它们可能仍被其它摆放引用；删除会把撤销变成猜测），因此撤销只需：
    /// 移除新摆放、移除新池条目、按原顺序放回旧摆放 —— 文档逐字段还原。
    ///
    /// ## 前置条件（全部响亮拒绝）
    ///
    /// - `old_placements` 至少两条、身份唯一、都还在 `track_id` 的 `clips` 里；
    /// - 每条都是 MIDI 内容，且没有 loop / mute / fade / offset / source 起点；
    /// - 按起点排序后首尾相接（`prev.start + prev.duration == next.start`），
    ///   时长和等于新摆放的 `duration_ticks`；
    /// - 新摆放/新池条目的身份不与文档现有身份碰撞，新摆放 `clip_id == new_clip.id`；
    /// - 新池条目的音符**多重集**（忽略音符身份，按绝对 tick 投影）必须等于旧摆放
    ///   的并集；新摆放的跨度/起点必须等于旧摆放的聚合。
    ///
    /// ## 逆操作
    ///
    /// 结构逆是一个 [`Op::Batch`]：`RemoveClipPlacement` → `RemoveClip` →
    /// 按旧顺序的 `AddClipPlacement`。旧池条目从未被删，因此不需要重新 `AddClip`。
    MergeClipPlacements {
        /// 目标音轨。
        track_id: EntityId,
        /// 被合并的旧摆放（按起点排序；顺序也进入逆操作的放回顺序）。
        old_placements: Vec<ClipPlacement>,
        /// 合并后的新摆放。
        new_placement: ClipPlacement,
        /// 合并后的新片段池条目（MIDI）。
        new_clip: ClipPoolEntry,
    },
    /// 把片段放进片段池。
    ///
    /// 为什么必须有这个变体：`AddClipPlacement` 要求片段**已经在** `clip_pool` 里，
    /// 而在本变体出现之前**没有任何 `Op` 能把条目放进池子** ⇒ "新建一个片段"
    /// 在操作日志层不可表达（由 `line/tools-domain` 实测发现，见 ADR-0001 D27）。
    AddClip {
        /// 被新增的片段池条目。
        clip: ClipPoolEntry,
    },
    /// 从片段池移除片段（自带撤销载荷）。
    ///
    /// 前置条件：片段存在、且**没有任何摆放引用它**（否则那些摆放会悬空 → [`ModelError::ClipInUse`]）。
    RemoveClip {
        /// 片段身份。
        clip_id: EntityId,
        /// 移除前的完整条目。
        previous_clip: ClipPoolEntry,
    },
    /// 设置**片段池条目的显示名**（[`ClipPoolEntry::name`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`ClipPoolEntry::name` 在操作日志层
    /// 不可表达** —— 唯一的入口是 [`Op::AddClip`]（新建时把整个 `ClipPoolEntry` 交进去），
    /// 而它之后**没有任何 `Op` 能改名** ⇒ 改名只能"删 + 加"，⭐ 而 [`Op::RemoveClip`]
    /// 还要求**没有任何摆放引用它**（[`ModelError::ClipInUse`]）⇒ 调用方得先把该片段的
    /// **每一处摆放**拆掉、改完名再摆回去。这是 `ARCH-OPS-001` 那一族的又一处
    /// （与 `D27` 补 `AddClip`、[`Op::SetTrackName`]、[`Op::SetAuthor`] 的成因同型）。
    ///
    /// ⚠ **为何安全**：⭐ `name` 是**纯展示注记**、⛔ 无身份语义 —— 条目身份是
    /// [`ClipPoolEntry::id`]，而 `clip_pool` 的**键**就是那个 `id`
    /// （`BTreeMap<EntityId, ClipPoolEntry>`）⇒ ⭐ 改 `name` **不动键**、⛔ 不让任何
    /// 摆放（引用 `clip_id`）悬空。本变体只写这一个字段：⛔ 不碰 `id` / `content`，
    /// 也⛔ 不碰 `clip_pool` 的键集合与任何摆放。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTrackName`] / [`Op::SetAuthor`]），
    /// ⛔ **不是** `previous_*`（那是 delete/remove 类的惯例，见 [`Op::RemoveClip`]）。
    SetClipName {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的显示名。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// 设置**音频片段的增益**（`ClipContent::Audio::gain_db`，单位 dB）。
    ///
    /// ⚠ **本变体补上了什么**：`gain_db` 在创建时由 `yeban_import_audio` 的
    /// `gainDb` 写一次（`crates/yeban-mcp/src/domain/import_audio.rs:396` 解析、
    /// `:501` 落进 `ClipContent::Audio`），而 `Op` 全集此前**没有任何变体写得进它**
    /// ⇒ ⭐ **音频片段建得出、增益改不了**。这是 `ARCH-OPS-001` 那一族的又一处
    /// （与 [`Op::SetClipName`] / [`Op::SetTitle`] 同型）。
    ///
    /// ⚠ **寻址与内容类型门**：目标由载荷自带的 `clip_id`（`clip_pool` 的键）给出。
    /// 片段必须**存在**（[`ModelError::ClipNotFound`]）且内容必须是
    /// `ClipContent::Audio`，否则 [`ModelError::ClipContentKindMismatch`] ——
    /// MIDI 片段没有 `gain_db` 可读，**⛔ 不 panic、⛔ 不静默**。
    ///
    /// ⚠ **值域照抄现状**：`ClipContent::validate` 对 `gain_db` **只**查有限性
    /// （字段名 `clip.audio.gain_db`，`crates/yeban-model/src/project.rs:1040-1047`），
    /// **没有任何 min/max、没有 dB 上下限** ⇒ 本变体收**任意有限 `f32`**，
    /// ⛔ 不发明范围；非有限（NaN/±Inf）由前置条件拒（[`ModelError::NonFiniteValue`]）。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetRoutingGain`] /
    /// [`Op::SetClipName`]），⛔ **不是** `previous_*`；`f32` 的比较是**逐位**的
    /// （`same_f32`，`-0.0` 与 `0.0` 位不同 ⇒ 陈旧载荷一律 `OpStateMismatch`）。
    SetClipGain {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的增益 (dB)。
        old_gain_db: f32,
        /// 修改后的增益 (dB)。
        new_gain_db: f32,
    },
    /// 设置**音频片段的弹性参数**（`ClipContent::Audio::stretch_ratio` /
    /// `pitch_shift_cents`）。
    ///
    /// 两项都是片段级恒定值：拉伸比只改时长（音高不变），音高移动只改基频
    /// （时长不变）。寻址与内容类型门照 [`Op::SetClipGain`]：目标必须是
    /// `clip_pool` 里存在的**音频**片段，MIDI 片段 ⇒
    /// [`ModelError::ClipContentKindMismatch`]。
    ///
    /// 四个旧/新值都是裸 `f32`（逐位比较，`-0.0` 与 `0.0` 位不同 ⇒ 陈旧载荷
    /// 一律 [`ModelError::OpStateMismatch`]）；值域由
    /// [`crate::AudioClipTransform::validate`] 判定。
    SetClipAudioTransform {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的拉伸比。
        old_stretch_ratio: f32,
        /// 修改前的音高移动（音分）。
        old_pitch_shift_cents: f32,
        /// 修改后的拉伸比。
        new_stretch_ratio: f32,
        /// 修改后的音高移动（音分）。
        new_pitch_shift_cents: f32,
    },
    /// 设置**音频片段的资产引用**（`ClipContent::Audio::asset`）。
    ///
    /// ⚠ **本变体补上了什么**：`asset` 在创建时由 `AddClip` 写一次，而 `Op` 全集
    /// 此前**没有任何变体写得进它** ⇒ ⭐ **音频片段建得出、资产换不了**：
    /// 校正后的音频只能"删片段 + 加新片段"换进去，而删除再添加会**换掉
    /// `EntityId`**、丢掉摆放与自动化引用。这是 `ARCH-OPS-001` 那一族的又一处
    /// （与 [`Op::SetClipGain`] / [`Op::SetClipName`] 同型）。
    ///
    /// ⚠ **寻址与内容类型门**：目标由载荷自带的 `clip_id`（`clip_pool` 的键）给出。
    /// 片段必须**存在**（[`ModelError::ClipNotFound`]）且内容必须是
    /// `ClipContent::Audio`，否则 [`ModelError::ClipContentKindMismatch`] ——
    /// MIDI 片段没有 `asset` 可读，**⛔ 不 panic、⛔ 不静默**。
    ///
    /// ⚠ **新资产必须已在 `doc.assets` 里注册**：前置条件要求 `new_asset` 的
    /// 索引项存在，否则 [`ModelError::OpStateMismatch`]。这是刻意的：交付
    /// （`yeban_correct_pitch` 的提案）总在同一提交里先施加 [`Op::SetAsset`]
    /// 注册新资产、再施加本变体换引用 —— `Batch` 按序施加（见
    /// [`Op::commit`]），所以同一提交内先注册、后换引用是成立的；
    /// ⛔ 不允许换向一个未注册的资产（那会留下一个悬空引用）。
    ///
    /// ⚠ **旧资产不删**：历史提交仍引用它（`history.dag`），`assets` 表里的
    /// 旧索引项由本变体⛔ 不动 —— 删除旧资产是另一条 `Op::RemoveAsset` 的事。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetClipGain`]），⛔ **不是**
    /// `previous_*`；`AssetHash` 的相等是派生 `PartialEq`（64 字符十六进制
    /// 字符串逐字节）⇒ 陈旧载荷必被拒。
    SetClipAsset {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的资产哈希（来自当前文档）。
        old_asset: AssetHash,
        /// 修改后的资产哈希（须已在 `doc.assets` 注册）。
        new_asset: AssetHash,
    },
    /// 切换**设备旁通**（[`DeviceDefinition::bypassed`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`DeviceDefinition::bypassed` **只能**在
    /// [`Op::InsertDevice`] 时由调用方给值**，而**它之后没有任何 `Op` 能改它** ⇒ ⭐ 今天
    /// **连一次"旁通这台设备"都做不出来**（`Default` 与所有夹具都写死 `false`）。⚠ 这是
    /// `ARCH-OPS-001` 那一族的又一处（与 `D27` 补 `AddClip`、[`Op::SetTrackName`]、
    /// [`Op::SetClipName`]、[`Op::SetDeviceName`]、[`Op::SetAuthor`] 的成因同型）。
    ///
    /// ⚠ **为何安全（可逆）**：⭐ 旁通是**布尔开关** ⇒ 切回去**即完全复原**（无副作用、
    /// 无丢失信息）。⚠ **它有真正的行为重量** —— [`DeviceDefinition::bypassed`] 的字段文档
    /// 逐字写着「**必需** [ADR-0001 D43]：缺了它，一个被旁通的设备会被**静默接回信号链**
    /// —— 这是"听得出、但读文件时看不见"的行为反转」，而下游确实读它：
    /// [`crate::ops`] 之外，`yeban-engine` 的延迟汇总按它跳过该设备
    /// （`LatencyTable::from_tracks`：**旁通设备不计入**，对相位没有贡献）、
    /// `yeban-engine::drums` 对 `bypassed` 的设备**整体忽略**。
    /// ⭐ ⚠ **PDC 无需联动**：延迟表是**从当前文档推导的投影** ⇒ 本变体改完文档之后，
    /// 下次推导自然反映新旁通位（⭐ 该因果由 `latency_table_sums_model_device_latency_and_skips_bypassed` 守护）。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `name` / `kind` / `params` /
    /// `latency_samples`（⭐ 延迟值**照旧保留**，只是旁通期间不计入相位）。
    /// ⚠ **寻址用 `track_id` + `device_id` 两个身份、⛔ 不用下标**（`devices` 是 `Vec`，
    /// 增删会移位下标）。⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTrackMute`]），
    /// ⛔ **不是** `previous_*`。
    SetDeviceBypassed {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的旁通状态。
        old_bypassed: bool,
        /// 修改后的旁通状态。
        new_bypassed: bool,
    },
    /// 设置**设备插件绑定**（[`DeviceDefinition::plugin`]，[`PluginBinding`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`DeviceDefinition::plugin`
    /// 在操作日志层不可表达** —— 唯一的入口是 [`Op::InsertDevice`]（插入时把整个
    /// `DeviceDefinition` 交进去，绑定随设备一次给全），而它之后**没有任何 `Op` 能改
    /// 绑定** ⇒ 改插件状态只能"删 + 加设备"。⭐ 这个实体上"删 + 加"有**两个**坏处：
    /// ① 设备身份会变（对 PDC 与参数自动化而言那是另一台设备）；② `devices` 是 `Vec`
    /// ⇒ 增删移位下标、调用方得重算整链。T-FIX-1131 / ISS-MX09SEXW-5B5BAF 补齐这一缺口。
    ///
    /// ⚠ **为何安全（完全可逆）**：⭐ 载荷自带 `old_binding` / `new_binding`（都是
    /// `Option<PluginBinding>`，含插件状态字节 `Vec<u8>`）⇒ apply/inverse 逐字节往返，
    /// ⛔ 不读历史。本变体只写这一个字段：⛔ 不碰 `id` / `name` / `kind` / `params` /
    /// `bypassed` / `latency_samples`。
    ///
    /// ⚠ **寻址用 `track_id` + `device_id` 两个身份、⛔ 不用下标**（同
    /// [`Op::SetDeviceBypassed`] / [`Op::SetDeviceName`]）。⚠ 命名用 `old_*` / `new_*`（set 类）。
    /// ⚠ `new_binding: None` = **解绑**（这台设备不再挂插件），⛔ 不是"丢失"。
    /// ⚠ **前置**：① 设备必须存在；② 当前 `plugin` 必须逐值等于 `old_binding`
    /// （陈旧载荷 ⇒ [`ModelError::OpStateMismatch`]）；③ `new_binding` 为 `Some` 时设备
    /// 必须是 `ExternalInstrument` / `ExternalEffect`（复用 [`DeviceDefinition::validate`]
    /// 的 [`ModelError::PluginBindingKindMismatch`]，⛔ 不自造新错误）。
    SetPluginBinding {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的插件绑定（`None` = 原本无绑定）。
        old_binding: Option<PluginBinding>,
        /// 修改后的插件绑定（`None` = 解绑）。
        new_binding: Option<PluginBinding>,
    },
    /// 设置**设备显示名**（[`DeviceDefinition::name`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`DeviceDefinition::name` 在操作日志层
    /// 不可表达** —— 唯一的入口是 [`Op::InsertDevice`]（插入时把整个 `DeviceDefinition`
    /// 交进去），而它之后**没有任何 `Op` 能改名** ⇒ 改名只能"删 + 加"。⭐ 这个实体上
    /// "删 + 加"有**两个**坏处：⭐ ① 同 [`Op::SetClipName`] / [`Op::SetTrackName`]，
    /// 设备的身份会变（对 PDC 与参数自动化而言那是另一个设备）；⭐ ② **`TrackV3::devices`
    /// 是 `Vec`** ⇒ 既有 `InsertDevice` / `RemoveDevice` 用 `slot_index` 寻址，
    /// 而 `remove` / `insert` 会**移位下标** ⇒ 调用方还得自己重算链上每一格的下标。
    /// 这是 `ARCH-OPS-001` 那一族的又一处（与 `D27` 补 `AddClip`、[`Op::SetTrackName`]、
    /// [`Op::SetClipName`]、[`Op::SetAuthor`] 的成因同型）。
    ///
    /// ⚠ **为何安全**：⭐ `name` 是**纯展示注记**、⛔ 无身份语义 —— 设备身份是
    /// [`DeviceDefinition::id`] ⇒ ⭐ 改 `name` ⛔ 不动身份、⛔ 不动下标、⛔ 不让任何
    /// 引用悬空。本变体只写这一个字段：⛔ 不碰 `id` / `kind` / `params` /
    /// `latency_samples`，⭐ **也⛔ 不碰 `bypassed`** —— ⚠ **那是有意不做的**：
    /// `bypassed` 是**行为开关**（与 [`TrackV3::solo_safe`] 同类），⛔ 不属于"显示名"这一票。
    ///
    /// ⚠ **寻址用 `track_id` + `device_id` 两个身份、⛔ 不用下标** —— 因为 `devices` 是
    /// `Vec` 且增删会移位下标（见上）。⚠ 命名用 `old_*` / `new_*`（**set** 类，照
    /// [`Op::SetTrackName`] / [`Op::SetClipName`]），⛔ **不是** `previous_*`。
    SetDeviceName {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的显示名。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// 设置摆放**长度**（[`ClipPlacement::duration_ticks`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`ClipPlacement::duration_ticks` **只在创建时**
    /// 能给**（[`Op::AddClipPlacement`] 的载荷带它）⇒ ⭐ **创建之后改不了长度**（⭐ 修剪/拉伸
    /// 都做不了）；⭐ 而 [`Op::MoveClipPlacement`] **只写 `start_tick`** ⇒ 想改长度只能
    /// "删掉摆放再重建"，⭐ 那会**换掉摆放身份**。⚠ `ARCH-OPS-001` 那一族的又一处。
    ///
    /// ⚠ **为何安全（完全可逆）**：⭐ 长度是**标量窗口** ⇒ 存 `old_duration_ticks` 即完全复原。
    /// ⭐ ⚠ **"改短再改长"⛔ 不丢音符**：⭐ 音符住在 [`ClipPoolEntry::content`] 里，⭐ 而
    /// `duration_ticks` 只决定**播放窗口** —— ⭐ `yeban-engine` 的注释逐字「音符时值被
    /// **裁剪到摆放区间** `[start_tick, start_tick + duration_ticks)`」，⭐ ⚠ **那个裁剪发生在
    /// 快照/渲染构建期、⛔ 不是在 `apply` 时截断数据**。
    ///
    /// ⚠ ⭐ **与 `loop_config` 的关系（已核实、如实登记）**：⭐ **校验层**上两者**解耦** ——
    /// [`ClipPlacement::validate`] 只做两件独立的事（`duration_ticks == 0 ⇒ ZeroDuration`
    /// 与 `loop_config.validate()`），⭐ 而 [`LoopConfig`] 用的是它**自己的摆放相对 tick 区间**
    /// （`{enabled, start_tick, end_tick}`）、⭐ **没有任何"必须与 `duration_ticks` 一致"的校验**
    /// ⇒ ⭐ **本变体⛔ 不动 `loop_config`**。⚠ ⭐ **但有一处**行为关联**（`#241`）**：
    /// `yeban-mcp` 的离线渲染**真的展开**循环，`N = ceil((duration_ticks - start) / (end - start))`
    /// ⇒ ⭐ **改长度会改变重复遍数**（⭐ 那是**长度本来就该决定的量**、⭐ 两个字段改后仍各自自洽；
    /// 区间落到新末端之外时按"不重复"播放，见 [`crate::ClipPlacement::loop_repeat`]）。
    ///
    /// ⚠ **值域**：⭐ `new_duration_ticks` **必须 ≥ 1** ⇒ ⭐ `0` 复用既有
    /// [`ModelError::ZeroDuration`]（⭐ 与 [`ClipPlacement::validate`] 同一口径、⛔ 不自造新错误）。
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `clip_id` / `start_tick` / `muted` / `loop_config`。
    /// ⚠ **寻址用 `track_id` + `placement_id` 双定位**（`clips` 是 `BTreeMap`）。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::MoveClipPlacement`] 的同族），
    /// ⛔ **不是** `previous_*`。
    SetClipPlacementDuration {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的长度（tick）。
        old_duration_ticks: u64,
        /// 修改后的长度（tick，**必须 ≥ 1**）。
        new_duration_ticks: u64,
    },
    /// 切换**摆放静音**（[`ClipPlacement::muted`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`ClipPlacement::muted` **只在创建时**能给
    /// （[`Op::AddClipPlacement`] 的载荷带它）**，而**它之后没有任何 `Op` 能改它** ——
    /// [`Op::MoveClipPlacement`] **只写 `start_tick`** ⇒ ⭐ **创建之后改不了静音**；⭐ 想改
    /// 只能"删掉摆放再建一个"，⭐ 而重建会**换掉摆放身份**（`EntityId`）。
    /// ⚠ 这是 `ARCH-OPS-001` 那一族的又一处（与 `D27` 补 `AddClip`、[`Op::SetTrackName`]、
    /// [`Op::SetClipName`]、[`Op::SetDeviceName`]、[`Op::SetDeviceBypassed`] 的成因同型）。
    ///
    /// ⚠ **为何安全（可逆）**：⭐ 静音是**布尔开关** ⇒ 切回去即完全复原。⚠ **它有真正的
    /// 行为重量** —— 四处下游读它并按此**不发声/不导出**：`yeban-engine::snapshot`、
    /// `yeban-render::{als,logic}`、以及 `yeban-mcp::domain::render` 的离线路径。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `clip_id` / `start_tick`，⭐ **也⛔ 不碰
    /// `duration_ticks` 与 `loop_config`** —— ⚠ **那两个是**有意不做**的**：⭐ 改
    /// `duration_ticks` 会变**摆放长度**（与"静音"不同类）、⭐ `loop_config` 是结构体
    /// （要另议），⛔ 不属于本票的"开关"语义。
    /// ⚠ **寻址用 `track_id` + `placement_id` 双定位**（摆放住在音轨里）—— ⚠ 但本条
    /// **不必防下标移位**：⭐ `TrackV3::clips` 是 **`BTreeMap<EntityId, ClipPlacement>`**
    /// （键 = 摆放身份，⭐ 稳定）⇒ ⭐ 与 `devices`（`Vec`）那处**不同**。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTrackMute`] / [`Op::SetDeviceBypassed`]），
    /// ⛔ **不是** `previous_*`。
    SetClipPlacementMuted {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的静音状态。
        old_muted: bool,
        /// 修改后的静音状态。
        new_muted: bool,
    },
    /// 设置摆放偏移（[`ClipPlacement::offset_samples`]，单位：采样）。
    ///
    /// 手动相位对齐第一层：整段摆放沿时间轴平移。为什么必须有这个变体
    /// （而不是复用 [`Op::MoveClipPlacement`]）：`MoveClipPlacement` 只写
    /// `start_tick`（tick 粒度，且改动会动循环展开的锚点）；偏移是**采样粒度**
    /// 的独立量，在 tick→帧换算之后加，不动 `start_tick`、不动循环展开。
    ///
    /// ⚠ **前置条件**：① 音轨与摆放都必须存在（[`ModelError::TrackNotFound`] /
    /// [`ModelError::ClipPlacementNotFound`]）；② 文档**当前**的 `offset_samples`
    /// （`None` 视作 0）必须等于 `old_offset_samples`，否则
    /// [`ModelError::OpStateMismatch`]（⛔ 不信调用方声明的旧值）；③ 新值必须在
    /// ±[`crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES`] 内，否则
    /// [`ModelError::ClipOffsetOutOfRange`]（与 [`ClipPlacement::validate`]
    /// 同一条口径、⛔ 不自造新错误）。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `clip_id` / `start_tick` /
    /// `duration_ticks` / `muted` / `loop_config`。
    /// ⚠ **寻址用 `track_id` + `placement_id` 双定位**（与
    /// [`Op::SetClipPlacementDuration`] 同族）。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类），⛔ 不是 `previous_*`。
    SetClipPlacementOffset {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的偏移（采样；`None` 视作 0 的解出值）。
        old_offset_samples: i32,
        /// 修改后的偏移（采样，必须在
        /// ±[`crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES`] 内）。
        new_offset_samples: i32,
    },
    /// 设置音频摆放的**素材内起点**（[`ClipPlacement::source_start_samples`]，单位：采样）。
    ///
    /// 左侧裁剪（trim）必须同时改 `start_tick`、`duration_ticks` 与素材内起点：只挪
    /// 起点会让素材从原来的第 0 帧重新播放，听感上内容整体右移。本变体只写素材内
    /// 起点，时间轴位置与长度分别由 [`Op::MoveClipPlacement`] /
    /// [`Op::SetClipPlacementDuration`] 负责（三条 op 同批提交 ⇒ 一次撤销）。
    ///
    /// ⚠ **前置条件**：音轨与摆放必须存在；文档**当前**的 `source_start_samples`
    /// 必须逐位等于 `old_source_start_samples`（`None` 与 `Some(0)` 不等价），否则
    /// [`ModelError::OpStateMismatch`]（⛔ 不信调用方声明的旧值）；MIDI 片段没有这个
    /// 字段，改它会被 [`ModelError::ClipContentKindMismatch`] 拒绝。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `clip_id` / `start_tick` /
    /// `duration_ticks` / `muted` / `loop_config` / `offset_samples` / 淡值。
    SetClipPlacementSourceStart {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的素材内起点（采样；`None` 视作 0 的解出值）。
        old_source_start_samples: Option<u64>,
        /// 修改后的素材内起点（采样）。
        new_source_start_samples: Option<u64>,
    },
    /// **整体替换**一条摆放的循环配置（[`ClipPlacement::loop_config`]）。
    ///
    /// ⚠ **本变体补上了什么**（任务单 `#336`，直接来自 `#335` 的实测报告）：
    /// ⭐ **在它出现之前，[`ClipPlacement::loop_config`] 只在创建时能给** ——
    /// [`Op::AddClipPlacement`] 的载荷带它，[`Op::SetClipPlacementDuration`] **只写长度**、
    /// [`Op::SetClipPlacementMuted`] 明文**不碰它**（见该变体的文档：
    /// "`loop_config` 是结构体（要另议）"）⇒ ⭐ **改一个已有摆放的循环**只能
    /// "`RemoveClipPlacement` + 新的 `AddClipPlacement`"，⭐ 而那会**换掉摆放身份**
    /// （`EntityId`）—— 与 `D27` 补 `AddClip`、[`Op::SetTrackName`] /
    /// [`Op::SetClipName`] / [`Op::SetDeviceName`] / [`Op::SetDeviceBypassed`] /
    /// [`Op::SetClipPlacementMuted`] / [`Op::SetClipPlacementDuration`] 同型的 `ARCH-OPS-001` 缺口。
    /// 本票就是 [`Op::SetClipPlacementMuted`] 文档里那句"要另议"的**另议结果**。
    ///
    /// ⚠ **为何安全（完全可逆）**：[`LoopConfig`] 是三个标量的 `Copy` 结构体
    /// （`enabled` / `start_tick` / `end_tick`），且派生了 `PartialEq + Eq`
    /// ⇒ 载荷带上整份旧配置就能**逐字段**复原，⛔ 不读历史、⛔ 不经过任何规范化。
    ///
    /// ⚠ **前置条件**：① 音轨与摆放都必须存在（[`ModelError::TrackNotFound`] /
    /// [`ModelError::ClipPlacementNotFound`]）；② 文档**当前**的 `loop_config` 必须
    /// **逐字段等于** `old_loop_config`，否则 [`ModelError::OpStateMismatch`]
    /// （⛔ **不信调用方声明的旧值** —— 旧值由工具面从当前文档读，见
    /// `yeban-mcp` 的 `compile`）；③ `new_loop_config` 必须过
    /// [`LoopConfig::validate`]（即 `enabled && end_tick <= start_tick` ⇒
    /// [`ModelError::ZeroDuration`]）。
    ///
    /// ## 合法性裁决：**逐字镜像 `add`，不另立第二套"合法循环"**
    ///
    /// ⚠ 本变体**重复使用** [`Op::AddClipPlacement`] 所调用的**同一个**
    /// [`LoopConfig::validate`]（经 [`ClipPlacement::validate`]），⭐ 因此
    /// [`LoopConfig`] 的**接受集合逐字相同**：`add` 收的形态本变体一定收，
    /// `add` 拒的形态本变体一定拒，⛔ 没有第二种"合法循环"的定义。
    ///
    /// ⚠ **不合法但可表达的形态一律不在这里拒绝、也⛔ 不在这里规范化**：
    /// 按 `[ADR-0010 D2]`（`yeban-model` 的 `loop_plan.rs` 逐字实现）：
    /// `enabled == false`、`end_tick >= duration_ticks`（含**恰好覆盖**）都仍是
    /// **恰好一遍**；`end_tick <= start_tick` 在没有启用循环时同样只是一遍。
    /// 本变体把这些**原样写进文档**，由唯一一份展开语义（[`ClipPlacement::loop_repeat`]）
    /// 决定"播放几遍"。⚠ 若在这里另立一套"必须 `start < end < duration`"的校验，
    /// 就会出现**两种写法各自定义什么是一个合法循环** —— 那个模式在本仓已经咬过人。
    /// ⭐ 有一条判据把"退化配置经本变体与经 `add` 的渲染结果逐字节相同"钉住。
    ///
    /// ⚠ 本变体只写**这一个字段**：⛔ 不碰 `id` / `clip_id` / `start_tick` /
    /// `duration_ticks` / `muted`。
    /// ⚠ **寻址用 `track_id` + `placement_id` 双定位**（摆放住在音轨里）—— 但本条
    /// **不必防下标移位**：[`TrackV3::clips`] 是 **`BTreeMap<EntityId, ClipPlacement>`**
    /// （键 = 摆放身份，稳定），与 `devices`（`Vec`）那处不同。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetClipPlacementMuted`] /
    /// [`Op::SetClipPlacementDuration`]），⛔ **不是** `previous_*`。
    SetClipPlacementLoop {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的**整份**循环配置（必须等于文档现值）。
        old_loop_config: LoopConfig,
        /// 修改后的**整份**循环配置（整体替换，⛔ 不是逐字段合并）。
        new_loop_config: LoopConfig,
    },
    /// 设置摆放两端的淡入/淡出（[`ClipPlacement::fade_in_ticks`] /
    /// [`ClipPlacement::fade_out_ticks`]）。
    ///
    /// ⚠ **为什么需要它**：`fade_*` 只在 [`Op::AddClipPlacement`] 的载荷里能给 —— 创建
    /// 之后**没有任何 `Op` 能改它**（[`Op::SetClipPlacementDuration`] 只写长度、
    /// [`Op::SetClipPlacementMuted`] 只写开关）⇒ T-FIX-489 的切分无法把"切点那一侧不再
    /// 淡出、末端淡出按新长度收窄"写回文档，只能删了重建（那会换掉 `EntityId`，
    /// 选区与自动化引用全断）。这是 `ARCH-OPS-001` 那一族的又一处。
    ///
    /// ⚠ **前置条件**：① 音轨与摆放都必须存在（[`ModelError::TrackNotFound`] /
    /// [`ModelError::ClipPlacementNotFound`]）；② 文档现值必须逐字段等于 `old_*`
    /// （`None` 与 `Some(0)` **不**互相等价：前者是"不淡"，后者文档非法）；
    /// ③ 新值必须满足 [`ClipPlacement::validate`] 的**同一条**口径（`Some(0)` 拒收、
    /// `fade_in + fade_out <= duration_ticks`），否则 [`ModelError::ClipFadeOutOfRange`]
    /// —— ⛔ 不自造新错误变体。
    /// ⚠ 本变体只写这两个字段：⛔ 不碰 `id` / `clip_id` / `start_tick` /
    /// `duration_ticks` / `muted` / `loop_config` / `offset_samples`。
    /// ⚠ **寻址用 `track_id` + `placement_id` 双定位**（与
    /// [`Op::SetClipPlacementDuration`] 同族）。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类），⛔ 不是 `previous_*`。
    SetClipPlacementFade {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的淡入（`None` = 不淡入）。
        old_fade_in_ticks: Option<u64>,
        /// 修改前的淡出（`None` = 不淡出）。
        old_fade_out_ticks: Option<u64>,
        /// 修改后的淡入（`None` = 不淡入）。
        new_fade_in_ticks: Option<u64>,
        /// 修改后的淡出（`None` = 不淡出）。
        new_fade_out_ticks: Option<u64>,
    },
    /// 设置 / 替换 / 清除一条摆放的多 take 组与 comp 激活区间（T-FIX-637）。
    ///
    /// 一个变体覆盖三种语义：`None -> Some` 建组、`Some -> Some` 切换激活 take
    /// 或改写 comp 区间、`Some -> None` 拆组（摆放回到单片段语义，`clip_id`
    /// 保持拆组前的值）。
    ///
    /// ⚠ **两侧同步是 op 的职责**：`new_group` 的激活 take 决定摆放自己的
    /// `clip_id`（`clip_id = new_group.takes[new_group.active_take]`），
    /// ⛔ 不让调用方分两步写（两步之间文档不合法）。
    /// ⚠ 前置条件：音轨与摆放存在；文档现组**逐字段等于** `old_group`
    /// （含 `comp_regions` 顺序）；`new_group` 通过
    /// `TakeGroup::validate_shape` 的全部不变量（非空 / 唯一 / 音频 / 下标 /
    /// 区间 / 不得与循环共存）。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类）。
    SetClipTakes {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（= take 组的键）。
        placement_id: EntityId,
        /// 修改前摆放自己的片段身份。
        old_clip_id: EntityId,
        /// 修改后摆放自己的片段身份（有组时必须等于组的激活 take）。
        new_clip_id: EntityId,
        /// 修改前的组（`None` = 当时没有 take 组）。
        old_group: Option<TakeGroup>,
        /// 修改后的组（`None` = 拆组）。
        new_group: Option<TakeGroup>,
    },
    /// 平移摆放。
    MoveClipPlacement {
        /// 目标音轨。
        track_id: EntityId,
        /// 摆放身份。
        placement_id: EntityId,
        /// 平移前起点。
        old_start_tick: u64,
        /// 平移后起点。
        new_start_tick: u64,
    },
    /// 把摆放移到另一条音轨（保持摆放身份，选区／撤销自然连续）。
    ///
    /// ⚠ **只换容器、不换身份**：摆放的 `id` 不变（`TrackV3::clips` 的键仍是同一
    /// 个 `placement_id`），`ClipPlacement` 的其余字段原样搬运 —— 与
    /// [`Op::MoveClipPlacement`] 的区别只在\"容器也换了\"；`new_start_tick` 与
    /// `old_start_tick` 相等时就是一次纯换轨（纵向拖动无横向位移的那种）。
    /// ⚠ **不是** \"`RemoveClipPlacement` + `AddClipPlacement\"`：那对组合会把撤销拆成
    /// 两步，且 `AddClipPlacement` 的载荷要重建整份摆放（漏一个字段就是静默丢失）。
    /// ⚠ 前置条件：摆放必须在 `from_track` 里且起点等于 `old_start_tick`；
    /// `to_track` 必须存在；`from_track == to_track` 是空操作 ⇒ 拒绝
    /// （与 [`Op::MoveTrack`] 的原地不动同一口径，⛔ 不让空操作进撤销栈）。
    MoveClipPlacementToTrack {
        /// 原音轨（摆放的当前容器）。
        from_track: EntityId,
        /// 目标音轨。
        to_track: EntityId,
        /// 摆放身份。
        placement_id: EntityId,
        /// 平移前起点。
        old_start_tick: u64,
        /// 平移后起点。
        new_start_tick: u64,
    },
    /// 新增音轨。
    AddTrack {
        /// 被新增的音轨。
        track: TrackV3,
        /// 可选的插入显示顺序下标（[`YebanProjectV1::display_track_ids`]，`0..=当前显示轨数`）。
        ///
        /// `None` 表示按默认规则落位；`Some(index)` 主要由 [`Op::RemoveTrack`] 的逆操作携带，
        /// 用于撤销删轨时恢复自定义轨道顺序，并按 [`Op::MoveTrack`] 同一规范化逻辑归正。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// 移除音轨（自带撤销载荷）。
    RemoveTrack {
        /// 音轨身份。
        track_id: EntityId,
        /// 移除前的完整音轨。
        previous_track: TrackV3,
        /// 移除前在显示顺序（[`YebanProjectV1::display_track_ids`]）里的位置。
        ///
        /// `None` 兼容历史操作日志；`Some(index)` 时撤销（`Op::AddTrack`，或带路由
        /// 快照的 `Op::Batch`）会按原下标恢复顺序。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_index: Option<usize>,
        /// 删除前该轨是否在 `routing_graph.nodes` 里。
        ///
        /// ⭐ T-FIX-2005376：`remove_track` 现在原子收走节点与全部入/出边，
        /// 因此撤销必须知道"原先在不在图里"，否则无边的孤立节点无法复原。
        #[serde(default, skip_serializing_if = "is_false")]
        previous_routing_node: bool,
        /// 删除前所有**端点命中该轨**的路由边（源端与目的端都算）。
        ///
        /// ⭐ T-FIX-2005376：撤销按原身份、原字段逐条 `ConnectRouting` 放回；
        /// 空数组是历史日志/无路由轨的既有形态，不落盘。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        previous_routing_edges: Vec<RoutingEdge>,
    },
    /// 移动音轨在显示顺序里的位置（2026-11-07 夜半 UI 轨道交互修复线）。
    ///
    /// 下标是**显示顺序**里的位置（[`YebanProjectV1::display_track_ids`]，
    /// 非主总线轨；主总线不参与显示顺序，移它即拒收），不是 `BTreeMap` 的身份序。
    /// 载荷用绝对值形态（`old_index` / `new_index`，与 [`Op::MoveClipPlacement`]
    /// 的 `old_start_tick` / `new_start_tick` 同型）⇒ 重放同一条 op 必然被前置条件
    /// 拒绝（第二遍的现位置已是 `new_index` ≠ `old_index`），⛔ 不是相对变换。
    MoveTrack {
        /// 被移动的音轨身份。
        track_id: EntityId,
        /// 移动前在显示顺序里的位置（必须等于文档现值）。
        old_index: usize,
        /// 移动后在显示顺序里的位置（`0..显示轨数`）。
        new_index: usize,
    },
    /// 连接一条路由边。
    ConnectRouting {
        /// 被连接的路由边。
        edge: RoutingEdge,
    },
    /// 断开路由边（自带撤销载荷）。
    DisconnectRouting {
        /// 路由边身份。
        edge_id: EntityId,
        /// 断开前的完整边。
        previous_edge: RoutingEdge,
    },
    /// 把节点加入路由图。
    ///
    /// 为什么必须有这个变体：`ConnectRouting` 要求两端**已经在** `routing_graph.nodes` 里，
    /// 而在本变体出现之前**没有任何 `Op` 能把节点放进去** ⇒ 声部连接在操作日志层不可表达
    /// （由 `line/tools-domain` 实测发现，见 ADR-0001 D27）。
    /// 节点按**字典序**插入，因此 `nodes` 恒有序 ⇒ 增删互为逆操作且无需额外载荷。
    AddRoutingNode {
        /// 节点身份（音轨或总线）。
        node: EntityId,
    },
    /// 从路由图移除节点。
    ///
    /// 前置条件：节点存在、且**没有任何边引用它**（否则返回 [`ModelError::RoutingNodeInUse`]）。
    RemoveRoutingNode {
        /// 节点身份。
        node: EntityId,
    },
    /// 设置路由边增益（保留 `Option` 语义：`None` 表示单位增益）。
    SetRoutingGain {
        /// 路由边身份。
        edge_id: EntityId,
        /// 修改前增益。
        old_gain_db: Option<f32>,
        /// 修改后增益。
        new_gain_db: Option<f32>,
    },
    /// 在设备链插槽插入设备。
    InsertDevice {
        /// 目标音轨。
        track_id: EntityId,
        /// 插槽下标（`0..=len`，等于 `len` 表示追加到链尾）。
        slot_index: usize,
        /// 被插入的设备。
        device: DeviceDefinition,
    },
    /// 移除设备（自带撤销载荷）。
    RemoveDevice {
        /// 目标音轨。
        track_id: EntityId,
        /// 插槽下标。
        slot_index: usize,
        /// 移除前的完整设备。
        previous_device: DeviceDefinition,
    },
    /// 在设备链内**原子移动**一台设备（效果链排序）。
    ///
    /// ⚠ `from_slot` / `to_slot` 都是**移动前**链内的下标，均须 `< devices.len()`，
    /// 否则响亮拒绝（越界不夹紧）。求逆只需交换两个下标，不需携带设备载荷
    /// ⇒ 撤销精确且幂等（同一条重放要么被前置条件拒、要么回到同一位置）。
    MoveDevice {
        /// 目标音轨。
        track_id: EntityId,
        /// 移动前下标。
        from_slot: usize,
        /// 移动后下标。
        to_slot: usize,
    },
    /// 设置参数值。
    ///
    /// 目标为 [`AutomationTarget::SendGain`] 时**拒绝**：发送增益必须走
    /// [`Op::SetRoutingGain`]，否则 `None`（单位增益）与 `Some(0.0)` 无法区分，
    /// 撤销将无法精确还原。
    SetParam {
        /// 参数寻址目标。
        target: AutomationTarget,
        /// 修改前数值。
        old_val: f32,
        /// 修改后数值。
        new_val: f32,
    },
    /// 设置音轨**静音**。
    ///
    /// 为什么必须有这个变体（而不是复用 [`Op::SetParam`]）：`SetParam` 的两个载荷都是
    /// `f32`，而 [`TrackV3::mute`] 是 `bool`；[`AutomationTarget`] 也没有静音变体
    /// ⇒ 静音在操作日志层**不可表达**（`ARCH-OPS-001` 的同一族缺口；
    /// 与 D12 / D27 / D42 补 `RemoveSection` / `AddClip` / `SetAutomationLane` 的理由同型）。
    SetTrackMute {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前静音。
        old_mute: bool,
        /// 修改后静音。
        new_mute: bool,
    },
    /// 设置**走带配置**（[`TransportConfig`] 的三个字段整体替换）。
    ///
    /// 为什么必须有这个变体（而不是复用 [`Op::SetParam`]）：`SetParam` 的载荷是 `f32`
    /// 与 [`AutomationTarget`]，而 [`TransportConfig`] 里是 `bool` / `u8` /
    /// [`LaunchQuantization`] ⇒ 走带配置在操作日志层**不可表达**（与 `SetTrackMute`
    /// 不得不用 `bool` 载荷、`D12` / `D27` / `D42` 补 `RemoveSection` / `AddClip` /
    /// `SetAutomationLane` 的理由**同型**：载荷类型对不上，不是"懒得复用"）。
    ///
    /// ⚠ **整体替换而不是逐字段**：三个字段是**一个作者选择**（`ADR-0001 D43` 的
    /// "必须被显式陈述"），拆成三条 `Op` 会让"撤销一步"只回退其中一个字段、
    /// 留下一个作者从未选过的组合 ⇒ 故这里是**一条** `Op`。
    SetTransportConfig {
        /// 修改前的完整走带配置。
        old_config: TransportConfig,
        /// 修改后的完整走带配置。
        new_config: TransportConfig,
    },
    /// 设置**工程音频硬件配置**（顶层 `audio_config`，整体替换）。
    ///
    /// 为什么必须有这个变体：`audio_config` 是采样率／缓冲块／位深／声相律的**唯一来源**
    /// （[MODEL-AST-002]），但此前只有创建工程时能写；打开工程后四条字段都没有字段级通路。
    /// 四个字段是一份**硬件配置**的整体选择（与 [`Op::SetTransportConfig`] 同一条裁决），
    /// 拆成四条 `Op` 会让"撤销一步"只回退其中一个字段，留下作者从未选过的组合
    /// ⇒ 故这里是**一条** `Op`，载荷是完整的前后配置。
    ///
    /// ⚠ 值域由载荷类型 [`ProjectAudioConfig`] 保证：四个字段都是规范枚举
    /// （[`crate::project::SampleRate`] / [`crate::project::BlockSize`] /
    /// [`crate::project::BitDepth`] / [`crate::project::PanLaw`]）。
    /// 线上非法枚举值在 `serde` 反序列化时**响亮拒绝**（⛔ 不静默夹到某个合法枚举）；
    /// 模型层⛔ 不另造第二张值域表。
    SetAudioConfig {
        /// 修改前的完整音频配置。
        old_config: ProjectAudioConfig,
        /// 修改后的完整音频配置。
        new_config: ProjectAudioConfig,
    },
    /// 设置**确定性随机种子**（顶层 `rng_seed`，`[MODEL-AST-005]`）。
    ///
    /// 为什么必须有这个变体：`rng_seed` 决定 `probability` 触发判定等算法的跨机一致性，
    /// 此前只在建造／导入工程时给值；打开工程后没有任何通路能改。载荷是 `u64`，
    /// 契约 `schemas/project.schema.json` 只声明 `type: integer`（没有上下界）
    /// ⇒ 本变体⛔ **不发明**界：`u64` 全域都是合法明示值；负数／溢出值在
    /// `serde` 反序列化时**响亮拒绝**。
    ///
    /// ⚠ 命名用 `old_seed` / `new_seed`（**set** 类，照 [`Op::SetTempo`]）。
    SetRngSeed {
        /// 修改前的种子。
        old_seed: u64,
        /// 修改后的种子。
        new_seed: u64,
    },
    /// 设置**速度**（顶层 `bpm`，`[MODEL-AST-002]`）。
    ///
    /// 为什么必须有这个变体：`bpm` 是**顶层唯一权威**且 `TransportConfig` **有意不含它**
    /// （见 `TransportConfig` 的文档）⇒ 在它之前，`Op` 全集**无法表达"改速度"** ——
    /// 打开工程之后速度就固定了。契约 `schemas/project.schema.json` 早已给出合法区间
    /// [`MIN_BPM`]..=[`MAX_BPM`]（`20.0..=999.0`）⇒ 数据层早就准备好被改。
    ///
    /// ⚠ `bpm` 是 **`f64`**：`validate` 的相等判定用**逐位**比较（`to_bits`），
    /// 因此 `NaN` 的两个实例**不相等**，且 `NaN` 落在区间外 ⇒ 两条独立防线都拦住它。
    /// 载荷与文档现值都必须是**有限且在区间内**的值（⛔ 不靠 `apply` 之后的
    /// `YebanProjectV1::validate` 兜底 —— 那会让"施加成功但文档非法"成为可能）。
    SetTempo {
        /// 修改前的速度（BPM）。
        old_bpm: f64,
        /// 修改后的速度（BPM）。
        new_bpm: f64,
    },
    /// 设置**作者署名**（顶层 `author`，`[MODEL-AST-002]`）。
    ///
    /// 为什么必须有这个变体：`author` 在 `project.schema.json` 里**有字段定义**
    /// （非必需），而 `Op` 全集此前**没有任何变体写得进它** ⇒ ⭐ **打开一个作者写好的
    /// 工程之后，⭐ 没有任何通路能改署名**。它与 [`Op::SetTransportConfig`] / [`Op::SetTempo`]
    /// 同族（顶层文档字段），但载荷是 **`String`**（⛔ 不是 `Copy`）⇒ `apply` 与
    /// `structural_inverse` 都必须**克隆**（照 `AddClip` 那类含 `String` 载荷的先例）。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类），⛔ **不是** `previous_*` —— 后者在本仓
    /// 是 **delete / remove** 类的惯例（`RemoveClip` / `RemoveTrack`），那里的载荷只为撤销存在。
    SetAuthor {
        /// 修改前的署名。
        old_author: String,
        /// 修改后的署名。
        new_author: String,
    },
    /// 设置**作品标题**（顶层 `title`，`[MODEL-AST-002]`）。
    ///
    /// 为什么必须有这个变体：`title` 是**顶层唯一权威**且**必需**的字段
    /// （`schemas/project.schema.json` 的 `required` 里有它），而 `Op` 全集此前
    /// **没有任何变体写得进它** —— 全仓唯一的**结构写**点是创建工程时的
    /// `domain/project_create.rs:370` ⇒ ⭐ **工程建得出、标题改不了**。
    /// 它与 [`Op::SetAuthor`] / [`Op::SetTempo`] 同族（顶层文档字段），载荷是
    /// **`String`**（⛔ 不是 `Copy`）⇒ `apply` 与 `structural_inverse` 都必须**克隆**
    /// （照 `SetAuthor` 那类含 `String` 载荷的先例）。
    ///
    /// ⚠ **本变体不收窄值域**：`title` 在契约里是裸 `{"type": "string"}`
    /// （无 `minLength` / `maxLength` / `pattern`），`YebanProjectV1::validate`
    /// 也**不查**它 ⇒ 空串与任意 UTF-8 都是**合法**的明示值（同 [`Op::SetAuthor`]，
    /// ⛔ 不发明"非空"或长度上限）。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetAuthor`]），⛔ **不是**
    /// `previous_*` —— 后者在本仓是 **delete / remove** 类的惯例。
    SetTitle {
        /// 修改前的标题。
        old_title: String,
        /// 修改后的标题。
        new_title: String,
    },
    /// 设置**工程描述**（`metadata.description`，`[MODEL-AST-002]`）。
    ///
    /// `description` 是自由文本注记：空串就是"没有描述"的确定编码，且不参与工程行为
    /// （`ProjectMetadata` 的字段文档与 `ADR-0001 D43` 同一条口径）。本变体补的是
    /// 「字段读得到、写不了」的缺口：此前只有 Logic 导入会填它，打开工程后没有任何通路
    /// 能改。值域照抄模型字段：裸 UTF-8，⛔ 不自造非空或长度上限。
    SetDescription {
        /// 修改前的描述。
        old_description: String,
        /// 修改后的描述。
        new_description: String,
    },
    /// 设置**工程标签**（`metadata.tags`，`[MODEL-AST-002]`）。
    ///
    /// 标签是自由文本列表：空集就是"没有标签"的确定编码。顺序就是作者写下的顺序，
    /// 本变体⛔ 不排序、⛔ 不去重、⛔ 不做任何内容校验（模型字段本身没有值域约束）。
    /// `Vec<String>` 与描述一样不是 `Copy` ⇒ 逆操作克隆整表。
    SetTags {
        /// 修改前的标签表。
        old_tags: Vec<String>,
        /// 修改后的标签表。
        new_tags: Vec<String>,
    },
    /// 整体替换**歌词时间轴**（顶层 `lyrics`，`Vec<LyricLine>`）。
    ///
    /// 为什么必须有这个变体：`lyrics` 是顶层一等字段（[`crate::lyrics`]），
    /// 有真实消费者（LRC 导出 [`crate::lyrics::lyrics_to_lrc`]、查询面），
    /// 但 `Op` 全集此前**没有任何变体写得进它** ⇒ 工程建得出、歌词改不了。
    /// 它与 [`Op::SetTitle`] 同族（顶层文档字段、整体替换），载荷是两份
    /// **整表**（⛔ 不是逐行 patch）：撤销不需要回放历史，逆操作就是交换两表。
    ///
    /// ⚠ 前置条件两条：① `new_lines` 必须过既有校验器
    /// [`crate::lyrics::validate_lyrics`]（空文本 / tick 不严格升序，错误变体
    /// 现成，⛔ 不造新词）；② 文档现值必须与 `old_lines` **逐项相等**
    /// （`Vec<LyricLine>` 的派生 `PartialEq`），否则
    /// [`ModelError::OpStateMismatch`]（陈旧载荷）。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTitle`]）。
    SetLyrics {
        /// 修改前的歌词时间轴（整表）。
        old_lines: Vec<crate::lyrics::LyricLine>,
        /// 修改后的歌词时间轴（整表）。
        new_lines: Vec<crate::lyrics::LyricLine>,
    },
    /// 设置**工程拍号**（顶层 `time_signature`，`[MODEL-AST-002]`）。
    ///
    /// 为什么必须有这个变体：`YebanProjectV1::time_signature` 是模型层**一等字段**，
    /// [`YebanProjectV1::validate`] 真的判它，而且它已有真实消费者（引擎的
    /// `MetronomePlan::new(sample_rate, project.time_signature)`、本仓 MCP 的
    /// `section_build::ticks_per_bar`、`export_midi` 的 SMF 拍号元事件、宿主的
    /// 小节/时间码投影）。⭐ 但在它之前，`Op` 全集**没有任何变体写得进它** ——
    /// 唯一的入口是创建工程时的 `arguments.timeSignature`
    /// （`crates/yeban-mcp/src/domain/project_create.rs` 的模块文档逐字写着
    /// 「← 只在这里能设」）⇒ ⭐ **工程建得出、拍号改不了**，打开之后永远钉在创建时的值。
    /// 这是 `ARCH-OPS-001` 那一族的又一处（与 [`Op::SetTempo`] / [`Op::SetTitle`]
    /// 同型：顶层文档字段，只能创建时给定）。
    ///
    /// ⚠ **值域照抄 [`TimeSignature::validate`]，⛔ 不在这里写第二张表**：
    /// “什么算合法拍号”（分子区间 + 分母允许集合）只由那一个函数定义，它分别以
    /// [`ModelError::TimeSignatureNumeratorOutOfRange`] /
    /// [`ModelError::TimeSignatureDenominatorUnsupported`] 报告两类越界。
    /// 本变体的前置条件**调用**那个校验器，因此全仓只有一份真相
    /// （`schemas/project.schema.json` 的同一条边界也是它）。⛔ 不要在这里抄一份
    /// 数字表 —— 那会成为第二份会漂移的真相。
    ///
    /// ⚠ **`old_*` 从当前文档读**：调用方声明的旧状态⛔ 不被采信 —— 前置条件只拿它做
    /// **陈旧载荷**比较（[`ModelError::OpStateMismatch`]）；相等判定是
    /// [`TimeSignature`] 的派生 `PartialEq`（两个 `u8` 字段逐值）。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `bpm` / `title` / `author` / `transport` /
    /// `audio_config` / `tracks` / `clip_pool`。
    /// 与 [`Op::SetTempo`] 的**对照**（实测事实，⛔ 不要当成推断）：本渲染器是
    /// **tick 基**的，改拍号**不会**改变任何音符/摆放的 tick 长度 ⇒ 离线母带的
    /// 采样级产物不变；拍号驱动的是**栅格几何**（节拍器的 `ticks_per_beat` /
    /// `beats_per_bar`、小节长度、SMF 元事件），不是"把已有内容伸长"。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTempo`]），⛔ **不是**
    /// `previous_*` —— 后者在本仓是 **delete / remove** 类的惯例。
    SetTimeSignature {
        /// 修改前的拍号（来自当前文档）。
        old_time_signature: TimeSignature,
        /// 修改后的拍号（由 [`TimeSignature::validate`] 判决）。
        new_time_signature: TimeSignature,
    },
    /// 在指定 tick 设置或删除速度映射点（`tick > 0`）。
    ///
    /// - `old_bpm: None, new_bpm: Some(bpm)`: 新增速度映射点；
    /// - `old_bpm: Some(old), new_bpm: Some(new)`: 更新速度映射点；
    /// - `old_bpm: Some(bpm), new_bpm: None`: 删除速度映射点。
    ///
    /// ⚠ `tick` 必须 > 0（tick 0 必须使用 [`Op::SetTempo`]）。
    SetTempoPoint {
        /// 映射点所在的 tick（必须 > 0）。
        tick: u64,
        /// 修改前的速度（`None` 表示原先不存在该映射点）。
        old_bpm: Option<f64>,
        /// 修改后的速度（`None` 表示删除该映射点）。
        new_bpm: Option<f64>,
    },
    /// 在指定 tick 设置或删除拍号映射点（`tick > 0`）。
    ///
    /// - `old_time_signature: None, new_time_signature: Some(ts)`: 新增拍号映射点；
    /// - `old_time_signature: Some(old), new_time_signature: Some(new)`: 更新拍号映射点；
    /// - `old_time_signature: Some(ts), new_time_signature: None`: 删除拍号映射点。
    ///
    /// ⚠ `tick` 必须 > 0（tick 0 必须使用 [`Op::SetTimeSignature`]）。
    SetTimeSignaturePoint {
        /// 映射点所在的 tick（必须 > 0）。
        tick: u64,
        /// 修改前的拍号（`None` 表示原先不存在该映射点）。
        old_time_signature: Option<TimeSignature>,
        /// 修改后的拍号（`None` 表示删除该映射点）。
        new_time_signature: Option<TimeSignature>,
    },
    /// 设置工程调号 [MODEL-AST-002]。
    ///
    /// 遵循 MIDI 标准：升降号数量（-7 到 +7）与调式（大调 / 小调）。
    /// 为 `None` 表示未设定调号。
    SetKeySignature {
        /// 修改前的调号（来自当前文档）。
        old_key_signature: Option<KeySignature>,
        /// 修改后的调号（由 [`KeySignature::validate`] 判决）。
        new_key_signature: Option<KeySignature>,
    },
    /// 声明（或更新）一条**资产索引**（`[MODEL-AST-007]` / `[MUST-GATE-014]`）。
    ///
    /// ⚠ 本变体是**三处已登记缺口的共同根**：在它之前，模型**没有任何 `Op` 能写
    /// `YebanProjectV1::assets`** ⇒ 于是 ① 资产导入链零调用者、② **工程层**许可判定
    /// 无落点、③ [`AssetMetadata::license`] / [`AssetMetadata::media_kind`] 只写不读。
    /// `crates/yeban-mcp/src/domain/import_audio.rs` 的注释逐字记着这件事：
    /// 「工程 assets 索引（许可/原路径/字节数）同样没有 `Op` ⇒ 本工具只登记 `clip_pool`
    /// 条目，不写索引（needs-3）」。
    ///
    /// ## 形状：照 [`Op::SetScene`]（⛔ 不是照 `SetAuthor` / `SetTempo`）
    ///
    /// 三条先例里，`SetScene` / `SetSection` 用 `old_*: Option<T>` **同时编码"创建/更新"**，
    /// 而 `SetAuthor` / `SetTempo` 的 `old_*` 是裸值（只编码"更新"）。本变体选前者，理由：
    ///
    /// - ⭐ **"声明"天然含创建**：资产是**内容寻址**的（键 = `AssetHash`），第一份声明就是
    ///   创建，之后同哈希再声明就是更新（改许可/原路径）。若用裸值，就**没法表达创建**
    ///   —— 而创建恰恰是今天最缺的那一步。
    /// - ⭐ **身份与载荷分离**：`asset_hash` 是**键**（`BTreeMap` 的键），`AssetMetadata::hash`
    ///   是载荷里的**同一身份**。与 `SetScene` 的 `scene_id` / `SceneV3::id` 完全同型 ⇒
    ///   前置条件里要做一次"键 == 载荷身份"的一致性检查。
    /// - ⚠ `SetAuthor` / `SetTempo` 那两个先例的载荷**没有内部身份**（`String` / `f64`），
    ///   所以它们不需要这个检查 —— 它们不适用于本变体。
    SetAsset {
        /// 资产身份（内容寻址的 CAS 键，即 `assets` 映射的键）[MODEL-AST-007]。
        asset_hash: AssetHash,
        /// 声明**之前**该资产的索引项；`None` 表示**本工程尚未声明过**它（创建）。
        old_asset: Option<AssetMetadata>,
        /// 声明**之后**的索引项（含许可、原路径、字节数、介质种类）。
        new_asset: AssetMetadata,
    },
    /// 删除一条资产索引（自带撤销载荷）。与 [`Op::RemoveScene`] 同因补齐。
    ///
    /// ⚠ 它**不是**可选件：[`Op::SetAsset`] 的 `old_asset: None` 编码"创建"，而创建态的
    /// 逆操作**必须**是删除（见 `structural_inverse` 的说明）⇒ 少了本变体，
    /// "创建一个资产"这件事就**撤销不了**。
    ///
    /// ⚠ 它**只**删除 `assets` 里的索引项，⛔ **不碰归档里的资产字节**（字节在
    /// `ProjectArchive` 里，由容器层拥有）—— 与 [`Op::RemoveClip`] 只删 `clip_pool`
    /// 条目同理。
    RemoveAsset {
        /// 资产身份（内容寻址的 CAS 键）。
        asset_hash: AssetHash,
        /// 删除**之前**的索引项（撤销用）。
        previous_asset: AssetMetadata,
    },
    /// 设置音轨**色标**（[`TrackV3::color`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`TrackV3::color` 在操作日志层
    /// 不可表达** —— 它只能在**建轨时**由 [`Op::AddTrack`] 的载荷给值，而它之后
    /// **没有任何 `Op` 能改它** ⇒ ⭐ 改色标只能"删轨 + 重建"，⭐ 那会**换掉 `EntityId`**
    /// 并连带丢掉该轨的设备链 / 自动化 / 路由边（⭐ 那些都以 `track_id` 为键）。
    /// ⚠ ⭐ **与本族前三例的对照**：⭐ `SectionV3::color` 与 `SceneV3::color` **已有通路**
    /// （⭐ 走 [`Op::SetSection`]／[`Op::SetScene`] 的"合并式 patch"：**缺省 = 保留现值、
    /// `None` = 清空、`Some` = 设值**）⇒ ⭐ **只有音轨这一处缺**，⛔ 故本单只加这一个变体。
    ///
    /// ⚠ **为何安全**：⭐ `color` 是**纯展示注记**、⛔ 无身份语义（身份是 [`TrackV3::id`]）；
    /// ⚠ 且 [`Option::None`] 是**一等状态**——字段文档逐字写着「`None` 是**一等状态**
    /// （"不设色，投影时回退品牌分支 `#2C3A63`"）」⇒ ⭐ 设成 `None` ⛔ 不是"丢失"，⭐ 而是"回退品牌分支 `#2C3A63`"。
    /// ⭐ 消费者在 `yeban-app` 的 UI 投影（`track_colors()` / `track_color_labels()` /
    /// `track_color_or_default`）⇒ ⭐ **有行为重量**；⚠ 而**非法色值的处理不在模型层**：
    /// ⭐ `parse_hex_color` 返回 `Option`、非法即**回退品牌分支 `#2C3A63`**（⭐ ⛔ 不报错）⇒ ⭐ **本变体
    /// 照 `SectionV3`／`SceneV3` 的既有口径收任意字符串、⛔ 不自造格式校验**。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `name` / `kind` / `devices` / `macros` /
    /// `automation_lanes` / `clips` / `volume_db` / `pan` / `mute` / `solo` / `solo_safe` /
    /// `folder_id`。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTrackName`]），⛔ **不是** `previous_*`。
    SetTrackColor {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的色标（`None` = 未设色；投影时回退品牌分支 `#2C3A63`）。
        old_color: Option<String>,
        /// 修改后的色标（`None` = 清除；回退品牌分支 `#2C3A63`）。
        new_color: Option<String>,
    },
    /// 设置音轨的**采样器绑定**（[`TrackV3::sampler`]，即"这条轨用哪一份采样器定义文件"）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`TrackV3::sampler` 在操作日志层
    /// 不可表达** —— 唯一的入口是 [`Op::AddTrack`]（建轨时把整个 `TrackV3` 交进去），
    /// 而它之后**没有任何 `Op` 能改它** ⇒ 换采样器只能"删轨 + 重建"，⭐ 那会**换掉
    /// `EntityId`**、并连带丢掉该轨的设备链 / 自动化 / 路由边（⭐ 那些都以 `track_id`
    /// 为键）。这是 `ARCH-OPS-001` 那一族的又一处（与 `D27` 补 `AddClip`、
    /// [`Op::SetTrackName`] / [`Op::SetTrackColor`] 的成因同型）。
    ///
    /// ⚠ 载荷是 [`SamplerBinding`]（**一个路径字符串**），⛔ 不是已解析的乐器：
    /// 模型的持久化 AST 里**不放** `SfzInstrument` / PCM / `Vec<f32>`
    /// （理由见 [`SamplerBinding`] 的文档）。本变体因此只是"把这一个字段换个值"。
    ///
    /// ⚠ 两边都是 `Option<SamplerBinding>`：`None` 是**一等状态**（"这条轨不用采样器"，
    /// 见字段自己的文档）⇒ 设成 `None` ⛔ 不是"丢失"，⭐ 而是"解绑"。
    /// 相等是**逐字节 + 同态**的（`None == None`、`Some(a) == Some(b)` 当且仅当
    /// `path` 逐字节相等）⇒ 与 [`Op::SetTrackColor`] 同一"陈旧载荷必被拒"口径。
    ///
    /// ⛔ **本变体不发明路径语义**：不查文件存在性、不查扩展名、不规范化、不解析
    /// （与 [`TrackV3::sampler`] 的字段文档同一口径 —— 模型把路径当留痕字符串）。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `id` / `name` / `kind` / `color` / `devices` /
    /// `macros` / `automation_lanes` / `clips` / `volume_db` / `pan` / `mute` / `solo` /
    /// `solo_safe` / `folder_id`，也⛔ 不碰其它轨。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetTrackColor`]），⛔ **不是** `previous_*`。
    SetTrackSampler {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的绑定（`None` = 该轨本来不用采样器）。
        old_sampler: Option<SamplerBinding>,
        /// 修改后的绑定（`None` = 解绑 = 回到"不用采样器"）。
        new_sampler: Option<SamplerBinding>,
    },
    /// 整表替换音轨的**逐件链组**（[`TrackV3::lane_chains`]，逐件处理线期 2）。
    ///
    /// 与 [`Op::SetTrackSampler`] 同型：只写这一个字段，整表换值（组数至多 16，
    /// 不设逐组增删改的细粒度变体——逐件链的编辑入口是生成器整表重建与将来的
    /// 专用编辑面）。两边都是规范化形态的 `Vec<LaneChainDef>`：`old` 与当前值
    /// 逐项相等才放行（陈旧载荷必被拒）；`new` 必须先过
    /// [`validate_lane_chains`]（组内升序非空、组间不重叠、组序、设备零延迟、
    /// 声相范围），非规范化载荷在校验期响亮拒绝，⛔ 不静默重排后落盘。
    /// 空表是一等状态（"这条轨没有逐件链"），设成空表 = 清除全部逐件链。
    SetTrackLaneChains {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的逐件链组（空表 = 该轨本来没有逐件链）。
        old_lane_chains: Vec<LaneChainDef>,
        /// 修改后的逐件链组（空表 = 清除）。
        new_lane_chains: Vec<LaneChainDef>,
    },
    /// 设置音轨的**预制状态**（[`TrackV3::preset`]，设计稿 §2.6）。
    ///
    /// 与 [`Op::SetTrackSampler`] 同型：只写这一个字段（`preset_id` /
    /// `bypassed` / `auto_load` / `previous` 整体换值），不碰设备链 /
    /// 宏 / 自动化 / 路由 / 混音标量，也不碰其它轨。设备链与宏的改动
    /// 由各自的 `Op`（`InsertDevice` / `RemoveDevice` / `SetMacro`）表达，
    /// 预制应用时与本变体**同批**提交（提案路径，与 `yeban_edit_notes`
    /// 同一条路径）。两边都是 `Option<TrackPresetState>`：`None` 是一等状态
    /// （“这条轨不用预制”），相等是逐字节 + 同态，因此陈旧载荷必被拒。
    SetTrackPreset {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的预制状态（`None` = 该轨本来不用预制）。
        old_preset: Option<TrackPresetState>,
        /// 修改后的预制状态（`None` = 清除 = 回到“不用预制”）。
        new_preset: Option<TrackPresetState>,
    },
    /// 设置音轨**名字**（[`TrackV3::name`]）。
    ///
    /// ⚠ **本变体补上了什么**：⭐ **在它出现之前，`TrackV3::name` 在操作日志层
    /// 不可表达** —— 唯一的入口是 [`Op::AddTrack`]（建轨时把整个 `TrackV3` 交进去），
    /// 而它之后**没有任何 `Op` 能改名** ⇒ 改名只能"删轨 + 重建"，⭐ 那会**换掉
    /// `EntityId`**、并连带丢掉该轨的设备链 / 自动化 / 路由边（⭐ 那些都以 `track_id` 为键）。
    /// 这是 `ARCH-OPS-001` 那一族的又一处（与 `D27` 补 `AddClip`、`D42` 补
    /// `SetAutomationLane`、以及 [`Op::SetAuthor`] / [`Op::SetTrackMute`] 的成因同型）。
    ///
    /// ⚠ `name` 是**纯展示注记**、⛔ 无身份语义（身份是 [`TrackV3::id`]）⇒ 改它
    /// **不影响任何不变式**，所以本变体只写这一个字段：⛔ 不碰 `volume_db` / `pan` /
    /// `mute` / `solo` / `solo_safe` / `folder_id`，也⛔ 不碰其它轨。
    ///
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类，照 [`Op::SetAuthor`]），⛔ **不是**
    /// `previous_*`（那是 delete/remove 类的惯例）。
    SetTrackName {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的名字。
        old_name: String,
        /// 修改后的名字。
        new_name: String,
    },
    /// 设置音轨**独奏**。
    ///
    /// 与 [`Op::SetTrackMute`] 同族：[`TrackV3::solo`] 也是 `bool`。
    /// `TrackV3::solo_safe` **不在**载荷里 —— 本变体只表达这一个开关，不顺手改别的字段。
    SetTrackSolo {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前独奏。
        old_solo: bool,
        /// 修改后独奏。
        new_solo: bool,
    },
    /// 设置音轨**独奏安全**（[`TrackV3::solo_safe`]；T-FIX-2005645 / 审计 201 F2）。
    ///
    /// 与 [`Op::SetTrackSolo`] 同族：`solo_safe` 也是 `bool`，但语义不同 ——
    /// 它是"别的轨独奏时我也继续发声"的例外开关，不是独奏本身。
    /// 本变体只写这一个字段，⛔ 不碰 `solo` / `mute` / 音量 / 路由。
    SetTrackSoloSafe {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前独奏安全。
        old_solo_safe: bool,
        /// 修改后独奏安全。
        new_solo_safe: bool,
    },
    /// 设置音轨的**显示父级**（`TrackV3::folder_id`，T-FIX-2005608）。
    ///
    /// ⚠ 只改显示父子关系，零音频语义：不碰 `mute` / `solo` / 音量 / 路由 /
    /// 剪辑。父级必须存在且非自身；成环由前置条件响亮拒绝（既有
    /// `ModelError::FolderCycle`）。`None` = 清除父级。
    SetTrackFolder {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的父级（`None` = 根轨）。
        old_folder: Option<EntityId>,
        /// 修改后的父级（`None` = 根轨）。
        new_folder: Option<EntityId>,
    },
    /// 设置音轨作为文件夹时的**折叠态**（`TrackV3::folder_collapsed`，T-FIX-2006437）。
    ///
    /// ⚠ 纯显示状态，零音频语义：只决定编排视图里该文件夹的子轨是否收起。
    /// 与 [`Op::SetTrackFolder`] 同族，随工程保存 / 重开保持；`false` 归一到
    /// `None`（缺省即展开，落盘回到默认形状）。
    SetTrackCollapsed {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的折叠态（`None` 视作 `false`）。
        old_collapsed: bool,
        /// 修改后的折叠态。
        new_collapsed: bool,
    },
    /// 设置音轨**录音就绪**（arm，[`TrackV3::armed`]；T-FIX-2005076）。
    ///
    /// 与 [`Op::SetTrackMute`] / [`Op::SetTrackSolo`] 同族：
    /// [`TrackV3::is_armed`] 解出的是一个 `bool`，载荷也就只有这一对布尔。
    /// 为什么要一个**独立变体**而不是继续把状态留在 UI 属性里：arm 决定"这次录音
    /// 落到哪条轨"（落点解析的第一优先级），它必须**可撤销、可落盘、可事后判断**；
    /// 只写 Slint 数组的开关既进不了撤销栈，也活不过一次重开。
    ///
    /// ⚠ **前置条件**：① 音轨必须存在；② 文档**当前**的解出值
    /// （[`TrackV3::is_armed`]，`None` 视作 `false`）必须等于 `old_armed`，否则
    /// [`ModelError::OpStateMismatch`]；③ 目标轨必须是 [`TrackKind::Audio`]，
    /// 否则 [`ModelError::OpStateMismatch`] —— 把 MIDI/Aux 轨标成待录会让录音
    /// 无处可落（采到的音频摆到 MIDI 轨上是"看起来摆了、其实听不见"的假成功）。
    ///
    /// ⚠ 落盘形状：`new_armed == true` ⇒ `Some(true)`；`false` ⇒ `None`
    /// （缺省即未待录，⛔ 不写 `Some(false)`）⇒ 关掉待录之后工程字节回到默认形状。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `mute` / `solo` / `solo_safe` / 音量 / 路由，
    /// ⛔ 不改其它轨的待录（多条待录是**合法**状态，由落点解析决定谁胜出）。
    SetTrackArmed {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前待录（解出值）。
        old_armed: bool,
        /// 修改后待录。
        new_armed: bool,
    },
    /// 设置音轨**冻结**（[`TrackV3::frozen`]；T-FIX-2005087，冻结 S1）。
    ///
    /// 与 [`Op::SetTrackMute`] / [`Op::SetTrackSolo`] / [`Op::SetTrackArmed`] 同族：
    /// [`TrackV3::is_frozen`] 解出的是一个 `bool`，载荷也就只有这一对布尔。
    /// 为什么要一个**独立变体**而不是继续把状态留在 UI 属性里：冻结决定"这条轨
    /// 不再实时渲染"（S2 的渲染旁路消费它），它必须**可撤销、可落盘、可事后判断**；
    /// 只写 Slint 数组的开关既进不了撤销栈，也活不过一次重开。
    ///
    /// ⚠ **前置条件**：① 音轨必须存在；② 文档**当前**的解出值
    /// （[`TrackV3::is_frozen`]，`None` 视作 `false`）必须等于 `old_frozen`，否则
    /// [`ModelError::OpStateMismatch`]。③ 本变体**不限轨道种类**（与 `SetTrackArmed`
    /// 仅限 Audio 不同）：冻结是对整条轨的渲染旁路，MIDI / Audio / Aux 轨同样可冻结，
    /// 冻结后的播放取哪路音频由 S2 按轨种落实。
    ///
    /// ⚠ 落盘形状：`new_frozen == true` ⇒ `Some(true)`；`false` ⇒ `None`
    /// （缺省即未冻结，⛔ 不写 `Some(false)`）⇒ 解冻之后工程字节回到默认形状。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `mute` / `solo` / `solo_safe` / 音量 / 路由，
    /// ⛔ 不改其它轨的冻结（多条冻结是**合法**状态）。
    SetTrackFrozen {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前冻结（解出值）。
        old_frozen: bool,
        /// 修改后冻结。
        new_frozen: bool,
    },
    /// 设置音轨**延时**（[`TrackV3::delay_samples`]，单位：采样）。
    ///
    /// 手动相位对齐第一层。为什么必须有这个变体（而不是复用 [`Op::SetParam`]）：
    /// `SetParam` 的载荷是 `f32` + [`AutomationTarget`]，而延时是 `i32` 采样数，
    /// 且没有对应的自动化目标 ⇒ 延时在操作日志层**不可表达**（与
    /// [`Op::SetTrackMute`] 不得不用 `bool` 载荷的理由同型）。
    ///
    /// ⚠ **前置条件**：① 音轨必须存在；② 文档**当前**的 `delay_samples`
    /// （`None` 视作 0）必须等于 `old_delay_samples`，否则
    /// [`ModelError::OpStateMismatch`]；③ 新值必须在
    /// ±[`crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES`] 内，否则
    /// [`ModelError::TrackDelayOutOfRange`]（与 [`TrackV3::validate`] 同一条口径）。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `volume_db` / `pan` / `mute` / `solo` /
    /// `invert_polarity`。`apply` 时 0 归一化为 `None`（缺省即无延时，落盘不变）。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类），⛔ 不是 `previous_*`。
    SetTrackDelay {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前延时（采样；`None` 视作 0 的解出值）。
        old_delay_samples: i32,
        /// 修改后延时（采样，必须在
        /// ±[`crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES`] 内）。
        new_delay_samples: i32,
    },
    /// 设置音轨**调律偏移**（[`TrackV3::tune_offset_cents`]）。
    ///
    /// B8（第四份报告，本轮最想要）：一条轨整体偏离标准音高时在轨上一次性修正。
    /// 与 [`Op::SetTrackDelay`] 同族（音轨级静态混音/音高标量，`old_*` / `new_*`
    /// 载荷），但单位是**音分**（`f64`，可带小数：`432 Hz` 相对 `440 Hz` 约 `−31.77`）。
    ///
    /// ⚠ **前置条件**：① 音轨必须存在；② 文档**当前**的 `tune_offset_cents`
    /// （`None` 视作 0.0）必须**逐位**等于 `old_tune_cents`（`same_f64`，与
    /// [`Op::SetTempo`] 同口径；`−0.0` 先归一化为 `+0.0` —— 两者语义相同，
    /// `apply` 本就把 `0.0` 存为 `None`），否则
    /// [`ModelError::OpStateMismatch`]；③ 新值必须有限且在
    /// ±[`crate::music::TRACK_TUNE_MAX_ABS_CENTS`] 内，否则
    /// [`ModelError::TrackTuneOutOfRange`]（与 [`TrackV3::validate`] 同一条口径）。
    ///
    /// ⚠ 本变体只写这一个字段：⛔ 不碰 `volume_db` / `pan` / `mute` / `solo` /
    /// `delay_samples` / `invert_polarity`。`apply` 时 `0.0` / `−0.0` 归一化为 `None`
    /// （缺省即无偏移，落盘不变）。⛔ 不改 SFZ region 自带的 `tune`（那是库文件值），
    /// 两者在渲染时**相加**（轨偏移是增量）。
    /// ⚠ 命名用 `old_*` / `new_*`（**set** 类），⛔ 不是 `previous_*`。
    SetTrackTune {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前调律偏移（音分；`None` 视作 0.0 的解出值）。
        old_tune_cents: f64,
        /// 修改后调律偏移（音分，必须有限且在
        /// ±[`crate::music::TRACK_TUNE_MAX_ABS_CENTS`] 内）。
        new_tune_cents: f64,
    },
    /// 设置音轨**极性反转**（[`TrackV3::invert_polarity`]）。
    ///
    /// 手动相位对齐第一层。与 [`Op::SetTrackMute`] 同族：
    /// [`TrackV3::invert_polarity`] 是 `bool`，`SetParam` 的 `f32` 载荷带不动。
    /// ⚠ 本变体只写这一个开关：⛔ 不碰 `delay_samples` 与其它混音字段。
    SetTrackPolarity {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前极性反转。
        old_invert: bool,
        /// 修改后极性反转。
        new_invert: bool,
    },
    /// 设置宏位置。
    SetMacro {
        /// 目标音轨。
        track_id: EntityId,
        /// 宏下标。
        macro_index: usize,
        /// 修改前位置 0.0..=1.0。
        old_val: f32,
        /// 修改后位置 0.0..=1.0。
        new_val: f32,
    },
    /// 整体替换宏的映射列表（宏映射的建立 / 改绑 / 删除都走这一个变体）。
    ///
    /// 陈旧载荷校验与 [`Op::SetMacro`] 同契约：`old_mappings` 必须与文档现值
    /// **逐项相等**，否则 [`ModelError::OpStateMismatch`]（见 [`Op::precondition`]）。
    /// 空列表是一等状态 = 清空全部映射（⛔ 不是"丢失"）。
    /// T-FIX-96（2026-11-24）落地本变体，解除 `bridge::MACRO_MAPPING_PANEL_NOT_WIRED`
    /// （当时旧名 `MACRO_MAPPING_NO_WRITE_PATH`，写路径落地后随 ISS-MWTZ18HO 名实对齐改名）
    /// 所记录的写入口缺口（宏映射面板改绑路径的前提）。
    SetMacroMappings {
        /// 目标音轨。
        track_id: EntityId,
        /// 宏下标。
        macro_index: usize,
        /// 修改前的映射列表（必须与文档现值逐项相等）。
        old_mappings: Vec<crate::project::MacroMapping>,
        /// 修改后的映射列表（逐项过 [`MacroMapping::validate`]）。
        new_mappings: Vec<crate::project::MacroMapping>,
    },
    /// 新增或更新一个自动化点。
    SetAutomationPoint {
        /// 自动化泳道目标。
        target: AutomationTarget,
        /// 自动化点身份。
        point_id: EntityId,
        /// 修改前的点（`None` 表示该点原先不存在）。
        old_point: Option<AutomationPoint>,
        /// 修改后的点。
        new_point: AutomationPoint,
    },
    /// 删除自动化点（自带撤销载荷）。
    RemoveAutomationPoint {
        /// 自动化泳道目标。
        target: AutomationTarget,
        /// 自动化点身份。
        point_id: EntityId,
        /// 删除前的点。
        previous_point: AutomationPoint,
    },
    /// 新增或整体替换一条自动化泳道（含其采样点、读开关、写模式与取值域）。
    ///
    /// `old_lane == None` 表示**新建**；其逆操作是 [`Op::RemoveAutomationLane`]。
    ///
    /// 为什么必须有这个变体：在它出现之前，"一条泳道"只能被采样点**隐式**携带
    /// —— `SetAutomationPoint` 会在目标上自动建一条默认泳道，而没有任何变体能把
    /// "这条泳道是否参与播放（`read_enabled`）/ 录制写模式 / 取值域"表达出来。
    /// 于是规范要求的"自动化曲线"在操作日志层不可表达（与 ADR-0001 D12/D27 同一族）。
    SetAutomationLane {
        /// 自动化泳道目标（同时是泳道的键与身份）。
        target: AutomationTarget,
        /// 修改前的泳道（`None` 表示原先没有这条泳道）。
        old_lane: Option<AutomationLane>,
        /// 修改后的泳道。
        new_lane: AutomationLane,
    },
    /// 删除一条自动化泳道（自带撤销载荷）。
    RemoveAutomationLane {
        /// 自动化泳道目标。
        target: AutomationTarget,
        /// 删除前的完整泳道。
        previous_lane: AutomationLane,
    },
    /// 新增、更新或清空一个曲式段落。
    ///
    /// `old_section == None` 且 `new_section` 存在表示**新建**；
    /// 其逆操作是 [`Op::RemoveSection`]（见模块级"规范缺口留痕"）。
    SetSection {
        /// 段落身份。
        section_id: EntityId,
        /// 修改前的段落。
        old_section: Option<SectionV3>,
        /// 修改后的段落。
        new_section: SectionV3,
    },
    /// 删除曲式段落（自带撤销载荷）。
    ///
    /// 本变体是对架构 §6.1 全集的补齐：没有它，`SetSection { old_section: None }`
    /// 不可逆，`MUST-GATE-010` 必然失败。
    RemoveSection {
        /// 段落身份。
        section_id: EntityId,
        /// 删除前的段落。
        previous_section: SectionV3,
    },
    /// 新增、更新或清空一个场景。
    SetScene {
        /// 场景身份。
        scene_id: EntityId,
        /// 修改前的场景。
        old_scene: Option<SceneV3>,
        /// 修改后的场景。
        new_scene: SceneV3,
    },
    /// 删除场景（自带撤销载荷）。与 [`Op::RemoveSection`] 同因补齐。
    RemoveScene {
        /// 场景身份。
        scene_id: EntityId,
        /// 删除前的场景。
        previous_scene: SceneV3,
    },
    /// 添加通用播放标记点。
    AddPlaybackMarker {
        /// 完整标记（自带身份 ⇒ 删除逆操作无需读文档）。
        marker: PlaybackMarker,
    },
    /// 删除通用播放标记点（自带撤销载荷）。
    DeletePlaybackMarker {
        /// 被删除的完整标记。
        marker: PlaybackMarker,
    },
    /// 重命名通用播放标记点（只改 `label`）。
    ///
    /// ⚠ **本变体补上了什么**：在它出现之前，`PlaybackMarker::label` 在操作日志层
    /// 不可表达 —— 唯一的入口是 [`Op::AddPlaybackMarker`]（插入时把整个 `PlaybackMarker`
    /// 交进去），而它之后**没有任何 `Op` 能改名** ⇒ 改名只能"删 + 加"。这个实体上
    /// "删 + 加"有一个坏处：[`Op::DeletePlaybackMarker`] + [`Op::AddPlaybackMarker`]
    /// 会换身份（`id` 是新生成的），而播放头跳转与撤销历史按身份认标记 ⇒ 改名后
    /// 跳转目标与历史记录都会断。这是 `ARCH-OPS-001` 那一族的又一处（与
    /// [`Op::SetTrackName`]、[`Op::SetClipName`]、[`Op::SetDeviceName`] 的成因同型）。
    ///
    /// ⚠ **为何安全**：`label` 是**纯展示注记**、⛔ 无身份语义 —— 标记身份是
    /// [`PlaybackMarker::id`]，位置是 [`PlaybackMarker::tick`] ⇒ 改 `label`
    /// ⛔ 不动身份、⛔ 不动位置、⛔ 不让任何引用悬空。本变体只写这一个字段：⛔ 不碰
    /// `id` / `tick`。⚠ 寻址用 `id` 一个身份、⛔ 不用下标（`markers` 是 `Vec`，
    /// 增删会移位下标）。⚠ 命名用 `old_*` / `new_*`（**set** 类，照
    /// [`Op::SetTrackName`] / [`Op::SetClipName`] / [`Op::SetDeviceName`]），
    /// 字段名用 `label`（照 [`PlaybackMarker::label`]，⛔ 不是 `name`）。
    /// ⚠ **前置**：① 标记必须存在；② 当前 `label` 必须逐字节等于 `old_label`
    /// （陈旧载荷 ⇒ [`ModelError::OpStateMismatch`]）。
    RenamePlaybackMarker {
        /// 目标标记身份。
        id: EntityId,
        /// 修改前的显示名。
        old_label: String,
        /// 修改后的显示名。
        new_label: String,
    },
    /// 原子批处理：整体成功或整体不生效。
    Batch {
        /// 子操作（按顺序应用）。
        ops: Vec<Op>,
        /// 批次描述（用于界面显示与审计）。
        description: String,
    },
}

/// 判断两个 `f32` 是否**逐位**相同（避免 `NaN`/`-0.0` 带来的语义歧义）。
#[must_use]
fn same_f32(left: f32, right: f32) -> bool {
    left.to_bits() == right.to_bits()
}

/// 判断两个速度 `f64` 是否**逐位**相同（与 [`same_f32`] 同一条口径）。
///
/// ⚠ 逐位而不是 `==`：`NaN` 的两个实例用 `==` 比较**不相等**、而 `-0.0 == 0.0` 用 `==`
/// 却**相等** ⇒ 逐位让"同一个 NaN 载荷"也被一致地判为不匹配（`NaN` 本来就不在
/// [`MIN_BPM`]..=[`MAX_BPM`] 区间内，故两层防线各自独立）。
#[must_use]
fn same_f64(left: f64, right: f64) -> bool {
    left.to_bits() == right.to_bits()
}

/// 把 `-0.0` 归一化为 `+0.0`：调律偏移里两者语义相同（`apply` 本就把 `0.0` 存为
/// `None`），但 `same_f64` 的逐位比较会把它们判成不同 —— 不归一化，`0.0 → -0.0`
/// 的设定在撤销时会被 `OpStateMismatch` 拒收（M1-D2）。
#[must_use]
fn canonical_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// 判断两个**可选** `f64` 是否逐位相同（`SetTempoPoint` 用）。
#[must_use]
fn same_optional_f64(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => same_f64(a, b),
        _ => false,
    }
}

/// 判断两个**可选** `f32` 是否逐位相同（`SetClipGain` 的增益与
/// `SetNoteExpression` 的概率共用同一条口径）。
#[must_use]
fn same_optional_f32(left: Option<f32>, right: Option<f32>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => same_f32(a, b),
        _ => false,
    }
}

/// 计算平移后的 tick；越出 `u64` 表示非法。
#[must_use]
fn shifted_tick(start_tick: u64, delta_tick: i64) -> Option<u64> {
    let shifted = i128::from(start_tick) + i128::from(delta_tick);
    if shifted < 0 || shifted > i128::from(u64::MAX) {
        None
    } else {
        u64::try_from(shifted).ok()
    }
}

/// 计算平移后的音高；越出 `0..=127` 表示非法。
#[must_use]
fn shifted_pitch(pitch: u8, delta_pitch: i8) -> Option<u8> {
    let shifted = i16::from(pitch) + i16::from(delta_pitch);
    if (0..=127).contains(&shifted) {
        u8::try_from(shifted).ok()
    } else {
        None
    }
}

/// 只读查询片段中的音符。
fn find_note<'a>(
    doc: &'a YebanProjectV1,
    clip_id: &EntityId,
    note_id: &EntityId,
) -> Result<Option<&'a MidiNote>, ModelError> {
    doc.note(clip_id, note_id).map(Some).or_else(|error| {
        if matches!(error, ModelError::NoteNotFound { .. }) {
            Ok(None)
        } else {
            Err(error)
        }
    })
}

impl Op {
    #[inline]
    fn reject_if(&self, mismatch: bool) -> Result<(), ModelError> {
        if mismatch {
            Err(ModelError::op_state_mismatch(self.name()))
        } else {
            Ok(())
        }
    }

    /// 合并判据使用的**音符多重集指纹**（绝对 tick 第一列；忽略音符身份）。
    ///
    /// `MidiNote` 没有 `Ord`（含 `f32` / `SlideConfig`），因此不构造 map 键；
    /// 直接把所有会落盘的非身份字段按固定顺序展开成字符串，再排序比较。
    /// `probability` 走 `to_bits`，避免 `-0.0`/`0.0` 的显示差异吞掉一位。
    fn clip_merge_note_signature(note: &MidiNote, absolute_start: u64) -> String {
        format!(
            "{absolute_start}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
            note.duration_ticks,
            note.pitch,
            note.velocity,
            note.channel,
            note.probability.map(f32::to_bits),
            note.ratchet,
            note.micro_timing_ticks,
            note.slide
                .map(|slide| (slide.duration_ticks, slide.target_pitch, slide.curve)),
            note.pitch_bend_curve,
            note.syllable,
            note.phonemes
        )
    }

    /// 一条摆放的 MIDI 音符指纹集合（按摆放内 tick 平移到绝对 tick）。
    fn clip_merge_signatures(
        doc: &YebanProjectV1,
        placement: &ClipPlacement,
    ) -> Result<Vec<String>, ModelError> {
        let clip = doc
            .clip_pool
            .get(&placement.clip_id)
            .ok_or(ModelError::clip_not_found(placement.clip_id))?;
        let ClipContent::Midi { notes } = &clip.content else {
            return Err(ModelError::clip_content_kind_mismatch(placement.clip_id));
        };
        let mut signatures = Vec::with_capacity(notes.len());
        for note in notes.values() {
            let absolute_start = placement.start_tick.checked_add(note.start_tick).ok_or(
                ModelError::merge_placements_invalid("note start tick overflows the timeline"),
            )?;
            signatures.push(Self::clip_merge_note_signature(note, absolute_start));
        }
        Ok(signatures)
    }

    /// 合并操作的地基：校验旧摆放的排列/内容，返回 `(合并起点, 合并时长)`。
    fn validate_merge_placements(
        doc: &YebanProjectV1,
        track_id: EntityId,
        old_placements: &[ClipPlacement],
    ) -> Result<(u64, u64), ModelError> {
        if old_placements.len() < 2 {
            return Err(ModelError::merge_placements_invalid(
                "merge needs at least two placements",
            ));
        }
        let track = doc.track(&track_id)?;
        let mut seen = std::collections::BTreeSet::new();
        for placement in old_placements {
            if !seen.insert(placement.id) {
                return Err(ModelError::merge_placements_invalid(
                    "duplicate placement id in merge payload",
                ));
            }
            let current = track
                .clips
                .get(&placement.id)
                .ok_or(ModelError::clip_placement_not_found(placement.id))?;
            if current != placement {
                return Err(ModelError::op_state_mismatch("MergeClipPlacements"));
            }
            placement.validate()?;
            // 当前合并只对"普通 MIDI 摆放"给出确定语义：循环会展开成重复音符、
            // 静音/淡入淡出/素材偏移各有独立语义；这些字段一旦参与，聚合不变量
            // 就不再是单一的时长和/音符多重集。⛔ 不猜，前置条件直接拒。
            if placement.loop_config != LoopConfig::default()
                || placement.muted
                || placement.fade_in_ticks.is_some()
                || placement.fade_out_ticks.is_some()
                || placement.offset_samples.is_some()
                || placement.source_start_samples.is_some()
            {
                return Err(ModelError::merge_placements_invalid(
                    "merge only accepts plain MIDI placements (no loop/mute/fade/offset/source start)",
                ));
            }
            if !doc.clip_pool.contains_key(&placement.clip_id) {
                return Err(ModelError::clip_not_found(placement.clip_id));
            }
            let ClipContent::Midi { .. } = &doc.clip_pool[&placement.clip_id].content else {
                return Err(ModelError::clip_content_kind_mismatch(placement.clip_id));
            };
        }
        let merged_start = old_placements[0].start_tick;
        let mut cursor = merged_start;
        for (index, placement) in old_placements.iter().enumerate() {
            if placement.start_tick != cursor {
                return Err(ModelError::MergePlacementsInvalid {
                    detail: if index == 0 {
                        "old placements must be sorted by start tick"
                    } else if placement.start_tick < cursor {
                        "old placements overlap"
                    } else {
                        "old placements have a gap"
                    },
                });
            }
            cursor = cursor.checked_add(placement.duration_ticks).ok_or(
                ModelError::merge_placements_invalid("merged duration overflows tick space"),
            )?;
        }
        let merged_duration =
            cursor
                .checked_sub(merged_start)
                .ok_or(ModelError::merge_placements_invalid(
                    "merged duration underflows tick space",
                ))?;
        if merged_duration == 0 {
            return Err(ModelError::merge_placements_invalid(
                "merged duration is zero",
            ));
        }
        Ok((merged_start, merged_duration))
    }

    /// `Op` 的 JSON 变体名（与 `schemas/ops.schema.json` 的键一致）。
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AddNote { .. } => "AddNote",
            Self::DeleteNote { .. } => "DeleteNote",
            Self::MoveNote { .. } => "MoveNote",
            Self::ModifyNoteVelocity { .. } => "ModifyNoteVelocity",
            Self::SetNoteTiming { .. } => "SetNoteTiming",
            Self::SetNoteExpression { .. } => "SetNoteExpression",
            Self::SetNotePitchShape { .. } => "SetNotePitchShape",
            Self::SetNotePitchBendPoint { .. } => "SetNotePitchBendPoint",
            Self::AddClip { .. } => "AddClip",
            Self::RemoveClip { .. } => "RemoveClip",
            Self::SetClipName { .. } => "SetClipName",
            Self::SetClipGain { .. } => "SetClipGain",
            Self::SetClipAudioTransform { .. } => "SetClipAudioTransform",
            Self::SetClipAsset { .. } => "SetClipAsset",
            Self::AddRoutingNode { .. } => "AddRoutingNode",
            Self::RemoveRoutingNode { .. } => "RemoveRoutingNode",
            Self::AddClipPlacement { .. } => "AddClipPlacement",
            Self::RemoveClipPlacement { .. } => "RemoveClipPlacement",
            Self::MergeClipPlacements { .. } => "MergeClipPlacements",
            Self::MoveClipPlacement { .. } => "MoveClipPlacement",
            Self::MoveClipPlacementToTrack { .. } => "MoveClipPlacementToTrack",
            Self::SetClipPlacementMuted { .. } => "SetClipPlacementMuted",
            Self::SetClipPlacementOffset { .. } => "SetClipPlacementOffset",
            Self::SetClipPlacementSourceStart { .. } => "SetClipPlacementSourceStart",
            Self::SetClipPlacementLoop { .. } => "SetClipPlacementLoop",
            Self::SetClipPlacementDuration { .. } => "SetClipPlacementDuration",
            Self::SetClipPlacementFade { .. } => "SetClipPlacementFade",
            Self::SetClipTakes { .. } => "SetClipTakes",
            Self::AddTrack { .. } => "AddTrack",
            Self::RemoveTrack { .. } => "RemoveTrack",
            Self::MoveTrack { .. } => "MoveTrack",
            Self::ConnectRouting { .. } => "ConnectRouting",
            Self::DisconnectRouting { .. } => "DisconnectRouting",
            Self::SetRoutingGain { .. } => "SetRoutingGain",
            Self::InsertDevice { .. } => "InsertDevice",
            Self::RemoveDevice { .. } => "RemoveDevice",
            Self::MoveDevice { .. } => "MoveDevice",
            Self::SetDeviceName { .. } => "SetDeviceName",
            Self::SetDeviceBypassed { .. } => "SetDeviceBypassed",
            Self::SetPluginBinding { .. } => "SetPluginBinding",
            Self::SetParam { .. } => "SetParam",
            Self::SetTrackMute { .. } => "SetTrackMute",
            Self::SetTrackName { .. } => "SetTrackName",
            Self::SetTrackColor { .. } => "SetTrackColor",
            Self::SetTrackSampler { .. } => "SetTrackSampler",
            Self::SetTrackLaneChains { .. } => "SetTrackLaneChains",
            Self::SetTrackPreset { .. } => "SetTrackPreset",
            Self::SetTransportConfig { .. } => "SetTransportConfig",
            Self::SetAudioConfig { .. } => "SetAudioConfig",
            Self::SetRngSeed { .. } => "SetRngSeed",
            Self::SetTempo { .. } => "SetTempo",
            Self::SetTempoPoint { .. } => "SetTempoPoint",
            Self::SetAuthor { .. } => "SetAuthor",
            Self::SetTitle { .. } => "SetTitle",
            Self::SetDescription { .. } => "SetDescription",
            Self::SetTags { .. } => "SetTags",
            Self::SetLyrics { .. } => "SetLyrics",
            Self::SetTimeSignature { .. } => "SetTimeSignature",
            Self::SetTimeSignaturePoint { .. } => "SetTimeSignaturePoint",
            Self::SetKeySignature { .. } => "SetKeySignature",
            Self::SetAsset { .. } => "SetAsset",
            Self::RemoveAsset { .. } => "RemoveAsset",
            Self::SetTrackSolo { .. } => "SetTrackSolo",
            Self::SetTrackSoloSafe { .. } => "SetTrackSoloSafe",
            Self::SetTrackFolder { .. } => "SetTrackFolder",
            Self::SetTrackCollapsed { .. } => "SetTrackCollapsed",
            Self::SetTrackArmed { .. } => "SetTrackArmed",
            Self::SetTrackFrozen { .. } => "SetTrackFrozen",
            Self::SetTrackDelay { .. } => "SetTrackDelay",
            Self::SetTrackTune { .. } => "SetTrackTune",
            Self::SetTrackPolarity { .. } => "SetTrackPolarity",
            Self::SetMacro { .. } => "SetMacro",
            Self::SetMacroMappings { .. } => "SetMacroMappings",
            Self::SetAutomationPoint { .. } => "SetAutomationPoint",
            Self::RemoveAutomationPoint { .. } => "RemoveAutomationPoint",
            Self::SetAutomationLane { .. } => "SetAutomationLane",
            Self::RemoveAutomationLane { .. } => "RemoveAutomationLane",
            Self::SetSection { .. } => "SetSection",
            Self::RemoveSection { .. } => "RemoveSection",
            Self::SetScene { .. } => "SetScene",
            Self::RemoveScene { .. } => "RemoveScene",
            Self::AddPlaybackMarker { .. } => "AddPlaybackMarker",
            Self::DeletePlaybackMarker { .. } => "DeletePlaybackMarker",
            Self::RenamePlaybackMarker { .. } => "RenamePlaybackMarker",
            Self::Batch { .. } => "Batch",
        }
    }

    /// 只读前置条件检查：本操作能否作用在 `doc` 上。
    ///
    /// 逆操作的可应用性也用它判定，因此 [`Op::invert`] 能可靠地拒绝
    /// "把一个 Op 的逆操作打到另一份文档上"。
    ///
    /// # Errors
    ///
    /// 引用缺失、载荷与文档状态不一致、或数值非法时返回对应 [`ModelError`]。
    pub fn precondition(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        match self {
            Self::AddNote {
                track_id,
                clip_id,
                note,
            } => {
                doc.track(track_id)?;
                note.validate()?;
                if find_note(doc, clip_id, &note.id)?.is_some() {
                    return Err(ModelError::duplicate_entity_id(note.id));
                }
                Ok(())
            }
            Self::DeleteNote {
                track_id,
                clip_id,
                note_id,
                previous_note,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(current != previous_note)?;
                Ok(())
            }
            Self::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(shifted_tick(current.start_tick, *delta_tick).is_none())?;
                if shifted_pitch(current.pitch, *delta_pitch).is_none() {
                    return Err(ModelError::PitchOutOfRange {
                        value: u16::from(current.pitch),
                    });
                }
                Ok(())
            }
            Self::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id,
                old_vel,
                new_vel,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(current.velocity != *old_vel)?;
                if *new_vel > crate::music::MIDI_VELOCITY_MAX {
                    return Err(ModelError::VelocityOutOfRange {
                        value: u16::from(*new_vel),
                    });
                }
                Ok(())
            }
            Self::SetNoteTiming {
                track_id,
                clip_id,
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_duration_ticks,
                ..
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                // 两个旧值必须**同时**对上：它们是一次时间变换的完整撤销载荷。
                self.reject_if(
                    current.start_tick != *old_start_tick
                        || current.duration_ticks != *old_duration_ticks,
                )?;
                // 与 `MidiNote::validate` 同一条 `ZeroDuration` 口径（⛔ 不自造新错误变体）。
                if *new_duration_ticks == 0 {
                    return Err(ModelError::ZeroDuration);
                }
                Ok(())
            }
            Self::SetNoteExpression {
                track_id,
                clip_id,
                note_id,
                old_probability,
                old_ratchet,
                old_micro_timing_ticks,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                // 三个旧值必须**同时**对上：它们是一次表达编辑的完整撤销载荷。
                // `probability` 逐位（`-0.0` 与 `0.0` 位不同）；两个整数直接比较。
                self.reject_if(
                    !same_optional_f32(*old_probability, current.probability)
                        || *old_ratchet != current.ratchet
                        || *old_micro_timing_ticks != current.micro_timing_ticks,
                )?;
                // ⚠ 值域**照抄** `MidiNote::validate` 的同三条（⛔ 不自造新错误变体）：
                // 否则 `apply` 会写出一份 `validate()` 拒绝的文档。
                if let Some(probability) = new_probability
                    && (!probability.is_finite()
                        || !(crate::music::PROBABILITY_MIN..=crate::music::PROBABILITY_MAX)
                            .contains(probability))
                {
                    return Err(ModelError::probability_out_of_range(*probability));
                }
                if let Some(ratchet) = new_ratchet
                    && !(crate::music::RATCHET_MIN..=crate::music::RATCHET_MAX).contains(ratchet)
                {
                    return Err(ModelError::RatchetOutOfRange { value: *ratchet });
                }
                if let Some(micro_timing) = new_micro_timing_ticks
                    && !(-crate::music::MICRO_TIMING_MAX_ABS..=crate::music::MICRO_TIMING_MAX_ABS)
                        .contains(micro_timing)
                {
                    return Err(ModelError::MicroTimingOutOfRange {
                        value: i32::from(*micro_timing),
                    });
                }
                Ok(())
            }
            Self::SetNotePitchShape {
                track_id,
                clip_id,
                note_id,
                old_bend,
                old_slide,
                new_bend,
                new_slide,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                // 两个旧值必须**同时**对上：它们是一次形状编辑的完整撤销载荷。
                // `Vec` / `Option<SlideConfig>` 都是值比较（`SlideConfig` 是 `Eq`）。
                self.reject_if(
                    *old_bend != current.pitch_bend_curve || *old_slide != current.slide,
                )?;
                // ⚠ 值域**照抄** `MidiNote::validate`（⛔ 不自造新错误变体）：
                // 顺序也照抄它 —— 先滑音（`SlideConfig::validate`：目标音高 → 时值），
                // 后弯音（升序 → `cents`，`ADR-0012` D7），否则 `commit` 会写出一份
                // `validate()` 拒绝的文档。
                if let Some(slide) = new_slide {
                    slide.validate()?;
                }
                crate::music::validate_pitch_bend_curve(new_bend)?;
                Ok(())
            }
            Self::SetNotePitchBendPoint {
                track_id,
                clip_id,
                note_id,
                tick,
                old_cents,
                new_cents,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(old_cents.is_none() && new_cents.is_none())?;
                // ⭐ 现值必须逐位等于 `old_cents`（⛔ 不信调用方声明的旧状态）。
                // `None` 的含义是"该 tick 没有点"，与 `pitch_bend_curve` 的**缺席**
                // 同一语义 —— 因此这里比较的是"有没有这个 tick 的点"。
                let actual = current
                    .pitch_bend_curve
                    .iter()
                    .find_map(|&(t, cents)| (t == *tick).then_some(cents));
                self.reject_if(actual != *old_cents)?;
                if let Some(cents) = new_cents
                    && !(-crate::music::PITCH_BEND_CENTS_MAX_ABS
                        ..=crate::music::PITCH_BEND_CENTS_MAX_ABS)
                        .contains(cents)
                {
                    return Err(ModelError::pitch_bend_out_of_range(
                        i32::from(*cents),
                        *tick,
                    ));
                }
                Ok(())
            }
            Self::AddClipPlacement {
                track_id,
                placement,
            } => {
                let track = doc.track(track_id)?;
                placement.validate()?;
                if !doc.clip_pool.contains_key(&placement.clip_id) {
                    return Err(ModelError::clip_not_found(placement.clip_id));
                }
                if track.clips.contains_key(&placement.id) {
                    return Err(ModelError::duplicate_entity_id(placement.id));
                }
                Ok(())
            }
            Self::RemoveClipPlacement {
                track_id,
                placement_id,
                previous_placement,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current != previous_placement)?;
                // take 组的撤销载荷不在本变体里 ⇒ 带着组删除会让组悬空。
                // 响亮拒绝：调用方先 SetClipTakes(None) 拆组，再删摆放。
                if doc.take_groups.contains_key(placement_id) {
                    return Err(ModelError::TakeGroupBlocksRemoval {
                        placement: *placement_id,
                    });
                }
                Ok(())
            }
            Self::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
            } => {
                let (merged_start, merged_duration) =
                    Self::validate_merge_placements(doc, *track_id, old_placements)?;
                new_placement.validate()?;
                new_clip.content.validate()?;
                let track = doc.track(track_id)?;
                if new_placement.clip_id != new_clip.id {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement clip_id must equal new_clip id",
                    ));
                }
                if new_placement.id == new_clip.id {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement id and new clip id must differ",
                    ));
                }
                if track.clips.contains_key(&new_placement.id) {
                    return Err(ModelError::duplicate_entity_id(new_placement.id));
                }
                if doc.clip_pool.contains_key(&new_clip.id) {
                    return Err(ModelError::duplicate_entity_id(new_clip.id));
                }
                if new_placement.start_tick != merged_start
                    || new_placement.duration_ticks != merged_duration
                {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement span must equal the old duration sum",
                    ));
                }
                if new_placement.loop_config != LoopConfig::default()
                    || new_placement.muted
                    || new_placement.fade_in_ticks.is_some()
                    || new_placement.fade_out_ticks.is_some()
                    || new_placement.offset_samples.is_some()
                    || new_placement.source_start_samples.is_some()
                {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement must be a plain MIDI placement",
                    ));
                }
                let ClipContent::Midi { notes } = &new_clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(new_clip.id));
                };
                let mut expected = Vec::new();
                for placement in old_placements {
                    expected.extend(Self::clip_merge_signatures(doc, placement)?);
                }
                let mut actual = Vec::with_capacity(notes.len());
                for note in notes.values() {
                    let absolute_start = merged_start.checked_add(note.start_tick).ok_or(
                        ModelError::merge_placements_invalid(
                            "merged note start tick overflows the timeline",
                        ),
                    )?;
                    actual.push(Self::clip_merge_note_signature(note, absolute_start));
                }
                expected.sort_unstable();
                actual.sort_unstable();
                if expected != actual {
                    return Err(ModelError::merge_placements_invalid(
                        "new clip note multiset does not match the old placements",
                    ));
                }
                Ok(())
            }
            Self::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                // ⚠ `u64` 的比较是**值比较** ⇒ 陈旧载荷必被拒。
                self.reject_if(current.duration_ticks != *old_duration_ticks)?;
                // ⚠ **新值必须 ≥ 1**：⭐ 与 [`ClipPlacement::validate`] 同一条 `ZeroDuration`
                // 口径（⭐ ⛔ 不自造新错误变体）。
                if *new_duration_ticks == 0 {
                    return Err(ModelError::ZeroDuration);
                }
                // ⭐ T-FIX-489：缩到比现有淡入/淡出还短 ⇒ 两端包络会在中间互相吃掉
                // （[`ClipPlacement::validate`] 的同一条口径）。⛔ 不在这里偷偷改淡值：
                // 拒绝并报告，调用方先发一条 [`Op::SetClipPlacementFade`] 收窄淡出。
                let fade_in = current.fade_in_ticks.unwrap_or(0);
                let fade_out = current.fade_out_ticks.unwrap_or(0);
                if fade_in > *new_duration_ticks
                    || fade_out > *new_duration_ticks
                    || fade_in.saturating_add(fade_out) > *new_duration_ticks
                {
                    return Err(ModelError::ClipFadeOutOfRange {
                        fade_in_ticks: fade_in,
                        fade_out_ticks: fade_out,
                        duration_ticks: *new_duration_ticks,
                    });
                }
                Ok(())
            }
            Self::SetClipPlacementFade {
                track_id,
                placement_id,
                old_fade_in_ticks,
                old_fade_out_ticks,
                new_fade_in_ticks,
                new_fade_out_ticks,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                // ⚠ `Option` 逐字段**值比较**（`None` 与 `Some(0)` 不等价）⇒ 陈旧载荷必被拒。
                self.reject_if(
                    current.fade_in_ticks != *old_fade_in_ticks
                        || current.fade_out_ticks != *old_fade_out_ticks,
                )?;
                let fade_in = new_fade_in_ticks.unwrap_or(0);
                let fade_out = new_fade_out_ticks.unwrap_or(0);
                if *new_fade_in_ticks == Some(0) || *new_fade_out_ticks == Some(0) {
                    return Err(ModelError::ClipFadeOutOfRange {
                        fade_in_ticks: fade_in,
                        fade_out_ticks: fade_out,
                        duration_ticks: current.duration_ticks,
                    });
                }
                if fade_in > current.duration_ticks
                    || fade_out > current.duration_ticks
                    || fade_in.saturating_add(fade_out) > current.duration_ticks
                {
                    return Err(ModelError::ClipFadeOutOfRange {
                        fade_in_ticks: fade_in,
                        fade_out_ticks: fade_out,
                        duration_ticks: current.duration_ticks,
                    });
                }
                Ok(())
            }
            Self::SetClipTakes {
                track_id,
                placement_id,
                old_clip_id,
                new_clip_id,
                old_group,
                new_group,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.clip_id != *old_clip_id)?;
                let current_group = doc.take_groups.get(placement_id);
                self.reject_if(current_group != old_group.as_ref())?;
                if !doc.clip_pool.contains_key(new_clip_id) {
                    return Err(ModelError::clip_not_found(*new_clip_id));
                }
                if let Some(group) = new_group {
                    if group.id != *placement_id {
                        return Err(ModelError::entity_key_mismatch(*placement_id, group.id));
                    }
                    group.validate_shape(&doc.clip_pool, current)?;
                    if group.active_clip() != Some(*new_clip_id) {
                        return Err(ModelError::TakeGroupActiveMismatch {
                            placement: *placement_id,
                            placement_clip: *new_clip_id,
                            take_clip: group.active_clip().unwrap_or(*new_clip_id),
                        });
                    }
                }
                Ok(())
            }
            Self::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                ..
            } => {
                let track = doc.track(track_id)?;
                // ⚠ 摆放**按身份**取（`clips` 是 `BTreeMap`，键 = 摆放身份）⇒ 有**专用**
                // 错误变体可复用（⛔ 不必像 `devices`（`Vec`）那样借用下标越界错误）。
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                // ⚠ `bool` 的比较是**值比较**（与 [`Op::SetTrackMute`] 同口径）⇒ 陈旧载荷必被拒。
                self.reject_if(current.muted != *old_muted)?;
                Ok(())
            }
            Self::SetClipPlacementOffset {
                track_id,
                placement_id,
                old_offset_samples,
                new_offset_samples,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                // ⚠ `None` 视作 0 的解出值比较 ⇒ 陈旧载荷必被拒。
                self.reject_if(current.offset_samples.unwrap_or(0) != *old_offset_samples)?;
                // ⚠ 新值必须在窗口内：与 [`ClipPlacement::validate`] 同一条口径。
                if !(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                    ..=crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                    .contains(new_offset_samples)
                {
                    return Err(ModelError::ClipOffsetOutOfRange {
                        value: *new_offset_samples,
                    });
                }
                Ok(())
            }
            Self::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples,
                new_source_start_samples: _,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                // `Option` 逐字段值比较（`None` 与 `Some(0)` 不等价）⇒ 陈旧载荷必被拒。
                self.reject_if(current.source_start_samples != *old_source_start_samples)?;
                let entry = doc
                    .clip_pool
                    .get(&current.clip_id)
                    .ok_or(ModelError::clip_not_found(current.clip_id))?;
                if !matches!(entry.content, crate::project::ClipContent::Audio { .. }) {
                    return Err(ModelError::clip_content_kind_mismatch(current.clip_id));
                }
                Ok(())
            }
            Self::SetClipPlacementLoop {
                track_id,
                placement_id,
                old_loop_config,
                new_loop_config,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                // ⚠ `LoopConfig` 派生 `PartialEq + Eq` ⇒ 逐字段值比较（陈旧载荷必被拒）。
                // ⛔ 旧值**只**从文档读，调用方声明的 `old_loop_config` 只是"我以为现值是它"。
                self.reject_if(current.loop_config != *old_loop_config)?;
                // ⚠ **镜像 `add` 的唯一一条校验**：`AddClipPlacement` 调
                // [`ClipPlacement::validate`] ⇒ 其中对循环配置的那一半就是
                // [`LoopConfig::validate`]。这里调用**同一个**函数、⛔ 不另立第二套
                // "什么是一个合法循环"（退化形态由渲染层按单遍处理，见变体文档）。
                new_loop_config.validate()?;
                Ok(())
            }
            Self::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick,
                ..
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.start_tick != *old_start_tick)?;
                Ok(())
            }
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                old_start_tick,
                ..
            } => {
                if from_track == to_track {
                    // 原地不动不是一次编辑（与 `MoveTrack` 同口径的第二道防线）。
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                let from = doc.track(from_track)?;
                let current = from
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.start_tick != *old_start_tick)?;
                doc.track(to_track)?;
                Ok(())
            }
            Self::AddTrack { track, index } => {
                track.validate()?;
                if doc.tracks.contains_key(&track.id) {
                    return Err(ModelError::duplicate_entity_id(track.id));
                }
                if let Some(target_index) = index {
                    self.reject_if(track.id == doc.master_bus_track_id && !track.id.is_nil())?;
                    self.reject_if(*target_index > doc.display_track_ids().len())?;
                }
                // 新增轨也是 folder 父子关系的一个构建面：自指，或把既有轨的
                // 悬空 `folder_id` 接成环，都必须在落盘前拒绝。
                if let Some(path) = doc.folder_cycle_path_with_track(track) {
                    return Err(ModelError::FolderCycle { path });
                }
                Ok(())
            }
            Self::RemoveTrack {
                track_id,
                previous_track,
                previous_index,
                ..
            } => {
                if *track_id == doc.master_bus_track_id && !track_id.is_nil() {
                    // 移除主总线会让 `master_bus_track_id` 悬空，破坏文档自洽性。
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                let current = doc.track(track_id)?;
                self.reject_if(current != previous_track)?;
                if let Some(expected_index) = previous_index {
                    let current_index =
                        doc.display_track_ids().iter().position(|id| id == track_id);
                    self.reject_if(current_index != Some(*expected_index))?;
                }
                // 同 RemoveClipPlacement：轨道上还有带 take 组的摆放 ⇒ 删轨会让组悬空。
                if let Some(placement) = current
                    .clips
                    .keys()
                    .find(|placement_id| doc.take_groups.contains_key(*placement_id))
                {
                    return Err(ModelError::TakeGroupBlocksRemoval {
                        placement: *placement,
                    });
                }
                Ok(())
            }
            Self::MoveTrack {
                track_id,
                old_index,
                new_index,
            } => {
                // 主总线不参与显示顺序：移它没有合法的目标位置。
                self.reject_if(*track_id == doc.master_bus_track_id && !track_id.is_nil())?;
                doc.track(track_id)?;
                let order = doc.display_track_ids();
                let current = order
                    .iter()
                    .position(|id| id == track_id)
                    .ok_or(ModelError::track_not_found(*track_id))?;
                self.reject_if(current != *old_index)?;
                self.reject_if(*new_index >= order.len())?;
                if *new_index == *old_index {
                    // 原地不动不是一次编辑（首轨上移 / 末轨下移的边界在宿主层拦住；
                    // 这里是第二道防线：不让空操作进撤销栈）。
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                Ok(())
            }
            Self::AddClip { clip } => {
                // 载荷校验必须在这里做：`content.validate()` 是**唯一**拦住非有限数值的
                // 地方（音频片段的 `gain_db`、MIDI 音符的 `probability`），而
                // `YebanProjectV1::validate()` 只在文档**已经**被污染之后才报错
                // （类别 1「非有限输入」）。同族入口 `AddNote` / `AddTrack` /
                // `InsertDevice` / `ConnectRouting` / `AddClipPlacement` 都先校验载荷，
                // 本变体是**唯一**漏掉的那个。
                clip.content.validate()?;
                if doc.clip_pool.contains_key(&clip.id) {
                    return Err(ModelError::duplicate_entity_id(clip.id));
                }
                Ok(())
            }
            Self::SetClipName {
                clip_id, old_name, ..
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetTrackName`] / [`Op::SetAuthor`]
                // 同一口径）⇒ 陈旧载荷必被拒。
                self.reject_if(clip.name != *old_name)?;
                Ok(())
            }
            Self::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                // ⚠ 内容类型门必须**早于**陈旧载荷比较：MIDI 片段没有 `gain_db` 可读
                // ⇒ 报 `ClipContentKindMismatch`（⛔ 不 panic、⛔ 不静默当作 0 dB）。
                let ClipContent::Audio { gain_db, .. } = &clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                // `f32` 逐位比较（`-0.0` 与 `0.0` 位不同）⇒ 陈旧载荷必被拒。
                self.reject_if(!same_f32(*gain_db, *old_gain_db))?;
                // ⚠ 值域**照抄现状**：只查有限性，**没有** dB 上下限（见枚举文档）。
                if !new_gain_db.is_finite() {
                    return Err(ModelError::non_finite(
                        "clip.audio.gain_db",
                        f64::from(*new_gain_db),
                    ));
                }
                Ok(())
            }
            Self::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio,
                old_pitch_shift_cents,
                new_stretch_ratio,
                new_pitch_shift_cents,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio {
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &clip.content
                else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                self.reject_if(
                    !same_f32(*stretch_ratio, *old_stretch_ratio)
                        || !same_f32(*pitch_shift_cents, *old_pitch_shift_cents),
                )?;
                crate::AudioClipTransform {
                    stretch_ratio: *new_stretch_ratio,
                    pitch_shift_cents: *new_pitch_shift_cents,
                }
                .validate()?;
                let new_transform = crate::AudioClipTransform {
                    stretch_ratio: *new_stretch_ratio,
                    pitch_shift_cents: *new_pitch_shift_cents,
                };
                if !new_transform.is_identity() {
                    for track in doc.tracks.values() {
                        for placement in track.clips.values() {
                            if placement.clip_id == *clip_id && placement.loop_repeat().is_some() {
                                return Err(ModelError::AudioClipTransformOnLoopingPlacement {
                                    placement: placement.id,
                                });
                            }
                        }
                    }
                }
                Ok(())
            }
            Self::SetClipAsset {
                clip_id,
                old_asset,
                new_asset,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                // ⚠ 内容类型门必须**早于**陈旧载荷比较：MIDI 片段没有 `asset` 可读
                // ⇒ 报 `ClipContentKindMismatch`（⛔ 不 panic、⛔ 不静默）。
                let ClipContent::Audio { asset, .. } = &clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                // `AssetHash` 逐字节比较 ⇒ 陈旧载荷必被拒。
                self.reject_if(asset != old_asset)?;
                // ⚠ 新资产必须已注册：交付总在同一提交里先 `SetAsset` 注册、
                // 再换引用（`Batch` 按序施加）；未注册 ⇒ 悬空引用，拒。
                self.reject_if(!doc.assets.contains_key(new_asset))?;
                Ok(())
            }
            Self::RemoveClip { clip_id, .. } => {
                if !doc.clip_pool.contains_key(clip_id) {
                    return Err(ModelError::clip_not_found(*clip_id));
                }
                let placement_count = doc
                    .tracks
                    .values()
                    .flat_map(|track| track.clips.values())
                    .filter(|placement| placement.clip_id == *clip_id)
                    .count();
                if placement_count > 0 {
                    return Err(ModelError::ClipInUse {
                        clip_id: *clip_id,
                        placement_count,
                    });
                }
                Ok(())
            }
            Self::AddRoutingNode { node } => {
                if doc.routing_graph.nodes.contains(node) {
                    return Err(ModelError::duplicate_entity_id(*node));
                }
                Ok(())
            }
            Self::RemoveRoutingNode { node } => {
                if !doc.routing_graph.nodes.contains(node) {
                    return Err(ModelError::routing_node_not_found(*node));
                }
                let edge_count = doc
                    .routing_graph
                    .edges
                    .values()
                    .filter(|edge| edge.source_node == *node || edge.destination_node == *node)
                    .count();
                if edge_count > 0 {
                    return Err(ModelError::RoutingNodeInUse {
                        node: *node,
                        edge_count,
                    });
                }
                Ok(())
            }
            Self::ConnectRouting { edge } => {
                edge.validate()?;
                for endpoint in [edge.source_node, edge.destination_node] {
                    if !doc.routing_graph.nodes.contains(&endpoint) {
                        return Err(ModelError::routing_node_not_found(endpoint));
                    }
                }
                // ⭐ T-FIX-2006279（审计 431 F-02）：侧链键源只能是音轨。
                // 经 MCP / 工程文件传入的辅助返回 / 主总线键源在落盘前响亮拒绝，
                // 错误给出可执行的稳定短语（UI 候选面与渲染挂接同口径）。
                if edge.kind == crate::project::RoutingKind::Sidechain
                    && doc.tracks.get(&edge.source_node).is_some_and(|track| {
                        matches!(
                            track.kind,
                            crate::project::TrackKind::AuxReturn
                                | crate::project::TrackKind::Master
                        )
                    })
                {
                    return Err(ModelError::SidechainSourceIsBus {
                        bus: edge.source_node,
                    });
                }
                // ⭐ T-FIX-2007609（审计 251 F-08）：发送源只能是 MIDI/音频轨。
                // 与侧链键源同款处置：经 MCP / 工程文件传入的辅助返回 / 主总线
                // 发送源在落盘前响亮拒绝。桥侧 planner 先拦同一条规则（逐字原因
                // `SEND_CREATE_SOURCE_KIND_REASON`），这里是最后一道防线 ——
                // MCP 直推 `ConnectRouting` 绕过桥侧，不经这里就拦不住。
                // ⛔ 装载路径不拦：存量总线源发送边仍可打开（`RoutingGraph::validate`
                // 不校验边类型与轨类型的相容性），只拦**新建**边。
                if edge.kind == crate::project::RoutingKind::SendToAux
                    && doc.tracks.get(&edge.source_node).is_some_and(|track| {
                        matches!(
                            track.kind,
                            crate::project::TrackKind::AuxReturn
                                | crate::project::TrackKind::Master
                        )
                    })
                {
                    return Err(ModelError::SendSourceIsBus {
                        bus: edge.source_node,
                    });
                }
                if doc.routing_graph.edges.contains_key(&edge.id) {
                    return Err(ModelError::duplicate_entity_id(edge.id));
                }
                // 成环操作必须**在落盘前**响亮拒绝：在克隆图上把本边加进去再
                // 只跑判环（`Sidechain` 不参与）。合法图多这一条边仍然无环 ⇒
                // 前置条件通过，文档一个字节不改。
                let mut probe = doc.routing_graph.clone();
                probe.edges.insert(edge.id, *edge);
                probe.validate_acyclic()?;
                Ok(())
            }
            Self::DisconnectRouting {
                edge_id,
                previous_edge,
            } => {
                let current = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                self.reject_if(current != previous_edge)?;
                Ok(())
            }
            Self::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db,
            } => {
                let current = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                self.reject_if(!same_optional_f32(current.gain_db, *old_gain_db))?;
                if let Some(gain_db) = new_gain_db
                    && !gain_db.is_finite()
                {
                    return Err(ModelError::non_finite(
                        "routing.edge.gain_db",
                        f64::from(*gain_db),
                    ));
                }
                Ok(())
            }
            Self::SetDeviceBypassed {
                track_id,
                device_id,
                old_bypassed,
                ..
            } => {
                let track = doc.track(track_id)?;
                // ⚠ **按身份找、不按下标**（`devices` 是 `Vec`，增删会移位下标）。
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                // ⚠ `bool` 的比较是**值比较**（与 [`Op::SetTrackMute`] 同口径）⇒ 陈旧载荷必被拒。
                self.reject_if(track.devices[index].bypassed != *old_bypassed)?;
                Ok(())
            }
            Self::SetDeviceName {
                track_id,
                device_id,
                old_name,
                ..
            } => {
                let track = doc.track(track_id)?;
                // ⚠ **按身份找、不按下标**（`devices` 是 `Vec`，增删会移位下标）。
                // ⚠ 缺失时复用既有 `DeviceSlotOutOfRange`：`index` 传链长 = "请求落在
                // 链尾之后"，是"这个身份不在链上"的**准确**读数（本仓没有"按 id 报设备
                // 不存在"的模型错误变体，⛔ 不为此新增变体）。
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetTrackName`] /
                // [`Op::SetClipName`] 同一口径）⇒ 陈旧载荷必被拒。
                self.reject_if(track.devices[index].name != *old_name)?;
                Ok(())
            }
            Self::SetPluginBinding {
                track_id,
                device_id,
                old_binding,
                new_binding,
            } => {
                let track = doc.track(track_id)?;
                // ⚠ **按身份找、不按下标**（同 SetDeviceName / SetDeviceBypassed）。
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                let device = &track.devices[index];
                // ⚠ `Option<PluginBinding>` 的相等是**逐字段**（含状态字节）的
                // ⇒ 陈旧载荷必被拒（同 SetDeviceName 的字符串逐字节口径）。
                self.reject_if(device.plugin != *old_binding)?;
                // ⚠ 新绑定必须满足设备 kind 约束：复用既有 validate()
                // （Some 绑定只在 ExternalInstrument / ExternalEffect 上合法），
                // ⛔ 不自造错误变体。临时的 DeviceDefinition 只换 plugin 字段，
                // 其余字段沿用现文档现值 ⇒ 不误报别的字段问题。
                if new_binding.is_some() {
                    let mut candidate = device.clone();
                    candidate.plugin = new_binding.clone();
                    candidate.validate()?;
                }
                Ok(())
            }
            Self::InsertDevice {
                track_id,
                slot_index,
                device,
            } => {
                let track = doc.track(track_id)?;
                if *slot_index > track.devices.len() {
                    return Err(ModelError::device_slot_out_of_range(
                        *slot_index,
                        track.devices.len(),
                    ));
                }
                device.validate()?;
                if track
                    .devices
                    .iter()
                    .any(|existing| existing.id == device.id)
                {
                    return Err(ModelError::duplicate_entity_id(device.id));
                }
                Ok(())
            }
            Self::RemoveDevice {
                track_id,
                slot_index,
                previous_device,
            } => {
                let track = doc.track(track_id)?;
                let current =
                    track
                        .devices
                        .get(*slot_index)
                        .ok_or(ModelError::device_slot_out_of_range(
                            *slot_index,
                            track.devices.len(),
                        ))?;
                self.reject_if(current != previous_device)?;
                Ok(())
            }
            Self::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => {
                let track = doc.track(track_id)?;
                let len = track.devices.len();
                for index in [*from_slot, *to_slot] {
                    if index >= len {
                        return Err(ModelError::device_slot_out_of_range(index, len));
                    }
                }
                Ok(())
            }
            Self::SetParam {
                target,
                old_val,
                new_val,
            } => {
                let current = read_param(doc, *target)?;
                self.reject_if(!same_f32(current, *old_val))?;
                validate_param_value(*target, *new_val)
            }
            // 与 `SetParam` 同型：先校验"载荷里的旧值确实是文档现值"，否则 `OpStateMismatch`。
            // `new_* == old_*` 是**合法**的无操作（`SetParam` 也放行）—— 幂等由调用方决定
            // 是否要提交（GUI 侧在值没变时**不**提交，见 `host::end_mixer_drag`）。
            Self::SetTrackColor {
                track_id,
                old_color,
                ..
            } => {
                // ⚠ `Option<String>` 的相等是**逐字节 + 同态**的（`None == None`、`Some(a) == Some(b)`
                // 当且仅当 `a`/`b` 逐字节相等）⇒ 与 [`Op::SetTrackName`] 同一"陈旧载荷必被拒"口径。
                self.reject_if(doc.track(track_id)?.color != *old_color)?;
                Ok(())
            }
            // 与 `SetTrackColor` **逐字同型**（同样是 `Option<T>` 的"逐字节 + 同态"比较）：
            // `None` 是一等状态（"这条轨不用采样器"）⇒ 陈旧载荷必被拒。
            Self::SetTrackSampler {
                track_id,
                old_sampler,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.sampler != *old_sampler)?;
                Ok(())
            }
            // 与 `SetTrackSampler` 同型的整表替换，但多一道：`new` 侧必须先过
            // 逐件链规范化校验（非规范化载荷响亮拒绝，⛔ 不静默重排后落盘）。
            Self::SetTrackLaneChains {
                track_id,
                old_lane_chains,
                new_lane_chains,
            } => {
                validate_lane_chains(new_lane_chains)?;
                self.reject_if(doc.track(track_id)?.lane_chains != *old_lane_chains)?;
                Ok(())
            }
            Self::SetTrackPreset {
                track_id,
                old_preset,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.preset.as_deref() != old_preset.as_ref())?;
                Ok(())
            }
            Self::SetTrackName {
                track_id, old_name, ..
            } => {
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetAuthor`] 同一口径）
                // ⇒ 陈旧载荷必被拒。
                self.reject_if(doc.track(track_id)?.name != *old_name)?;
                Ok(())
            }
            Self::SetTrackMute {
                track_id, old_mute, ..
            } => {
                self.reject_if(doc.track(track_id)?.mute != *old_mute)?;
                Ok(())
            }
            Self::SetTrackSolo {
                track_id, old_solo, ..
            } => {
                self.reject_if(doc.track(track_id)?.solo != *old_solo)?;
                Ok(())
            }
            Self::SetTrackFolder {
                track_id,
                old_folder,
                new_folder,
            } => {
                self.reject_if(doc.track(track_id)?.folder_id != *old_folder)?;
                if let Some(parent) = new_folder {
                    if *parent == *track_id {
                        return Err(ModelError::FolderCycle {
                            path: vec![*track_id, *parent, *track_id],
                        });
                    }
                    doc.track(parent)?;
                    // 沿父链上行：若回到 track_id ⇒ 这次赋值会成环，响亮拒绝。
                    let mut cursor = Some(*parent);
                    for _ in 0..doc.tracks.len() {
                        let Some(id) = cursor else { break };
                        if id == *track_id {
                            return Err(ModelError::FolderCycle {
                                path: vec![*track_id, *parent, *track_id],
                            });
                        }
                        cursor = doc.tracks.get(&id).and_then(|track| track.folder_id);
                    }
                }
                Ok(())
            }
            Self::SetTrackCollapsed {
                track_id,
                old_collapsed,
                ..
            } => {
                if doc.track(track_id)?.folder_collapsed.unwrap_or(false) != *old_collapsed {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackSoloSafe {
                track_id,
                old_solo_safe,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.solo_safe != *old_solo_safe)?;
                Ok(())
            }
            // ⚠ `None` 解出 `false` 的比较 ⇒ 陈旧载荷必被拒；种类也要在这里挡，
            // 否则 MIDI/Aux 轨会被标成"待录"，录音落到它上面是听不见的假成功。
            Self::SetTrackArmed {
                track_id,
                old_armed,
                ..
            } => {
                let track = doc.track(track_id)?;
                self.reject_if(track.is_armed() != *old_armed)?;
                self.reject_if(track.kind != TrackKind::Audio)?;
                Ok(())
            }
            // ⚠ `None` 解出 `false` 的比较 ⇒ 陈旧载荷必被拒；冻结不限轨道种类
            // （与 `SetTrackArmed` 仅限 Audio 不同），故这里不挡种类。
            Self::SetTrackFrozen {
                track_id,
                old_frozen,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.is_frozen() != *old_frozen)?;
                Ok(())
            }
            Self::SetTrackDelay {
                track_id,
                old_delay_samples,
                new_delay_samples,
            } => {
                // ⚠ `None` 视作 0 的解出值比较 ⇒ 陈旧载荷必被拒。
                self.reject_if(
                    doc.track(track_id)?.delay_samples.unwrap_or(0) != *old_delay_samples,
                )?;
                // ⚠ 新值必须在窗口内：与 [`TrackV3::validate`] 同一条口径。
                if !(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                    ..=crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                    .contains(new_delay_samples)
                {
                    return Err(ModelError::TrackDelayOutOfRange {
                        value: *new_delay_samples,
                    });
                }
                Ok(())
            }
            Self::SetTrackTune {
                track_id,
                old_tune_cents,
                new_tune_cents,
            } => {
                // ⚠ `None` 视作 0.0 的解出值比较（逐位，与 `SetTempo` 同口径；但
                // `-0.0` 先归一化为 `+0.0` —— 调律偏移里两者语义相同，`apply`
                // 本就把 `0.0` 存为 `None`）⇒ 陈旧载荷必被拒。
                self.reject_if(!same_f64(
                    canonical_zero(doc.track(track_id)?.tune_offset_cents.unwrap_or(0.0)),
                    canonical_zero(*old_tune_cents),
                ))?;
                // ⚠ 新值必须有限且在窗口内：与 [`TrackV3::validate`] 同一条口径
                // （非有限与越界走同一个错误码，与 `SetTempo` 的 `BpmOutOfRange` 同口径）。
                let normalized_new = canonical_zero(*new_tune_cents);
                if !normalized_new.is_finite()
                    || !(-crate::music::TRACK_TUNE_MAX_ABS_CENTS
                        ..=crate::music::TRACK_TUNE_MAX_ABS_CENTS)
                        .contains(&normalized_new)
                {
                    return Err(ModelError::TrackTuneOutOfRange {
                        value: normalized_new,
                    });
                }
                Ok(())
            }
            Self::SetTrackPolarity {
                track_id,
                old_invert,
                ..
            } => {
                // ⚠ `None` 视作 false 的解出值比较 ⇒ 陈旧载荷必被拒。
                self.reject_if(
                    doc.track(track_id)?.invert_polarity.unwrap_or(false) != *old_invert,
                )?;
                Ok(())
            }
            Self::SetTransportConfig { old_config, .. } => {
                self.reject_if(doc.transport != *old_config)?;
                Ok(())
            }
            Self::SetAudioConfig { old_config, .. } => {
                // 四字段整体比较（派生 `PartialEq`）⇒ 陈旧载荷必被拒。
                if doc.audio_config != *old_config {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetRngSeed { old_seed, .. } => {
                // `u64` 逐值比较 ⇒ 陈旧载荷必被拒。新种子是 `u64` 全域合法值，
                // 负数／溢出已在 serde 反序列化期被拒（⛔ 不在这里造上下界）。
                if doc.rng_seed != *old_seed {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTempo { old_bpm, new_bpm } => {
                // ① 载荷自身必须是**有限且在区间内**的值（⛔ 不靠 apply 之后的
                //    `YebanProjectV1::validate` 兜底）。
                if !new_bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(new_bpm) {
                    return Err(ModelError::bpm_out_of_range(*new_bpm));
                }
                // ② 文档现值必须逐位等于 `old_bpm`（⛔ 不信调用方声明的旧状态）。
                self.reject_if(!same_f64(doc.bpm, *old_bpm))?;
                Ok(())
            }
            Self::SetTempoPoint {
                tick,
                old_bpm,
                new_bpm,
            } => {
                if *tick == 0 {
                    return Err(ModelError::TempoMapZeroTick { tick: 0 });
                }
                self.reject_if(old_bpm.is_none() && new_bpm.is_none())?;
                let current = doc.tempo_map.get(tick).copied();
                self.reject_if(!same_optional_f64(current, *old_bpm))?;
                if let Some(new_bpm) = new_bpm {
                    if !new_bpm.is_finite() {
                        return Err(ModelError::non_finite("tempo_map.bpm", *new_bpm));
                    }
                    if !(MIN_BPM..=MAX_BPM).contains(new_bpm) {
                        return Err(ModelError::bpm_out_of_range(*new_bpm));
                    }
                }
                Ok(())
            }
            Self::RemoveAsset {
                asset_hash,
                previous_asset,
            } => {
                // ⚠ `AssetHash` **不是** `Copy` ⇒ 用 `get` 的 `Option` 判定，⛔ 不移动它。
                // ⚠ 引用缺失**复用** `OpStateMismatch`（与 `SetScene` 的"键 == 载荷身份"
                // 失败同一口径）：新加一个 `ModelError` 变体会牵动 `yeban-mcp` 的
                // `code_for_model` 穷举 match 与契约码表 —— 那是**另一条线**的范围。
                let current = some_or_return!(
                    doc.assets.get(asset_hash),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current != previous_asset)?;
                Ok(())
            }
            Self::SetAsset {
                asset_hash,
                old_asset,
                new_asset,
            } => {
                // 身份一致性：键（`assets` 的键）必须等于载荷里的身份，与 `SetScene` 同型。
                self.reject_if(new_asset.hash != *asset_hash)?;
                // 陈旧载荷必被拒：文档现值必须**逐字段**等于声明的 `old_asset`
                // （`None` = 本工程尚未声明过它）。
                self.reject_if(doc.assets.get(asset_hash) != old_asset.as_ref())?;
                Ok(())
            }
            Self::SetAuthor {
                old_author,
                new_author: _,
            } => {
                // ⚠ `String` 的相等是**逐字节**的（`str` 的 `PartialEq` 就是字节序比较）
                // ⇒ 与数值字段的逐位比较同一条口径：陈旧载荷必被拒。
                self.reject_if(doc.author != *old_author)?;
                Ok(())
            }
            Self::SetTitle {
                old_title,
                new_title: _,
            } => {
                // 与 `SetAuthor` 同一条口径：`String` 逐字节比较，陈旧标题必被拒。
                // ⚠ `title` 在契约与 `validate` 里都**没有**长度/非空约束 ⇒ 这里也⛔ 不发明。
                self.reject_if(doc.title != *old_title)?;
                Ok(())
            }
            Self::SetDescription {
                old_description,
                new_description: _,
            } => {
                // 自由文本的相等是逐字节比较 ⇒ 陈旧载荷必被拒（与 `SetTitle` 同口径）。
                self.reject_if(doc.metadata.description != *old_description)?;
                Ok(())
            }
            Self::SetTags {
                old_tags,
                new_tags: _,
            } => {
                // 整表逐项比较（`Vec<String>` 的派生 `PartialEq`）⇒ 陈旧标签必被拒。
                self.reject_if(doc.metadata.tags != *old_tags)?;
                Ok(())
            }
            Self::SetLyrics {
                old_lines,
                new_lines,
            } => {
                // ① 新表自身必须合法 —— 走歌词的**唯一**校验器（⛔ 不复制
                //    空文本 / 升序那张表）。
                crate::lyrics::validate_lyrics(new_lines)?;
                // ② 文档现值必须与 `old_lines` 逐项相等（派生 `PartialEq`：
                //    每行的 tick 与文本都比），陈旧载荷必被拒。
                self.reject_if(doc.lyrics != *old_lines)?;
                Ok(())
            }
            Self::SetTimeSignature {
                old_time_signature,
                new_time_signature,
            } => {
                // ① 载荷自身必须是一份**合法**拍号 —— 走模型**唯一**的校验器
                //    （⛔ 不在这里复制 `1..=32` / `{1,2,4,8,16,32}` 的表：那会成为
                //    第二份会漂移的真相）。与 `SetTempo` 同口径：⛔ 不靠 apply 之后的
                //    `YebanProjectV1::validate` 兜底 —— 那会让"施加成功但文档非法"
                //    成为可能。
                new_time_signature.validate()?;
                // ② 文档现值必须等于 `old_time_signature`（⛔ 不信调用方声明的旧状态）。
                //    `TimeSignature` 的相等是派生 `PartialEq`（两个 `u8` 字段逐值）。
                self.reject_if(doc.time_signature != *old_time_signature)?;
                Ok(())
            }
            Self::SetTimeSignaturePoint {
                tick,
                old_time_signature,
                new_time_signature,
            } => {
                if *tick == 0 {
                    return Err(ModelError::TempoMapZeroTick { tick: 0 });
                }
                self.reject_if(old_time_signature.is_none() && new_time_signature.is_none())?;
                let current = doc.time_signature_map.get(tick).copied();
                self.reject_if(current != *old_time_signature)?;
                if let Some(new_ts) = new_time_signature {
                    new_ts.validate()?;
                }
                Ok(())
            }
            Self::SetKeySignature {
                old_key_signature,
                new_key_signature,
            } => {
                if let Some(ks) = new_key_signature {
                    ks.validate()?;
                }
                self.reject_if(doc.key_signature != *old_key_signature)?;
                Ok(())
            }
            Self::SetMacro {
                track_id,
                macro_index,
                old_val,
                new_val,
            } => {
                let current = read_macro(doc, track_id, *macro_index)?;
                self.reject_if(!same_f32(current, *old_val))?;
                validate_macro_value(*new_val)
            }
            Self::SetMacroMappings {
                track_id,
                macro_index,
                old_mappings,
                new_mappings,
            } => {
                let current = read_macro_parameter(doc, track_id, *macro_index)?;
                self.reject_if(current.mappings != *old_mappings)?;
                for mapping in new_mappings {
                    mapping.validate()?;
                    // T-FIX-254：`MacroMapping::validate()` 只管 depth（拿不到文档），
                    // 映射 target 必须在这里对**工程文档**对账，拒绝悬空目标
                    // （track / 路由边 / 设备槽+参数 / 宏下标不存在）。用自动化域
                    // 唯一的存在性入口 `validate_against`，与自动化泳道同口径。
                    mapping.target.validate_against(doc)?;
                }
                Ok(())
            }
            Self::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point,
            } => {
                self.reject_if(new_point.id != *point_id)?;
                // T-FIX-948：与 MCP 写入层同一口径 —— 目标必须先对账。否则本 op 会
                // 在"音轨存在但设备槽/参数/宏/路由边/CC 控制器不存在"时写出
                // 一条谁都不该读到的幽灵泳道：`automation_value_at` 随后报目标错误，
                // 而按轨遍历的界面仍会画出它。
                target.validate_against(doc)?;
                new_point.validate()?;
                let current = read_automation_point(doc, target, point_id)?;
                self.reject_if(current != old_point.as_ref())?;
                Ok(())
            }
            Self::RemoveAutomationPoint {
                target,
                point_id,
                previous_point,
            } => {
                let current = read_automation_point(doc, target, point_id)?
                    .ok_or(ModelError::AutomationPointNotFound { id: *point_id })?;
                self.reject_if(current != previous_point)?;
                Ok(())
            }
            Self::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => {
                self.reject_if(new_lane.target != *target)?;
                // 与"隐式泳道"逐位不可区分的泳道**不允许被显式写入**：
                // 它的存亡由采样点决定（`SetAutomationPoint` 自动建、`RemoveAutomationPoint`
                // 自动回收），一旦允许显式创建，撤销就无法判定它该不该存在
                // （实测：该泳道被点填满又清空后会被自动回收，于是它的逆操作
                //  `RemoveAutomationLane` 找不到泳道而失败）。
                self.reject_if(new_lane.is_implicit())?;
                doc.track(&target.track_id())?;
                new_lane.validate()?;
                self.reject_if(doc.automation_lane(target) != old_lane.as_ref())?;
                Ok(())
            }
            Self::RemoveAutomationLane {
                target,
                previous_lane,
            } => {
                doc.track(&target.track_id())?;
                if previous_lane.is_implicit() {
                    // 同上的镜像：隐式形状的泳道不由本变体负责（它压根不该被持久化）。
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                let current = doc
                    .automation_lane(target)
                    .ok_or(ModelError::op_state_mismatch(self.name()))?;
                self.reject_if(current != previous_lane)?;
                Ok(())
            }
            Self::SetSection {
                section_id,
                old_section,
                new_section,
            } => {
                self.reject_if(new_section.id != *section_id)?;
                new_section.validate()?;
                self.reject_if(doc.sections.get(section_id) != old_section.as_ref())?;
                Ok(())
            }
            Self::RemoveSection {
                section_id,
                previous_section,
            } => {
                let current = doc
                    .sections
                    .get(section_id)
                    .ok_or(ModelError::SectionNotFound { id: *section_id })?;
                self.reject_if(current != previous_section)?;
                Ok(())
            }
            Self::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => {
                self.reject_if(new_scene.id != *scene_id)?;
                new_scene.validate()?;
                self.reject_if(doc.scenes.get(scene_id) != old_scene.as_ref())?;
                Ok(())
            }
            Self::RemoveScene {
                scene_id,
                previous_scene,
            } => {
                let current = doc
                    .scenes
                    .get(scene_id)
                    .ok_or(ModelError::SceneNotFound { id: *scene_id })?;
                self.reject_if(current != previous_scene)?;
                Ok(())
            }
            // 批量的前置条件刻意是"真空真"：原子性由 `commit` 在克隆体上
            // 整体模拟成功后一次性提交来保证（见 `Op::commit`），
            // 在这里重复模拟只会让每次 `apply` 多做一次全文档克隆。
            Self::AddPlaybackMarker { marker } => {
                self.reject_if(doc.markers.iter().any(|m| m.id == marker.id))?;
                Ok(())
            }
            Self::DeletePlaybackMarker { marker } => {
                let current = some_or_return!(
                    doc.markers.iter().find(|m| m.id == marker.id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current.tick != marker.tick || current.label != marker.label)?;
                Ok(())
            }
            Self::RenamePlaybackMarker { id, old_label, .. } => {
                // ⚠ **按身份找、不按下标**（`markers` 是 `Vec`，增删会移位下标）。
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetTrackName`] /
                // [`Op::SetClipName`] / [`Op::SetDeviceName`] 同一口径）⇒ 陈旧载荷必被拒。
                // ⚠ `label` 可空（`PlaybackMarker::label` 注释"用户可见名称（可空）"）
                // ⇒ 空 `new_label` 在 Op 层合法，空草稿由 UI/宿主挡，不在这里拒。
                let current = some_or_return!(
                    doc.markers.iter().find(|m| m.id == *id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current.label != *old_label)?;
                Ok(())
            }
            Self::Batch { .. } => Ok(()),
        }
    }

    /// 冻结守卫（T-FIX-2005088，冻结 S2）：改动已冻结轨**声音内容**的操作一律响亮拒绝。
    ///
    /// 分类（目标轨已冻结时）：
    /// - **放行**：混音门（`SetTrackMute`/`SetTrackSolo`）、元数据（名/色/移轨）与
    ///   实时参数门（`SetTrackDelay`/`SetTrackPolarity`、`SetParam`/
    ///   自动化泳道的 `TrackVolume`/`TrackPan`/`SendGain` 目标）—— 它们只动**播放时**
    ///   的量，烘焙 PCM 不变；
    /// - **拒绝**：一切改动声音内容的操作（音符/片段/器件/采样器/调律/设备参数目标/
    ///   触及该轨的路由/删除该轨），以及冻结主总线本身（主总线没有可烘焙的源信号）；
    /// - **豁免**：`SetTrackFrozen` 自身（冻结/解冻必须能走）；`Batch` 的子操作在
    ///   各自 `apply` 时逐条受检（见 [`Op::commit`] 的逐条施加）。
    ///
    /// 缺失的目标（未知音轨/边/片段）**不**由本守卫判 —— 守卫只认"存在且已冻结"，
    /// 缺失由 [`Op::precondition`] 按原有口径（`TrackNotFound` 等）拒绝。
    fn check_frozen_target(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        /// 命中冻结目标即返回 [`ModelError::FrozenTrack`] 的小帮手。
        fn reject_if_frozen(
            doc: &YebanProjectV1,
            track_id: EntityId,
            op: &'static str,
        ) -> Result<(), ModelError> {
            if doc.tracks.get(&track_id).is_some_and(TrackV3::is_frozen) {
                return Err(ModelError::FrozenTrack {
                    track_id,
                    op,
                    detail: "frozen tracks only accept mix changes (mute/solo) and SetTrackFrozen; unfreeze first to edit content",
                });
            }
            Ok(())
        }
        /// 片段池条目：任一引用它的摆放落在冻结轨上 ⇒ 拒绝（内容是共享的）。
        fn reject_if_clip_on_frozen_track(
            doc: &YebanProjectV1,
            clip_id: EntityId,
            op: &'static str,
        ) -> Result<(), ModelError> {
            for (track_id, track) in &doc.tracks {
                if track.is_frozen()
                    && track
                        .clips
                        .values()
                        .any(|placement| placement.clip_id == clip_id)
                {
                    return Err(ModelError::FrozenTrack {
                        track_id: *track_id,
                        op,
                        detail: "the clip is placed on a frozen track; unfreeze that track first",
                    });
                }
            }
            Ok(())
        }
        /// 路由边：任一端点冻结 ⇒ 拒绝。
        fn reject_if_edge_touches_frozen_track(
            doc: &YebanProjectV1,
            source_node: EntityId,
            destination_node: EntityId,
            op: &'static str,
        ) -> Result<(), ModelError> {
            reject_if_frozen(doc, source_node, op)?;
            reject_if_frozen(doc, destination_node, op)
        }

        match self {
            // --- 音符（内容）---
            Self::AddNote { track_id, .. }
            | Self::DeleteNote { track_id, .. }
            | Self::MoveNote { track_id, .. }
            | Self::ModifyNoteVelocity { track_id, .. }
            | Self::SetNoteTiming { track_id, .. }
            | Self::SetNoteExpression { track_id, .. }
            | Self::SetNotePitchShape { track_id, .. }
            | Self::SetNotePitchBendPoint { track_id, .. }
            // --- 片段摆放（内容）---
            | Self::AddClipPlacement { track_id, .. }
            | Self::RemoveClipPlacement { track_id, .. }
            | Self::MergeClipPlacements { track_id, .. }
            | Self::MoveClipPlacement { track_id, .. }
            | Self::SetClipPlacementDuration { track_id, .. }
            | Self::SetClipPlacementMuted { track_id, .. }
            | Self::SetClipPlacementOffset { track_id, .. }
            | Self::SetClipPlacementLoop { track_id, .. }
            | Self::SetClipPlacementFade { track_id, .. }
            | Self::SetClipTakes { track_id, .. }
            // --- 器件 / 采样器 / 预置 / 调律 / 宏（内容）---
            | Self::SetDeviceBypassed { track_id, .. }
            | Self::SetPluginBinding { track_id, .. }
            | Self::SetDeviceName { track_id, .. }
            | Self::InsertDevice { track_id, .. }
            | Self::RemoveDevice { track_id, .. }
            | Self::MoveDevice { track_id, .. }
            | Self::SetTrackSampler { track_id, .. }
            | Self::SetTrackLaneChains { track_id, .. }
            | Self::SetTrackPreset { track_id, .. }
            | Self::SetTrackTune { track_id, .. }
            | Self::SetMacro { track_id, .. }
            | Self::SetMacroMappings { track_id, .. }
            // --- 删除整轨（内容）---
            | Self::RemoveTrack { track_id, .. } => reject_if_frozen(doc, *track_id, self.name()),
            // --- 跨轨移动摆放：任一端冻结 ⇒ 拒绝 ---
            Self::MoveClipPlacementToTrack { from_track, to_track, .. } => {
                reject_if_frozen(doc, *from_track, self.name())?;
                reject_if_frozen(doc, *to_track, self.name())
            }
            // --- 片段池条目（共享内容）：任一引用落在冻结轨 ⇒ 拒绝 ---
            Self::RemoveClip { clip_id, .. }
            | Self::SetClipName { clip_id, .. }
            | Self::SetClipGain { clip_id, .. }
            | Self::SetClipAsset { clip_id, .. } => {
                reject_if_clip_on_frozen_track(doc, *clip_id, self.name())
            }
            // --- 参数 / 自动化：只有设备参数/宏/MIDI CC 目标是内容；音量/声相/发送是实时门 ---
            Self::SetParam { target, .. }
            | Self::SetAutomationPoint { target, .. }
            | Self::RemoveAutomationPoint { target, .. }
            | Self::SetAutomationLane { target, .. }
            | Self::RemoveAutomationLane { target, .. } => {
                let (track_id, is_content) = match target {
                    AutomationTarget::TrackVolume { track_id }
                    | AutomationTarget::TrackPan { track_id }
                    | AutomationTarget::SendGain { track_id, .. } => (*track_id, false),
                    AutomationTarget::DeviceParam { track_id, .. }
                    | AutomationTarget::Macro { track_id, .. }
                    | AutomationTarget::MidiCc { track_id, .. } => (*track_id, true),
                };
                if is_content {
                    reject_if_frozen(doc, track_id, self.name())
                } else {
                    Ok(())
                }
            }
            // --- 路由：任一端点冻结 ⇒ 拒绝 ---
            Self::ConnectRouting { edge } => reject_if_edge_touches_frozen_track(
                doc,
                edge.source_node,
                edge.destination_node,
                self.name(),
            ),
            Self::DisconnectRouting { previous_edge, .. } => reject_if_edge_touches_frozen_track(
                doc,
                previous_edge.source_node,
                previous_edge.destination_node,
                self.name(),
            ),
            Self::SetRoutingGain { edge_id, .. } => {
                match doc.routing_graph.edges.get(edge_id) {
                    Some(edge) => reject_if_edge_touches_frozen_track(
                        doc,
                        edge.source_node,
                        edge.destination_node,
                        self.name(),
                    ),
                    // 边不存在 ⇒ 交给 `precondition` 按原有口径拒绝。
                    None => Ok(()),
                }
            }
            Self::AddRoutingNode { node } | Self::RemoveRoutingNode { node } => {
                reject_if_frozen(doc, *node, self.name())
            }
            // --- 冻结自身：冻结主总线响亮拒绝；解冻永远放行 ---
            Self::SetTrackFrozen { track_id, new_frozen, .. } => {
                if *new_frozen && *track_id == doc.master_bus_track_id {
                    return Err(ModelError::FrozenTrack {
                        track_id: *track_id,
                        op: self.name(),
                        detail: "the master bus cannot be frozen (it is the output, not a freezable source)",
                    });
                }
                Ok(())
            }
            // --- 其余：无音轨目标（工程级/新建音轨/混音门/元数据/`Batch`）⇒ 放行 ---
            // `Batch` 的子操作在各自 `apply` 时逐条受检。
            _ => Ok(()),
        }
    }

    /// 应用本操作。
    ///
    /// 先做冻结守卫（[`Op::check_frozen_target`]，T-FIX-2005088），再做完整的前置
    /// 条件检查，再落盘；`Batch` 在克隆体上整体模拟成功后**一次性提交**，因此天然
    /// 是原子的（`ARCH-OPS-002` 的"AI 提案一键撤销"）。
    ///
    /// # Errors
    ///
    /// 目标音轨已冻结（[`ModelError::FrozenTrack`]）或前置条件不成立时返回对应
    /// [`ModelError`]，且**不改变**文档。
    pub fn apply(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        self.check_frozen_target(doc)?;
        self.precondition(doc)?;
        self.commit(doc)
    }

    /// 构造本操作的逆操作。
    ///
    /// `doc` 用于校验"本操作确实已经作用在这份文档上"（例如 `DeleteNote`
    /// 要求音符此刻**不存在**、`AddTrack` 要求音轨此刻**存在**且内容一致）。
    /// 校验失败即返回错误，绝不把撤销打到错误的文档上。
    ///
    /// # Errors
    ///
    /// - 逆操作在给定文档上不可应用 → 返回对应的具体 [`ModelError`]；
    /// - 增量取反溢出 (`i64::MIN` / `i8::MIN`) → [`ModelError::OpStateMismatch`]。
    pub fn invert(&self, doc: &YebanProjectV1) -> Result<Self, ModelError> {
        let inverse = self.structural_inverse()?;
        // `Batch` 的子操作后置条件由逆批次自身的 `apply` 逐步校验（见 `precondition`）。
        if !matches!(self, Self::Batch { .. }) {
            inverse.precondition(doc)?;
        }
        Ok(inverse)
    }

    /// 应用逆操作（等价于 `self.invert(doc)?.apply(doc)`）。
    ///
    /// # Errors
    ///
    /// 逆操作不可构造或不可应用时返回对应 [`ModelError`]。
    pub fn apply_inverse(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        let inverse = self.invert(doc)?;
        inverse.apply(doc)
    }

    /// 纯结构化逆操作：只使用本操作自带的载荷，不读文档。
    pub fn structural_inverse(&self) -> Result<Self, ModelError> {
        let inverse = match self {
            Self::AddNote {
                track_id,
                clip_id,
                note,
            } => Self::DeleteNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: note.id,
                previous_note: note.clone(),
            },
            Self::DeleteNote {
                track_id,
                clip_id,
                previous_note,
                ..
            } => Self::AddNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note: previous_note.clone(),
            },
            Self::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
            } => Self::MoveNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                delta_tick: delta_tick
                    .checked_neg()
                    .ok_or(ModelError::op_state_mismatch(self.name()))?,
                delta_pitch: delta_pitch
                    .checked_neg()
                    .ok_or(ModelError::op_state_mismatch(self.name()))?,
            },
            Self::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id,
                old_vel,
                new_vel,
            } => Self::ModifyNoteVelocity {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_vel: *new_vel,
                new_vel: *old_vel,
            },
            Self::SetNoteTiming {
                track_id,
                clip_id,
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_start_tick,
                new_duration_ticks,
            } => Self::SetNoteTiming {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_start_tick: *new_start_tick,
                old_duration_ticks: *new_duration_ticks,
                new_start_tick: *old_start_tick,
                new_duration_ticks: *old_duration_ticks,
            },
            // 纯结构化取反：只交换"前 / 后"六个值（与 `SetNoteTiming` 同型）。
            Self::SetNoteExpression {
                track_id,
                clip_id,
                note_id,
                old_probability,
                old_ratchet,
                old_micro_timing_ticks,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
            } => Self::SetNoteExpression {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_probability: *new_probability,
                old_ratchet: *new_ratchet,
                old_micro_timing_ticks: *new_micro_timing_ticks,
                new_probability: *old_probability,
                new_ratchet: *old_ratchet,
                new_micro_timing_ticks: *old_micro_timing_ticks,
            },
            // 纯结构化取反：只交换"前 / 后"四个值（与 `SetNoteExpression` 同型）。
            // `Vec` 用 `clone`（`old`/`new` 都是 `&Vec`，取反后仍然自包含）。
            Self::SetNotePitchShape {
                track_id,
                clip_id,
                note_id,
                old_bend,
                old_slide,
                new_bend,
                new_slide,
            } => Self::SetNotePitchShape {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_bend: new_bend.clone(),
                old_slide: *new_slide,
                new_bend: old_bend.clone(),
                new_slide: *old_slide,
            },
            // 纯结构化取反：只交换"前 / 后"两个 `Option<i16>`。
            Self::SetNotePitchBendPoint {
                track_id,
                clip_id,
                note_id,
                tick,
                old_cents,
                new_cents,
            } => Self::SetNotePitchBendPoint {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                tick: *tick,
                old_cents: *new_cents,
                new_cents: *old_cents,
            },
            Self::AddClipPlacement {
                track_id,
                placement,
            } => Self::RemoveClipPlacement {
                track_id: *track_id,
                placement_id: placement.id,
                previous_placement: *placement,
            },
            Self::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
            } => {
                let mut ops = vec![
                    Self::RemoveClipPlacement {
                        track_id: *track_id,
                        placement_id: new_placement.id,
                        previous_placement: *new_placement,
                    },
                    Self::RemoveClip {
                        clip_id: new_clip.id,
                        previous_clip: new_clip.clone(),
                    },
                ];
                ops.extend(
                    old_placements
                        .iter()
                        .map(|placement| Self::AddClipPlacement {
                            track_id: *track_id,
                            placement: *placement,
                        }),
                );
                Self::Batch {
                    ops,
                    description: "undo clip placement merge".to_owned(),
                }
            }
            Self::RemoveClipPlacement {
                track_id,
                previous_placement,
                ..
            } => Self::AddClipPlacement {
                track_id: *track_id,
                placement: *previous_placement,
            },
            Self::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            } => Self::SetClipPlacementDuration {
                track_id: *track_id,
                placement_id: *placement_id,
                old_duration_ticks: *new_duration_ticks,
                new_duration_ticks: *old_duration_ticks,
            },
            Self::SetClipPlacementFade {
                track_id,
                placement_id,
                old_fade_in_ticks,
                old_fade_out_ticks,
                new_fade_in_ticks,
                new_fade_out_ticks,
            } => Self::SetClipPlacementFade {
                track_id: *track_id,
                placement_id: *placement_id,
                old_fade_in_ticks: *new_fade_in_ticks,
                old_fade_out_ticks: *new_fade_out_ticks,
                new_fade_in_ticks: *old_fade_in_ticks,
                new_fade_out_ticks: *old_fade_out_ticks,
            },
            Self::SetClipTakes {
                track_id,
                placement_id,
                old_clip_id,
                new_clip_id,
                old_group,
                new_group,
            } => Self::SetClipTakes {
                track_id: *track_id,
                placement_id: *placement_id,
                old_clip_id: *new_clip_id,
                new_clip_id: *old_clip_id,
                old_group: new_group.clone(),
                new_group: old_group.clone(),
            },
            Self::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                new_muted,
            } => Self::SetClipPlacementMuted {
                track_id: *track_id,
                placement_id: *placement_id,
                old_muted: *new_muted,
                new_muted: *old_muted,
            },
            Self::SetClipPlacementOffset {
                track_id,
                placement_id,
                old_offset_samples,
                new_offset_samples,
            } => Self::SetClipPlacementOffset {
                track_id: *track_id,
                placement_id: *placement_id,
                old_offset_samples: *new_offset_samples,
                new_offset_samples: *old_offset_samples,
            },
            Self::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples,
                new_source_start_samples,
            } => Self::SetClipPlacementSourceStart {
                track_id: *track_id,
                placement_id: *placement_id,
                old_source_start_samples: *new_source_start_samples,
                new_source_start_samples: *old_source_start_samples,
            },
            Self::SetClipPlacementLoop {
                track_id,
                placement_id,
                old_loop_config,
                new_loop_config,
            } => Self::SetClipPlacementLoop {
                track_id: *track_id,
                placement_id: *placement_id,
                // `LoopConfig: Copy` ⇒ 交换两份整配置即完全可逆。
                old_loop_config: *new_loop_config,
                new_loop_config: *old_loop_config,
            },
            Self::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => Self::MoveClipPlacement {
                track_id: *track_id,
                placement_id: *placement_id,
                old_start_tick: *new_start_tick,
                new_start_tick: *old_start_tick,
            },
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => Self::MoveClipPlacementToTrack {
                from_track: *to_track,
                to_track: *from_track,
                placement_id: *placement_id,
                old_start_tick: *new_start_tick,
                new_start_tick: *old_start_tick,
            },
            Self::AddTrack { track, index } => Self::RemoveTrack {
                track_id: track.id,
                previous_track: track.clone(),
                previous_index: *index,
                previous_routing_node: false,
                previous_routing_edges: Vec::new(),
            },
            Self::RemoveTrack {
                previous_track,
                previous_index,
                previous_routing_node,
                previous_routing_edges,
                ..
            } => {
                let add = Self::AddTrack {
                    track: previous_track.clone(),
                    index: *previous_index,
                };
                if !*previous_routing_node && previous_routing_edges.is_empty() {
                    add
                } else {
                    // ⭐ T-FIX-2005376：删轨现在会原子收走路由节点与入/出边，
                    // 所以撤销不只是 `AddTrack`：先回轨，再回节点，最后按原身份/
                    // 原增益/原 lane 逐条回边。整批一次提交 ⇒ 一步撤销。
                    let mut ops = vec![add];
                    if *previous_routing_node {
                        ops.push(Self::AddRoutingNode {
                            node: previous_track.id,
                        });
                    }
                    ops.extend(
                        previous_routing_edges
                            .iter()
                            .map(|edge| Self::ConnectRouting { edge: *edge }),
                    );
                    Self::Batch {
                        ops,
                        description: "restore removed track routing".to_owned(),
                    }
                }
            }
            // 纯结构化取反：只交换"前 / 后"两个下标（与 `MoveClipPlacement` 同型）。
            Self::MoveTrack {
                track_id,
                old_index,
                new_index,
            } => Self::MoveTrack {
                track_id: *track_id,
                old_index: *new_index,
                new_index: *old_index,
            },
            Self::SetClipName {
                clip_id,
                old_name,
                new_name,
            } => Self::SetClipName {
                clip_id: *clip_id,
                old_name: new_name.clone(),
                new_name: old_name.clone(),
            },
            // 纯结构化取反：`f32` 是 `Copy`，只交换"前 / 后"两个增益
            // （与 [`Op::SetRoutingGain`] 同型；⛔ 不伪造旧值）。
            Self::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            } => Self::SetClipGain {
                clip_id: *clip_id,
                old_gain_db: *new_gain_db,
                new_gain_db: *old_gain_db,
            },
            Self::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio,
                old_pitch_shift_cents,
                new_stretch_ratio,
                new_pitch_shift_cents,
            } => Self::SetClipAudioTransform {
                clip_id: *clip_id,
                old_stretch_ratio: *new_stretch_ratio,
                old_pitch_shift_cents: *new_pitch_shift_cents,
                new_stretch_ratio: *old_stretch_ratio,
                new_pitch_shift_cents: *old_pitch_shift_cents,
            },
            // 纯结构化取反：`AssetHash` 是 `Clone`，只交换"前 / 后"两个哈希
            // （与 [`Op::SetClipGain`] 同型；⛔ 不伪造旧值）。
            Self::SetClipAsset {
                clip_id,
                old_asset,
                new_asset,
            } => Self::SetClipAsset {
                clip_id: *clip_id,
                old_asset: new_asset.clone(),
                new_asset: old_asset.clone(),
            },
            Self::AddClip { clip } => Self::RemoveClip {
                clip_id: clip.id,
                // `ClipPoolEntry` 含 `String`/`BTreeMap`, 不是 `Copy` ⇒ 逆操作必须克隆
                // (与 `ClipPlacement` 那类 `Copy` 载荷不同)。
                previous_clip: clip.clone(),
            },
            Self::RemoveClip { previous_clip, .. } => Self::AddClip {
                clip: previous_clip.clone(),
            },
            Self::AddRoutingNode { node } => Self::RemoveRoutingNode { node: *node },
            Self::RemoveRoutingNode { node } => Self::AddRoutingNode { node: *node },
            Self::ConnectRouting { edge } => Self::DisconnectRouting {
                edge_id: edge.id,
                previous_edge: *edge,
            },
            Self::DisconnectRouting { previous_edge, .. } => Self::ConnectRouting {
                edge: *previous_edge,
            },
            Self::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db,
            } => Self::SetRoutingGain {
                edge_id: *edge_id,
                old_gain_db: *new_gain_db,
                new_gain_db: *old_gain_db,
            },
            Self::SetDeviceBypassed {
                track_id,
                device_id,
                old_bypassed,
                new_bypassed,
            } => Self::SetDeviceBypassed {
                track_id: *track_id,
                device_id: *device_id,
                old_bypassed: *new_bypassed,
                new_bypassed: *old_bypassed,
            },
            Self::SetDeviceName {
                track_id,
                device_id,
                old_name,
                new_name,
            } => Self::SetDeviceName {
                track_id: *track_id,
                device_id: *device_id,
                old_name: new_name.clone(),
                new_name: old_name.clone(),
            },
            Self::SetPluginBinding {
                track_id,
                device_id,
                old_binding,
                new_binding,
            } => Self::SetPluginBinding {
                track_id: *track_id,
                device_id: *device_id,
                old_binding: new_binding.clone(),
                new_binding: old_binding.clone(),
            },
            Self::InsertDevice {
                track_id,
                slot_index,
                device,
            } => Self::RemoveDevice {
                track_id: *track_id,
                slot_index: *slot_index,
                previous_device: device.clone(),
            },
            Self::RemoveDevice {
                track_id,
                slot_index,
                previous_device,
            } => Self::InsertDevice {
                track_id: *track_id,
                slot_index: *slot_index,
                device: previous_device.clone(),
            },
            // ⭐ 精确求逆：交换两个下标即可，⛔ 不携带设备载荷。
            Self::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => Self::MoveDevice {
                track_id: *track_id,
                from_slot: *to_slot,
                to_slot: *from_slot,
            },
            Self::SetParam {
                target,
                old_val,
                new_val,
            } => Self::SetParam {
                target: *target,
                old_val: *new_val,
                new_val: *old_val,
            },
            // 纯结构化取反：只交换"前 / 后"两份配置（与 `SetTrackMute` 同型）。
            Self::SetTransportConfig {
                old_config,
                new_config,
            } => Self::SetTransportConfig {
                old_config: *new_config,
                new_config: *old_config,
            },
            Self::SetAudioConfig {
                old_config,
                new_config,
            } => Self::SetAudioConfig {
                old_config: *new_config,
                new_config: *old_config,
            },
            Self::SetRngSeed { old_seed, new_seed } => Self::SetRngSeed {
                old_seed: *new_seed,
                new_seed: *old_seed,
            },
            // 纯结构化取反：只交换"前 / 后"两个速度（与 `SetTransportConfig` 同型）。
            Self::SetTempo { old_bpm, new_bpm } => Self::SetTempo {
                old_bpm: *new_bpm,
                new_bpm: *old_bpm,
            },
            Self::SetTempoPoint {
                tick,
                old_bpm,
                new_bpm,
            } => Self::SetTempoPoint {
                tick: *tick,
                old_bpm: *new_bpm,
                new_bpm: *old_bpm,
            },
            // `String` 不是 `Copy` ⇒ 必须克隆（与 `RemoveClip` 的 `previous_clip.clone()` 同理）。
            Self::SetAuthor {
                old_author,
                new_author,
            } => Self::SetAuthor {
                old_author: new_author.clone(),
                new_author: old_author.clone(),
            },
            // 同 `SetAuthor`：`String` 不是 `Copy` ⇒ 克隆交换（⛔ 不伪造旧值）。
            Self::SetTitle {
                old_title,
                new_title,
            } => Self::SetTitle {
                old_title: new_title.clone(),
                new_title: old_title.clone(),
            },
            // `String` 不是 `Copy` ⇒ 克隆交换（与 `SetAuthor` 同型）。
            Self::SetDescription {
                old_description,
                new_description,
            } => Self::SetDescription {
                old_description: new_description.clone(),
                new_description: old_description.clone(),
            },
            // `Vec<String>` 不是 `Copy` ⇒ 克隆交换整表。
            Self::SetTags { old_tags, new_tags } => Self::SetTags {
                old_tags: new_tags.clone(),
                new_tags: old_tags.clone(),
            },
            // 同 `SetTitle`：`Vec<LyricLine>` 不是 `Copy` ⇒ 克隆交换整表。
            Self::SetLyrics {
                old_lines,
                new_lines,
            } => Self::SetLyrics {
                old_lines: new_lines.clone(),
                new_lines: old_lines.clone(),
            },
            // 纯结构化取反：只交换"前 / 后"两个拍号（与 `SetTempo` 同型）。
            // `TimeSignature` 是 `Copy` ⇒ 直接解引用，⛔ 不需要克隆。
            Self::SetTimeSignature {
                old_time_signature,
                new_time_signature,
            } => Self::SetTimeSignature {
                old_time_signature: *new_time_signature,
                new_time_signature: *old_time_signature,
            },
            Self::SetTimeSignaturePoint {
                tick,
                old_time_signature,
                new_time_signature,
            } => Self::SetTimeSignaturePoint {
                tick: *tick,
                old_time_signature: *new_time_signature,
                new_time_signature: *old_time_signature,
            },
            Self::SetKeySignature {
                old_key_signature,
                new_key_signature,
            } => Self::SetKeySignature {
                old_key_signature: *new_key_signature,
                new_key_signature: *old_key_signature,
            },
            // ⭐ **照 [`Op::SetSection`] 的先例**（⛔ 不是纯交换）：`old_asset` 为 `None`
            // 表示"创建"，而**创建态没有可交换的旧值** ⇒ 逆操作**必须是删除变体**。
            // `SetScene`/`RemoveScene` 与 `SetSection`/`RemoveSection` 成对存在，正因为
            // 同一条道理。⚠ 若在这里用"两个 `Some` 互绕"来凑一个纯交换，就会**伪造一份
            // 载荷**（把"没有旧值"偷换成"旧值等于新值"）⇒ 撤销会把资产留在文档里。
            Self::SetAsset {
                asset_hash,
                old_asset,
                new_asset,
            } => match old_asset {
                Some(previous) => Self::SetAsset {
                    asset_hash: asset_hash.clone(),
                    old_asset: Some(new_asset.clone()),
                    new_asset: previous.clone(),
                },
                None => Self::RemoveAsset {
                    asset_hash: asset_hash.clone(),
                    previous_asset: new_asset.clone(),
                },
            },
            Self::RemoveAsset {
                asset_hash,
                previous_asset,
            } => Self::SetAsset {
                asset_hash: asset_hash.clone(),
                old_asset: None,
                new_asset: previous_asset.clone(),
            },
            // 纯结构化取反：只交换"前 / 后"两个布尔。
            Self::SetTrackColor {
                track_id,
                old_color,
                new_color,
            } => Self::SetTrackColor {
                track_id: *track_id,
                old_color: new_color.clone(),
                new_color: old_color.clone(),
            },
            // 纯结构化取反：只交换"前 / 后"两个 `Option<SamplerBinding>`（同 `SetTrackColor`）。
            Self::SetTrackSampler {
                track_id,
                old_sampler,
                new_sampler,
            } => Self::SetTrackSampler {
                track_id: *track_id,
                old_sampler: new_sampler.clone(),
                new_sampler: old_sampler.clone(),
            },
            // 纯结构化取反：只交换"前 / 后"两张逐件链表（同 `SetTrackSampler`）。
            Self::SetTrackLaneChains {
                track_id,
                old_lane_chains,
                new_lane_chains,
            } => Self::SetTrackLaneChains {
                track_id: *track_id,
                old_lane_chains: new_lane_chains.clone(),
                new_lane_chains: old_lane_chains.clone(),
            },
            Self::SetTrackPreset {
                track_id,
                old_preset,
                new_preset,
            } => Self::SetTrackPreset {
                track_id: *track_id,
                old_preset: new_preset.clone(),
                new_preset: old_preset.clone(),
            },
            Self::SetTrackName {
                track_id,
                old_name,
                new_name,
            } => Self::SetTrackName {
                track_id: *track_id,
                old_name: new_name.clone(),
                new_name: old_name.clone(),
            },
            Self::SetTrackMute {
                track_id,
                old_mute,
                new_mute,
            } => Self::SetTrackMute {
                track_id: *track_id,
                old_mute: *new_mute,
                new_mute: *old_mute,
            },
            Self::SetTrackSolo {
                track_id,
                old_solo,
                new_solo,
            } => Self::SetTrackSolo {
                track_id: *track_id,
                old_solo: *new_solo,
                new_solo: *old_solo,
            },
            Self::SetTrackSoloSafe {
                track_id,
                old_solo_safe,
                new_solo_safe,
            } => Self::SetTrackSoloSafe {
                track_id: *track_id,
                old_solo_safe: *new_solo_safe,
                new_solo_safe: *old_solo_safe,
            },
            Self::SetTrackFolder {
                track_id,
                old_folder,
                new_folder,
            } => Self::SetTrackFolder {
                track_id: *track_id,
                old_folder: *new_folder,
                new_folder: *old_folder,
            },
            Self::SetTrackCollapsed {
                track_id,
                old_collapsed,
                new_collapsed,
            } => Self::SetTrackCollapsed {
                track_id: *track_id,
                old_collapsed: *new_collapsed,
                new_collapsed: *old_collapsed,
            },
            Self::SetTrackArmed {
                track_id,
                old_armed,
                new_armed,
            } => Self::SetTrackArmed {
                track_id: *track_id,
                old_armed: *new_armed,
                new_armed: *old_armed,
            },
            Self::SetTrackFrozen {
                track_id,
                old_frozen,
                new_frozen,
            } => Self::SetTrackFrozen {
                track_id: *track_id,
                old_frozen: *new_frozen,
                new_frozen: *old_frozen,
            },
            Self::SetTrackDelay {
                track_id,
                old_delay_samples,
                new_delay_samples,
            } => Self::SetTrackDelay {
                track_id: *track_id,
                old_delay_samples: *new_delay_samples,
                new_delay_samples: *old_delay_samples,
            },
            Self::SetTrackTune {
                track_id,
                old_tune_cents,
                new_tune_cents,
            } => Self::SetTrackTune {
                track_id: *track_id,
                old_tune_cents: canonical_zero(*new_tune_cents),
                new_tune_cents: canonical_zero(*old_tune_cents),
            },
            Self::SetTrackPolarity {
                track_id,
                old_invert,
                new_invert,
            } => Self::SetTrackPolarity {
                track_id: *track_id,
                old_invert: *new_invert,
                new_invert: *old_invert,
            },
            Self::SetMacro {
                track_id,
                macro_index,
                old_val,
                new_val,
            } => Self::SetMacro {
                track_id: *track_id,
                macro_index: *macro_index,
                old_val: *new_val,
                new_val: *old_val,
            },
            Self::SetMacroMappings {
                track_id,
                macro_index,
                old_mappings,
                new_mappings,
            } => Self::SetMacroMappings {
                track_id: *track_id,
                macro_index: *macro_index,
                old_mappings: new_mappings.clone(),
                new_mappings: old_mappings.clone(),
            },
            Self::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point,
            } => match old_point {
                Some(previous) => Self::SetAutomationPoint {
                    target: *target,
                    point_id: *point_id,
                    old_point: Some(*new_point),
                    new_point: *previous,
                },
                None => Self::RemoveAutomationPoint {
                    target: *target,
                    point_id: *point_id,
                    previous_point: *new_point,
                },
            },
            Self::RemoveAutomationPoint {
                target,
                point_id,
                previous_point,
            } => Self::SetAutomationPoint {
                target: *target,
                point_id: *point_id,
                old_point: None,
                new_point: *previous_point,
            },
            Self::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => match old_lane {
                Some(previous) => Self::SetAutomationLane {
                    target: *target,
                    old_lane: Some(new_lane.clone()),
                    new_lane: previous.clone(),
                },
                None => Self::RemoveAutomationLane {
                    target: *target,
                    previous_lane: new_lane.clone(),
                },
            },
            Self::RemoveAutomationLane {
                target,
                previous_lane,
            } => Self::SetAutomationLane {
                target: *target,
                old_lane: None,
                new_lane: previous_lane.clone(),
            },
            Self::SetSection {
                section_id,
                old_section,
                new_section,
            } => match old_section {
                Some(previous) => Self::SetSection {
                    section_id: *section_id,
                    old_section: Some(new_section.clone()),
                    new_section: previous.clone(),
                },
                None => Self::RemoveSection {
                    section_id: *section_id,
                    previous_section: new_section.clone(),
                },
            },
            Self::RemoveSection {
                section_id,
                previous_section,
            } => Self::SetSection {
                section_id: *section_id,
                old_section: None,
                new_section: previous_section.clone(),
            },
            Self::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => match old_scene {
                Some(previous) => Self::SetScene {
                    scene_id: *scene_id,
                    old_scene: Some(new_scene.clone()),
                    new_scene: previous.clone(),
                },
                None => Self::RemoveScene {
                    scene_id: *scene_id,
                    previous_scene: new_scene.clone(),
                },
            },
            Self::RemoveScene {
                scene_id,
                previous_scene,
            } => Self::SetScene {
                scene_id: *scene_id,
                old_scene: None,
                new_scene: previous_scene.clone(),
            },
            Self::AddPlaybackMarker { marker } => Self::DeletePlaybackMarker {
                marker: marker.clone(),
            },
            Self::DeletePlaybackMarker { marker } => Self::AddPlaybackMarker {
                marker: marker.clone(),
            },
            Self::RenamePlaybackMarker {
                id,
                old_label,
                new_label,
            } => Self::RenamePlaybackMarker {
                id: *id,
                old_label: new_label.clone(),
                new_label: old_label.clone(),
            },
            Self::Batch { ops, description } => {
                let mut inverted = Vec::with_capacity(ops.len());
                for op in ops.iter().rev() {
                    inverted.push(op.structural_inverse()?);
                }
                Self::Batch {
                    ops: inverted,
                    description: description.clone(),
                }
            }
        };
        Ok(inverse)
    }

    /// 落盘：前置条件已成立，这里只做结构变更。
    fn commit(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        match self {
            Self::AddClip { clip } => {
                doc.clip_pool.insert(clip.id, clip.clone());
                Ok(())
            }
            // 只写那**一个**显示名字段：⛔ 不碰 `id` / `content`、⛔ 不动 `clip_pool`
            // 的键、⛔ 不碰任何摆放。
            Self::SetClipName {
                clip_id, new_name, ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                clip.name = new_name.clone();
                Ok(())
            }
            // 只写那**一个** `gain_db` 字段：⛔ 不碰 `id` / `name` / `asset`、
            // ⛔ 不动 `clip_pool` 的键、⛔ 不碰任何摆放。
            Self::SetClipGain {
                clip_id,
                new_gain_db,
                ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                // 前置条件已经做过同一道内容类型门；apply 也**必*要**自己做一遍
                // （⛔ 不 assume 调用方一定先跑 precondition —— `apply` 是公开面）。
                let ClipContent::Audio { gain_db, .. } = &mut clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *gain_db = *new_gain_db;
                Ok(())
            }
            Self::SetClipAudioTransform {
                clip_id,
                new_stretch_ratio,
                new_pitch_shift_cents,
                ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio {
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &mut clip.content
                else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *stretch_ratio = *new_stretch_ratio;
                *pitch_shift_cents = *new_pitch_shift_cents;
                Ok(())
            }
            // 只写那**一个** `asset` 字段：⛔ 不碰 `id` / `name` / `gain_db`、
            // ⛔ 不动 `clip_pool` 的键、⛔ 不碰 `assets` 表（旧资产不删）、
            // ⛔ 不碰任何摆放。
            Self::SetClipAsset {
                clip_id, new_asset, ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                // 前置条件已经做过同一道内容类型门；apply 也**必*要**自己做一遍
                // （⛔ 不 assume 调用方一定先跑 precondition —— `apply` 是公开面）。
                let ClipContent::Audio { asset, .. } = &mut clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *asset = new_asset.clone();
                Ok(())
            }
            Self::RemoveClip { clip_id, .. } => {
                doc.clip_pool.remove(clip_id);
                Ok(())
            }
            Self::AddRoutingNode { node } => {
                let nodes = &mut doc.routing_graph.nodes;
                // 按字典序插入 ⇒ `nodes` 恒有序, 于是增删互为逆且无需载荷。
                let position = nodes.partition_point(|existing| existing < node);
                nodes.insert(position, *node);
                Ok(())
            }
            Self::RemoveRoutingNode { node } => {
                doc.routing_graph.nodes.retain(|existing| existing != node);
                Ok(())
            }
            Self::AddNote { clip_id, note, .. } => doc.insert_note(clip_id, note.clone()),
            Self::DeleteNote {
                clip_id, note_id, ..
            } => doc.remove_note(clip_id, note_id).map(|_removed| ()),
            Self::MoveNote {
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                if let Some(start_tick) = shifted_tick(note.start_tick, *delta_tick) {
                    note.start_tick = start_tick;
                }
                if let Some(pitch) = shifted_pitch(note.pitch, *delta_pitch) {
                    note.pitch = pitch;
                }
                Ok(())
            }
            Self::ModifyNoteVelocity {
                clip_id,
                note_id,
                new_vel,
                ..
            } => {
                doc.note_mut(clip_id, note_id)?.velocity = *new_vel;
                Ok(())
            }
            // 只写那**两个**时间字段：⛔ 不碰 `id` / `pitch` / 力度 / 任何表现力字段。
            Self::SetNoteTiming {
                clip_id,
                note_id,
                new_start_tick,
                new_duration_ticks,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.start_tick = *new_start_tick;
                note.duration_ticks = *new_duration_ticks;
                Ok(())
            }
            // 只写那**三个**表现力字段：⛔ 不碰 `id` / `start_tick` / `duration_ticks` /
            // 音高 / 力度 / 滑音 / 弯音曲线 / 歌词。
            Self::SetNoteExpression {
                clip_id,
                note_id,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.probability = *new_probability;
                note.ratchet = *new_ratchet;
                note.micro_timing_ticks = *new_micro_timing_ticks;
                Ok(())
            }
            // 只写那两个**音高形状**字段：⛔ 不碰 `id` / 时间 / 音高 / 力度 /
            // 三个表现力字段 / 歌词。弯音的空 `Vec` 就是"无弯音"（唯一拼法）。
            Self::SetNotePitchShape {
                clip_id,
                note_id,
                new_bend,
                new_slide,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.pitch_bend_curve.clone_from(new_bend);
                note.slide = *new_slide;
                Ok(())
            }
            // 只动 `pitch_bend_curve` 里的**一个**点：⛔ 不碰 `slide`、⛔ 不碰其他字段。
            // 二分定位 ⇒ 插入/覆盖/删除都不破坏升序（`precondition` 已钉住旧值）。
            Self::SetNotePitchBendPoint {
                clip_id,
                note_id,
                tick,
                new_cents,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                let index = note
                    .pitch_bend_curve
                    .binary_search_by_key(tick, |&(t, _)| t);
                match (index, new_cents) {
                    (Ok(index), Some(cents)) => note.pitch_bend_curve[index].1 = *cents,
                    (Ok(index), None) => {
                        note.pitch_bend_curve.remove(index);
                    }
                    (Err(index), Some(cents)) => {
                        note.pitch_bend_curve.insert(index, (*tick, *cents))
                    }
                    // `precondition` 已拒绝"两边都 None"以及"删一个不存在的点"。
                    (Err(_), None) => unreachable!("precondition 已钉住旧点存在"),
                }
                Ok(())
            }
            Self::AddClipPlacement {
                track_id,
                placement,
            } => {
                doc.track_mut(track_id)?
                    .clips
                    .insert(placement.id, *placement);
                Ok(())
            }
            Self::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
            } => {
                {
                    let track = doc.track_mut(track_id)?;
                    for placement in old_placements {
                        track.clips.remove(&placement.id);
                    }
                    track.clips.insert(new_placement.id, *new_placement);
                }
                doc.clip_pool.insert(new_clip.id, new_clip.clone());
                Ok(())
            }
            Self::RemoveClipPlacement {
                track_id,
                placement_id,
                ..
            } => {
                doc.track_mut(track_id)?.clips.remove(placement_id);
                // ⭐ T-FIX-2004761（返工 T-FIX-822，删摆放级联）：删掉一个摆放，
                // 也删掉各场景行里指向它的槽位（同删轨 / 删片段的删除即清理口径），
                // 否则槽位悬空，下一次 `validate()` 拒收整份文档。
                // 撤销（`AddClipPlacement`）只恢复摆放本体、不恢复槽位，与
                // `remove_track` / `remove_clip` 的既有口径一致。
                for scene in doc.scenes.values_mut() {
                    if scene.slots.get(track_id) == Some(placement_id) {
                        scene.slots.remove(track_id);
                    }
                }
                Ok(())
            }
            // 只写那**一个**长度字段：⛔ 不碰 `id` / `clip_id` / `start_tick` / `muted` /
            // `loop_config`（⭐ 与 `loop_config` 的判定关联只**登记**、⛔ 不在此联动）。
            Self::SetClipPlacementDuration {
                track_id,
                placement_id,
                new_duration_ticks,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.duration_ticks = *new_duration_ticks;
                }
                Ok(())
            }
            // 只写那**两个**淡值：⛔ 不碰 `id` / `clip_id` / `start_tick` /
            // `duration_ticks` / `muted` / `loop_config` / `offset_samples`。
            Self::SetClipPlacementFade {
                track_id,
                placement_id,
                new_fade_in_ticks,
                new_fade_out_ticks,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.fade_in_ticks = *new_fade_in_ticks;
                    placement.fade_out_ticks = *new_fade_out_ticks;
                }
                Ok(())
            }
            // 组落表 + **两侧同步**：摆放自己的 clip_id 恒等于激活 take。
            // 拆组只删表项：摆放回到单片段语义，clip_id 保持拆组前的值。
            Self::SetClipTakes {
                track_id,
                placement_id,
                new_clip_id,
                new_group,
                ..
            } => {
                match new_group {
                    Some(group) => {
                        doc.take_groups.insert(*placement_id, group.clone());
                    }
                    None => {
                        doc.take_groups.remove(placement_id);
                    }
                }
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.clip_id = *new_clip_id;
                }
                Ok(())
            }
            // 只写那**一个**静音开关：⛔ 不碰 `id` / `clip_id` / `start_tick` /
            // `duration_ticks` / `loop_config`。
            Self::SetClipPlacementMuted {
                track_id,
                placement_id,
                new_muted,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.muted = *new_muted;
                }
                Ok(())
            }
            // 只写那**一个**偏移字段：⛔ 不碰 `id` / `clip_id` / `start_tick` /
            // `duration_ticks` / `muted` / `loop_config`。0 归一化为 `None`
            // （缺省即无偏移，落盘不变）。
            Self::SetClipPlacementOffset {
                track_id,
                placement_id,
                new_offset_samples,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.offset_samples = if *new_offset_samples == 0 {
                        None
                    } else {
                        Some(*new_offset_samples)
                    };
                }
                Ok(())
            }
            Self::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                new_source_start_samples,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.source_start_samples = *new_source_start_samples;
                }
                Ok(())
            }
            // 只写那**一个**结构体字段：⛔ 不碰 `id` / `clip_id` / `start_tick` /
            // `duration_ticks` / `muted`。⭐ 整体替换，⛔ 不是逐字段合并。
            Self::SetClipPlacementLoop {
                track_id,
                placement_id,
                new_loop_config,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.loop_config = *new_loop_config;
                }
                Ok(())
            }
            Self::MoveClipPlacement {
                track_id,
                placement_id,
                new_start_tick,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.start_tick = *new_start_tick;
                }
                Ok(())
            }
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                new_start_tick,
                ..
            } => {
                // 先取走再放回：`BTreeMap::remove` + `insert`，摆放身份与除起点外的
                // 全部字段原样搬运（前置条件已保证它在 `from_track` 里）。
                let mut placement = doc
                    .track_mut(from_track)?
                    .clips
                    .remove(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                placement.start_tick = *new_start_tick;
                doc.track_mut(to_track)?
                    .clips
                    .insert(*placement_id, placement);
                Ok(())
            }
            Self::AddTrack { track, index } => doc.insert_track_at(track.clone(), *index),
            Self::RemoveTrack { track_id, .. } => doc.remove_track(track_id).map(|_removed| ()),
            Self::MoveTrack {
                track_id,
                new_index,
                ..
            } => {
                doc.move_track(track_id, *new_index);
                Ok(())
            }
            Self::ConnectRouting { edge } => {
                let graph = &mut doc.routing_graph;
                if graph.edges.insert(edge.id, *edge).is_none() {
                    Ok(())
                } else {
                    Err(ModelError::duplicate_entity_id(edge.id))
                }
            }
            Self::DisconnectRouting { edge_id, .. } => {
                doc.routing_graph.edges.remove(edge_id);
                Ok(())
            }
            Self::SetRoutingGain {
                edge_id,
                new_gain_db,
                ..
            } => {
                if let Some(edge) = doc.routing_graph.edges.get_mut(edge_id) {
                    edge.gain_db = *new_gain_db;
                }
                Ok(())
            }
            // 只写那**一个**旁通开关：⛔ 不碰 `id` / `name` / `kind` / `params` /
            // `latency_samples`（延迟值照旧保留，只是旁通期间不计入相位）。
            Self::SetDeviceBypassed {
                track_id,
                device_id,
                new_bypassed,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].bypassed = *new_bypassed;
                Ok(())
            }
            // 只写那**一个**显示名字段：⛔ 不碰 `id` / `kind` / `params` /
            // `latency_samples`，⭐ 也⛔ 不碰 `bypassed`（行为开关，本票有意不做）。
            Self::SetDeviceName {
                track_id,
                device_id,
                new_name,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].name = new_name.clone();
                Ok(())
            }
            // 只写那**一个**插件绑定字段：⛔ 不碰 `id` / `name` / `kind` / `params` /
            // `bypassed` / `latency_samples`。⚠ `None` = 解绑。
            // ⚠ kind 约束与陈旧载荷已在 precondition 校验，这里只做赋值。
            Self::SetPluginBinding {
                track_id,
                device_id,
                new_binding,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].plugin = new_binding.clone();
                Ok(())
            }
            Self::InsertDevice {
                track_id,
                slot_index,
                device,
            } => {
                doc.track_mut(track_id)?
                    .devices
                    .insert(*slot_index, device.clone());
                Ok(())
            }
            Self::RemoveDevice {
                track_id,
                slot_index,
                ..
            } => {
                doc.track_mut(track_id)?.devices.remove(*slot_index);
                Ok(())
            }
            Self::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => {
                let devices = &mut doc.track_mut(track_id)?.devices;
                let moved = devices.remove(*from_slot);
                devices.insert(*to_slot, moved);
                Ok(())
            }
            Self::SetParam {
                target, new_val, ..
            } => write_param(doc, *target, *new_val),
            // 只写那**一个**色标字段：⛔ 不碰 `id` / `name` / `kind` / 集合 / 混音标量。
            // ⚠ `new_color: None` = **清除**（回退品牌分支 `#2C3A63`），⛔ 不是"丢失"。
            Self::SetTrackColor {
                track_id,
                new_color,
                ..
            } => {
                doc.track_mut(track_id)?.color = new_color.clone();
                Ok(())
            }
            // 只写那**一个**绑定字段：⛔ 不碰设备链、⛔ 不碰 `color`/`name`/集合/混音标量。
            // ⚠ `new_sampler: None` = **解绑**（这条轨不再用采样器），⛔ 不是"丢失"。
            // ⚠ 载荷是路径字符串，⛔ 模型**不解析**它（那是控制侧的事）。
            Self::SetTrackSampler {
                track_id,
                new_sampler,
                ..
            } => {
                doc.track_mut(track_id)?.sampler = new_sampler.clone();
                Ok(())
            }
            // 只写那**一个**逐件链字段（整表替换）：⛔ 不碰设备链、宏、自动化、
            // 摆放、混音标量，也⛔ 不碰其它轨。
            Self::SetTrackLaneChains {
                track_id,
                new_lane_chains,
                ..
            } => {
                doc.track_mut(track_id)?.lane_chains = new_lane_chains.clone();
                Ok(())
            }
            // 只写那**一个**预制状态字段：不碰设备链、宏、自动化、路由、混音标量。
            Self::SetTrackPreset {
                track_id,
                new_preset,
                ..
            } => {
                doc.track_mut(track_id)?.preset = new_preset.clone().map(Box::new);
                Ok(())
            }
            // 只写那**一个**名字字段：不碰 `volume_db` / `pan` / `mute` / `solo` /
            // `solo_safe` / `folder_id`，也⛔ 不碰其它轨、⛔ 不碰 `id`。
            Self::SetTrackName {
                track_id, new_name, ..
            } => {
                doc.track_mut(track_id)?.name = new_name.clone();
                Ok(())
            }
            // 只写那**一个**布尔字段：不碰 `solo_safe`、不碰音量、不碰路由。
            Self::SetTrackMute {
                track_id, new_mute, ..
            } => {
                doc.track_mut(track_id)?.mute = *new_mute;
                Ok(())
            }
            Self::SetTrackSolo {
                track_id, new_solo, ..
            } => {
                doc.track_mut(track_id)?.solo = *new_solo;
                Ok(())
            }
            // 只写那**一个**独奏安全字段：⛔ 不碰 `solo` / `mute` / 音量 / 路由。
            Self::SetTrackSoloSafe {
                track_id,
                new_solo_safe,
                ..
            } => {
                doc.track_mut(track_id)?.solo_safe = *new_solo_safe;
                Ok(())
            }
            // 只写显示父级一个字段；⛔ 不碰任何音频语义字段。
            Self::SetTrackFolder {
                track_id,
                new_folder,
                ..
            } => {
                doc.track_mut(track_id)?.folder_id = *new_folder;
                Ok(())
            }
            // 只写显示折叠态一个字段：`false` 归一到 `None`，缺省即展开。
            Self::SetTrackCollapsed {
                track_id,
                new_collapsed,
                ..
            } => {
                doc.track_mut(track_id)?.folder_collapsed =
                    if *new_collapsed { Some(true) } else { None };
                Ok(())
            }
            // 只写那**一个**待录字段：⛔ 不碰 `mute` / `solo` / 音量 / 路由，
            // ⛔ 不动其它轨。关掉时归一到 `None`（缺省即未待录，落盘回到默认形状）。
            Self::SetTrackArmed {
                track_id,
                new_armed,
                ..
            } => {
                doc.track_mut(track_id)?.armed = if *new_armed { Some(true) } else { None };
                Ok(())
            }
            // 只写那**一个**冻结字段：⛔ 不碰 `mute` / `solo` / 音量 / 路由，
            // ⛔ 不动其它轨。解冻时归一到 `None`（缺省即未冻结，落盘回到默认形状）。
            Self::SetTrackFrozen {
                track_id,
                new_frozen,
                ..
            } => {
                doc.track_mut(track_id)?.frozen = if *new_frozen { Some(true) } else { None };
                Ok(())
            }
            // 只写那**一个**延时字段：⛔ 不碰 `volume_db` / `pan` / `mute` / `solo` /
            // `invert_polarity`。0 归一化为 `None`（缺省即无延时，落盘不变）。
            Self::SetTrackDelay {
                track_id,
                new_delay_samples,
                ..
            } => {
                doc.track_mut(track_id)?.delay_samples = if *new_delay_samples == 0 {
                    None
                } else {
                    Some(*new_delay_samples)
                };
                Ok(())
            }
            // 只写那**一个**调律偏移字段：⛔ 不碰 `volume_db` / `pan` / `mute` / `solo` /
            // `delay_samples` / `invert_polarity`。0.0 / −0.0 归一化为 `None`（缺省即无偏移，落盘不变）。
            Self::SetTrackTune {
                track_id,
                new_tune_cents,
                ..
            } => {
                let normalized = canonical_zero(*new_tune_cents);
                doc.track_mut(track_id)?.tune_offset_cents = if normalized == 0.0 {
                    None
                } else {
                    Some(normalized)
                };
                Ok(())
            }
            // 只写那**一个**极性开关：⛔ 不碰 `delay_samples` 与其它混音字段。
            // false 归一化为 `None`（缺省即不反转，落盘不变）。
            Self::SetTrackPolarity {
                track_id,
                new_invert,
                ..
            } => {
                doc.track_mut(track_id)?.invert_polarity =
                    if *new_invert { Some(true) } else { None };
                Ok(())
            }
            // 整体替换三个字段：⛔ 不逐字段写（见枚举文档：三个字段是一个作者选择）。
            Self::SetTransportConfig { new_config, .. } => {
                doc.transport = *new_config;
                Ok(())
            }
            // 整体替换四个字段：⛔ 不逐字段写（见枚举文档：四个字段是一份硬件配置）。
            Self::SetAudioConfig { new_config, .. } => {
                doc.audio_config = *new_config;
                Ok(())
            }
            // 只写那**一个**顶层字段：⛔ 不碰 `probability` / `melodySeed` / 其它字段。
            Self::SetRngSeed { new_seed, .. } => {
                doc.rng_seed = *new_seed;
                Ok(())
            }
            // 只写那**一个**顶层字段：⛔ 不碰 `time_signature`、⛔ 不碰 `TransportConfig`。
            Self::SetTempo { new_bpm, .. } => {
                doc.bpm = *new_bpm;
                Ok(())
            }
            Self::SetTempoPoint { tick, new_bpm, .. } => {
                match new_bpm {
                    Some(bpm) => {
                        doc.tempo_map.insert(*tick, *bpm);
                    }
                    None => {
                        doc.tempo_map.remove(tick);
                    }
                }
                Ok(())
            }
            // 只写那**一个**顶层字段：⛔ 不碰 `title`、⛔ 不碰 `bpm`。
            Self::SetAuthor { new_author, .. } => {
                doc.author = new_author.clone();
                Ok(())
            }
            // 只写那**一个**顶层字段：⛔ 不碰 `author`、⛔ 不碰 `bpm`、⛔ 不碰 `id`。
            Self::SetTitle { new_title, .. } => {
                doc.title = new_title.clone();
                Ok(())
            }
            // 只写 `metadata.description`：⛔ 不碰 `metadata.tags` / 时间戳 /
            // 顶层 `title` / `author`。自由文本无校验，空串是合法明示值。
            Self::SetDescription {
                new_description, ..
            } => {
                doc.metadata.description = new_description.clone();
                Ok(())
            }
            // 只写 `metadata.tags`：整表替换，⛔ 不碰同结构的描述/时间戳。
            Self::SetTags { new_tags, .. } => {
                doc.metadata.tags = new_tags.clone();
                Ok(())
            }
            // 只写那**一个**顶层字段（整表替换）：⛔ 不碰音符的 `syllable`
            //（那是音符级字段，与行级时间轴不互相推导，见 `lyrics` 模块文档）。
            Self::SetLyrics { new_lines, .. } => {
                doc.lyrics = new_lines.clone();
                Ok(())
            }
            // 只写那**一个**顶层字段：⛔ 不碰 `bpm` / `title` / `author` / `transport` /
            // `audio_config` / `tracks` / `clip_pool`。⚠ 改的是**栅格几何**（节拍器 / 小节
            // 长度 / SMF 元事件），⛔ 不移动任何 tick（本渲染器是 tick 基的）。
            Self::SetTimeSignature {
                new_time_signature, ..
            } => {
                doc.time_signature = *new_time_signature;
                Ok(())
            }
            Self::SetTimeSignaturePoint {
                tick,
                new_time_signature,
                ..
            } => {
                match new_time_signature {
                    Some(ts) => {
                        doc.time_signature_map.insert(*tick, *ts);
                    }
                    None => {
                        doc.time_signature_map.remove(tick);
                    }
                }
                Ok(())
            }
            Self::SetKeySignature {
                new_key_signature, ..
            } => {
                doc.key_signature = *new_key_signature;
                Ok(())
            }
            // 只取走那**一个**索引项：⛔ 不碰 `clip_pool`、⛔ 不碰归档里的字节。
            Self::RemoveAsset { asset_hash, .. } => {
                doc.assets.remove(asset_hash);
                Ok(())
            }
            // 只写那**一个**索引项：⛔ 不碰 `clip_pool`、⛔ 不碰资产字节（字节在归档里）。
            Self::SetAsset {
                asset_hash,
                new_asset,
                ..
            } => {
                doc.assets.insert(asset_hash.clone(), new_asset.clone());
                Ok(())
            }
            Self::SetMacro {
                track_id,
                macro_index,
                new_val,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                if let Some(macro_parameter) = track.macros.get_mut(*macro_index) {
                    macro_parameter.value = *new_val;
                }
                Ok(())
            }
            Self::SetMacroMappings {
                track_id,
                macro_index,
                new_mappings,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                if let Some(macro_parameter) = track.macros.get_mut(*macro_index) {
                    macro_parameter.mappings = new_mappings.clone();
                }
                Ok(())
            }
            Self::SetAutomationPoint {
                target,
                point_id,
                new_point,
                ..
            } => {
                let track = doc.track_mut(&target.track_id())?;
                let lane = track
                    .automation_lanes
                    .entry(*target)
                    .or_insert_with(|| AutomationLane::implicit(*target));
                lane.points.insert(*point_id, *new_point);
                Ok(())
            }
            Self::RemoveAutomationPoint {
                target, point_id, ..
            } => {
                let track = doc.track_mut(&target.track_id())?;
                let mut drop_lane = false;
                if let Some(lane) = track.automation_lanes.get_mut(target) {
                    lane.points.remove(point_id);
                    // 只回收"与隐式泳道逐位不可区分"的泳道 —— 这正是
                    // `SetAutomationPoint` 自动创建的那一种，于是自动建/自动收**精确互逆**。
                    // 带读写模式或取值域的泳道即使空着也保留（否则它的属性会在
                    // "移空最后一个点 → 撤销"这一步丢失）。
                    drop_lane = lane.is_implicit();
                }
                if drop_lane {
                    track.automation_lanes.remove(target);
                }
                Ok(())
            }
            Self::SetAutomationLane {
                target, new_lane, ..
            } => {
                doc.track_mut(&target.track_id())?
                    .automation_lanes
                    .insert(*target, new_lane.clone());
                Ok(())
            }
            Self::RemoveAutomationLane { target, .. } => {
                doc.track_mut(&target.track_id())?
                    .automation_lanes
                    .remove(target);
                Ok(())
            }
            Self::SetSection {
                section_id,
                new_section,
                ..
            } => {
                doc.sections.insert(*section_id, new_section.clone());
                Ok(())
            }
            Self::RemoveSection { section_id, .. } => {
                doc.sections.remove(section_id);
                Ok(())
            }
            Self::SetScene {
                scene_id,
                new_scene,
                ..
            } => {
                doc.scenes.insert(*scene_id, new_scene.clone());
                Ok(())
            }
            Self::RemoveScene { scene_id, .. } => {
                doc.scenes.remove(scene_id);
                Ok(())
            }
            Self::AddPlaybackMarker { marker } => {
                doc.markers.push(marker.clone());
                doc.markers.sort_by_key(|m| (m.tick, m.id));
                Ok(())
            }
            Self::DeletePlaybackMarker { marker } => {
                doc.markers.retain(|m| m.id != marker.id);
                Ok(())
            }
            Self::RenamePlaybackMarker { id, new_label, .. } => {
                // 前置条件已保证目标存在且 `label == old_label`；这里只写 `label` 一个字段。
                let marker = some_or_return!(
                    doc.markers.iter_mut().find(|m| m.id == *id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                marker.label = new_label.clone();
                Ok(())
            }
            Self::Batch { ops, .. } => {
                // 原子性不再靠整份文档深拷贝：逐条施加并记录每条 op 的
                // **结构化逆操作**；任一条失败就按相反顺序回放已施加的逆操作。
                // 拷贝量只与真正被触及的实体有关，不再随工程规模整份复制。
                // 失败回滚语义与旧实现的“克隆体试跑、成功才换入”逐位一致；
                // 既有 `batch_is_atomic_when_a_sub_op_fails` 与嵌套批次判据继续钉住。
                let mut applied_inverses: Vec<Self> = Vec::with_capacity(ops.len());
                for op in ops {
                    let inverse = match op.structural_inverse() {
                        Ok(inverse) => inverse,
                        Err(error) => {
                            rollback_batch(doc, &applied_inverses)?;
                            return Err(error);
                        }
                    };
                    match op.apply(doc) {
                        Ok(()) => applied_inverses.push(inverse),
                        Err(error) => {
                            rollback_batch(doc, &applied_inverses)?;
                            return Err(error);
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// 按相反顺序回放已成功施加的批量子操作的结构化逆操作。
///
/// 只在 [`Op::Batch`] 的 `commit` 失败路径调用；不复制整份文档。
fn rollback_batch(doc: &mut YebanProjectV1, applied_inverses: &[Op]) -> Result<(), ModelError> {
    for inverse in applied_inverses.iter().rev() {
        inverse.apply(doc)?;
    }
    Ok(())
}

/// 读取 [`AutomationTarget`] 指向的当前参数值。
pub(crate) fn read_param(
    doc: &YebanProjectV1,
    target: AutomationTarget,
) -> Result<f32, ModelError> {
    match target {
        AutomationTarget::TrackVolume { track_id } => Ok(doc.track(&track_id)?.volume_db),
        AutomationTarget::TrackPan { track_id } => Ok(doc.track(&track_id)?.pan),
        AutomationTarget::SendGain { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "send gain must be edited via Op::SetRoutingGain to preserve Option semantics",
        }),
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => {
            let track = doc.track(&track_id)?;
            let device =
                track
                    .devices
                    .get(slot_index)
                    .ok_or(ModelError::device_slot_out_of_range(
                        slot_index,
                        track.devices.len(),
                    ))?;
            let param = device
                .params
                .get(param_index)
                .ok_or(ModelError::ParamIndexOutOfRange {
                    index: param_index,
                    len: device.params.len(),
                })?;
            Ok(param.value)
        }
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => read_macro(doc, &track_id, macro_index),
        // ⭐ `MidiCc` **没有**静态参数：它的当前值就是泳道曲线本身（缺省 0）。
        //   若在这里返回一个"文档里的值"，就会和"泳道求值"形成两个事实源 ⇒ 明确拒绝。
        AutomationTarget::MidiCc { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "MIDI CC has no static parameter: its value is the lane curve itself",
        }),
    }
}

/// 写入 [`AutomationTarget`] 指向的参数值。
fn write_param(
    doc: &mut YebanProjectV1,
    target: AutomationTarget,
    value: f32,
) -> Result<(), ModelError> {
    match target {
        AutomationTarget::TrackVolume { track_id } => {
            doc.track_mut(&track_id)?.volume_db = value;
            Ok(())
        }
        AutomationTarget::TrackPan { track_id } => {
            doc.track_mut(&track_id)?.pan = value;
            Ok(())
        }
        AutomationTarget::SendGain { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "send gain must be edited via Op::SetRoutingGain to preserve Option semantics",
        }),
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => {
            let track = doc.track_mut(&track_id)?;
            let slot_count = track.devices.len();
            let device = track
                .devices
                .get_mut(slot_index)
                .ok_or(ModelError::device_slot_out_of_range(slot_index, slot_count))?;
            let param_count = device.params.len();
            let param =
                device
                    .params
                    .get_mut(param_index)
                    .ok_or(ModelError::ParamIndexOutOfRange {
                        index: param_index,
                        len: param_count,
                    })?;
            param.value = value;
            Ok(())
        }
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => {
            let track = doc.track_mut(&track_id)?;
            let macro_count = track.macros.len();
            let macro_parameter =
                track
                    .macros
                    .get_mut(macro_index)
                    .ok_or(ModelError::MacroIndexOutOfRange {
                        index: macro_index,
                        len: macro_count,
                    })?;
            macro_parameter.value = value;
            Ok(())
        }
        AutomationTarget::MidiCc { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "MIDI CC has no static parameter: write its lane points instead",
        }),
    }
}

/// 校验参数写入值是否落在该目标允许的范围内。
fn validate_param_value(target: AutomationTarget, value: f32) -> Result<(), ModelError> {
    if !value.is_finite() {
        return Err(ModelError::non_finite("param.value", f64::from(value)));
    }
    match target {
        AutomationTarget::TrackPan { .. } => {
            if !(-1.0..=1.0).contains(&value) {
                return Err(ModelError::PanOutOfRange { value });
            }
            Ok(())
        }
        AutomationTarget::TrackVolume { .. } | AutomationTarget::SendGain { .. } => {
            // ⭐ T-FIX-712：与 `nominal_domain()` 同源 [-60, 12]，与 pan 同口径
            // （拒绝而非钳位），边界值本身合法；非有限已在上面拒绝。
            if !(crate::automation::NOMINAL_GAIN_MIN_DB..=crate::automation::NOMINAL_GAIN_MAX_DB)
                .contains(&value)
            {
                return Err(ModelError::GainOutOfRange { value });
            }
            Ok(())
        }
        AutomationTarget::Macro { .. } => validate_macro_value(value),
        _ => Ok(()),
    }
}

/// 读取宏位置。
fn read_macro(
    doc: &YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
) -> Result<f32, ModelError> {
    Ok(read_macro_parameter(doc, track_id, macro_index)?.value)
}

/// 读一个宏参数的完整结构（[`read_macro`] 只取 `value`，这个取全部）。
fn read_macro_parameter<'a>(
    doc: &'a YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
) -> Result<&'a crate::project::MacroParameter, ModelError> {
    let track = doc.track(track_id)?;
    track
        .macros
        .get(macro_index)
        .ok_or(ModelError::MacroIndexOutOfRange {
            index: macro_index,
            len: track.macros.len(),
        })
}

/// 校验宏位置范围。
fn validate_macro_value(value: f32) -> Result<(), ModelError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(ModelError::MacroValueOutOfRange { value });
    }
    Ok(())
}

/// 读取自动化点（`Ok(None)` 表示该目标/点当前不存在）。
fn read_automation_point<'a>(
    doc: &'a YebanProjectV1,
    target: &AutomationTarget,
    point_id: &EntityId,
) -> Result<Option<&'a AutomationPoint>, ModelError> {
    // 音轨必须存在（`TrackNotFound`），否则"点不存在"会掩盖"目标根本不存在"。
    doc.track(&target.track_id())?;
    Ok(doc
        .automation_lane(target)
        .and_then(|lane| lane.points.get(point_id)))
}
