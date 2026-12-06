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
    PlaybackMarker, PluginBinding, RoutingEdge, SamplerBinding, SceneV3, SectionV3, TakeGroup,
    TimeSignature, TrackV3, TransportConfig, YebanProjectV1, validate_lane_chains,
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
            .ok_or(ModelError::ClipNotFound {
                id: placement.clip_id,
            })?;
        let ClipContent::Midi { notes } = &clip.content else {
            return Err(ModelError::ClipContentKindMismatch {
                id: placement.clip_id,
            });
        };
        let mut signatures = Vec::with_capacity(notes.len());
        for note in notes.values() {
            let absolute_start = placement.start_tick.checked_add(note.start_tick).ok_or(
                ModelError::MergePlacementsInvalid {
                    detail: "note start tick overflows the timeline",
                },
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
            return Err(ModelError::MergePlacementsInvalid {
                detail: "merge needs at least two placements",
            });
        }
        let track = doc.track(&track_id)?;
        let mut seen = std::collections::BTreeSet::new();
        for placement in old_placements {
            if !seen.insert(placement.id) {
                return Err(ModelError::MergePlacementsInvalid {
                    detail: "duplicate placement id in merge payload",
                });
            }
            let current = track
                .clips
                .get(&placement.id)
                .ok_or(ModelError::ClipPlacementNotFound { id: placement.id })?;
            if current != placement {
                return Err(ModelError::OpStateMismatch {
                    op: "MergeClipPlacements",
                });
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
                return Err(ModelError::MergePlacementsInvalid {
                    detail: "merge only accepts plain MIDI placements (no loop/mute/fade/offset/source start)",
                });
            }
            if !doc.clip_pool.contains_key(&placement.clip_id) {
                return Err(ModelError::ClipNotFound {
                    id: placement.clip_id,
                });
            }
            let ClipContent::Midi { .. } = &doc.clip_pool[&placement.clip_id].content else {
                return Err(ModelError::ClipContentKindMismatch {
                    id: placement.clip_id,
                });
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
                ModelError::MergePlacementsInvalid {
                    detail: "merged duration overflows tick space",
                },
            )?;
        }
        let merged_duration =
            cursor
                .checked_sub(merged_start)
                .ok_or(ModelError::MergePlacementsInvalid {
                    detail: "merged duration underflows tick space",
                })?;
        if merged_duration == 0 {
            return Err(ModelError::MergePlacementsInvalid {
                detail: "merged duration is zero",
            });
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
                    return Err(ModelError::DuplicateEntityId { id: note.id });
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
                if current != previous_note {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if shifted_tick(current.start_tick, *delta_tick).is_none() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if current.velocity != *old_vel {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if current.start_tick != *old_start_tick
                    || current.duration_ticks != *old_duration_ticks
                {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if !same_optional_f32(*old_probability, current.probability)
                    || *old_ratchet != current.ratchet
                    || *old_micro_timing_ticks != current.micro_timing_ticks
                {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // ⚠ 值域**照抄** `MidiNote::validate` 的同三条（⛔ 不自造新错误变体）：
                // 否则 `apply` 会写出一份 `validate()` 拒绝的文档。
                if let Some(probability) = new_probability
                    && (!probability.is_finite()
                        || !(crate::music::PROBABILITY_MIN..=crate::music::PROBABILITY_MAX)
                            .contains(probability))
                {
                    return Err(ModelError::ProbabilityOutOfRange {
                        value: *probability,
                    });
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
                if *old_bend != current.pitch_bend_curve || *old_slide != current.slide {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if old_cents.is_none() && new_cents.is_none() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // ⭐ 现值必须逐位等于 `old_cents`（⛔ 不信调用方声明的旧状态）。
                // `None` 的含义是"该 tick 没有点"，与 `pitch_bend_curve` 的**缺席**
                // 同一语义 —— 因此这里比较的是"有没有这个 tick 的点"。
                let actual = current
                    .pitch_bend_curve
                    .iter()
                    .find_map(|&(t, cents)| (t == *tick).then_some(cents));
                if actual != *old_cents {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if let Some(cents) = new_cents
                    && !(-crate::music::PITCH_BEND_CENTS_MAX_ABS
                        ..=crate::music::PITCH_BEND_CENTS_MAX_ABS)
                        .contains(cents)
                {
                    return Err(ModelError::PitchBendCentsOutOfRange {
                        value: i32::from(*cents),
                        tick: *tick,
                    });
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
                    return Err(ModelError::ClipNotFound {
                        id: placement.clip_id,
                    });
                }
                if track.clips.contains_key(&placement.id) {
                    return Err(ModelError::DuplicateEntityId { id: placement.id });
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                if current != previous_placement {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    return Err(ModelError::MergePlacementsInvalid {
                        detail: "new placement clip_id must equal new_clip id",
                    });
                }
                if new_placement.id == new_clip.id {
                    return Err(ModelError::MergePlacementsInvalid {
                        detail: "new placement id and new clip id must differ",
                    });
                }
                if track.clips.contains_key(&new_placement.id) {
                    return Err(ModelError::DuplicateEntityId {
                        id: new_placement.id,
                    });
                }
                if doc.clip_pool.contains_key(&new_clip.id) {
                    return Err(ModelError::DuplicateEntityId { id: new_clip.id });
                }
                if new_placement.start_tick != merged_start
                    || new_placement.duration_ticks != merged_duration
                {
                    return Err(ModelError::MergePlacementsInvalid {
                        detail: "new placement span must equal the old duration sum",
                    });
                }
                if new_placement.loop_config != LoopConfig::default()
                    || new_placement.muted
                    || new_placement.fade_in_ticks.is_some()
                    || new_placement.fade_out_ticks.is_some()
                    || new_placement.offset_samples.is_some()
                    || new_placement.source_start_samples.is_some()
                {
                    return Err(ModelError::MergePlacementsInvalid {
                        detail: "new placement must be a plain MIDI placement",
                    });
                }
                let ClipContent::Midi { notes } = &new_clip.content else {
                    return Err(ModelError::ClipContentKindMismatch { id: new_clip.id });
                };
                let mut expected = Vec::new();
                for placement in old_placements {
                    expected.extend(Self::clip_merge_signatures(doc, placement)?);
                }
                let mut actual = Vec::with_capacity(notes.len());
                for note in notes.values() {
                    let absolute_start = merged_start.checked_add(note.start_tick).ok_or(
                        ModelError::MergePlacementsInvalid {
                            detail: "merged note start tick overflows the timeline",
                        },
                    )?;
                    actual.push(Self::clip_merge_note_signature(note, absolute_start));
                }
                expected.sort_unstable();
                actual.sort_unstable();
                if expected != actual {
                    return Err(ModelError::MergePlacementsInvalid {
                        detail: "new clip note multiset does not match the old placements",
                    });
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                // ⚠ `u64` 的比较是**值比较** ⇒ 陈旧载荷必被拒。
                if current.duration_ticks != *old_duration_ticks {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                // ⚠ `Option` 逐字段**值比较**（`None` 与 `Some(0)` 不等价）⇒ 陈旧载荷必被拒。
                if current.fade_in_ticks != *old_fade_in_ticks
                    || current.fade_out_ticks != *old_fade_out_ticks
                {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                if current.clip_id != *old_clip_id {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let current_group = doc.take_groups.get(placement_id);
                if current_group != old_group.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if !doc.clip_pool.contains_key(new_clip_id) {
                    return Err(ModelError::ClipNotFound { id: *new_clip_id });
                }
                if let Some(group) = new_group {
                    if group.id != *placement_id {
                        return Err(ModelError::EntityKeyMismatch {
                            key: *placement_id,
                            embedded: group.id,
                        });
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                // ⚠ `bool` 的比较是**值比较**（与 [`Op::SetTrackMute`] 同口径）⇒ 陈旧载荷必被拒。
                if current.muted != *old_muted {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                // ⚠ `None` 视作 0 的解出值比较 ⇒ 陈旧载荷必被拒。
                if current.offset_samples.unwrap_or(0) != *old_offset_samples {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                // `Option` 逐字段值比较（`None` 与 `Some(0)` 不等价）⇒ 陈旧载荷必被拒。
                if current.source_start_samples != *old_source_start_samples {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let entry =
                    doc.clip_pool
                        .get(&current.clip_id)
                        .ok_or(ModelError::ClipNotFound {
                            id: current.clip_id,
                        })?;
                if !matches!(entry.content, crate::project::ClipContent::Audio { .. }) {
                    return Err(ModelError::ClipContentKindMismatch {
                        id: current.clip_id,
                    });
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                // ⚠ `LoopConfig` 派生 `PartialEq + Eq` ⇒ 逐字段值比较（陈旧载荷必被拒）。
                // ⛔ 旧值**只**从文档读，调用方声明的 `old_loop_config` 只是"我以为现值是它"。
                if current.loop_config != *old_loop_config {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                if current.start_tick != *old_start_tick {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let from = doc.track(from_track)?;
                let current = from
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
                if current.start_tick != *old_start_tick {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                doc.track(to_track)?;
                Ok(())
            }
            Self::AddTrack { track, index } => {
                track.validate()?;
                if doc.tracks.contains_key(&track.id) {
                    return Err(ModelError::DuplicateEntityId { id: track.id });
                }
                if let Some(target_index) = index {
                    if track.id == doc.master_bus_track_id && !track.id.is_nil() {
                        return Err(ModelError::OpStateMismatch { op: self.name() });
                    }
                    if *target_index > doc.display_track_ids().len() {
                        return Err(ModelError::OpStateMismatch { op: self.name() });
                    }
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
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let current = doc.track(track_id)?;
                if current != previous_track {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if let Some(expected_index) = previous_index {
                    let current_index =
                        doc.display_track_ids().iter().position(|id| id == track_id);
                    if current_index != Some(*expected_index) {
                        return Err(ModelError::OpStateMismatch { op: self.name() });
                    }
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
                if *track_id == doc.master_bus_track_id && !track_id.is_nil() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                doc.track(track_id)?;
                let order = doc.display_track_ids();
                let current = order
                    .iter()
                    .position(|id| id == track_id)
                    .ok_or(ModelError::TrackNotFound { id: *track_id })?;
                if current != *old_index {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if *new_index >= order.len() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if *new_index == *old_index {
                    // 原地不动不是一次编辑（首轨上移 / 末轨下移的边界在宿主层拦住；
                    // 这里是第二道防线：不让空操作进撤销栈）。
                    return Err(ModelError::OpStateMismatch { op: self.name() });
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
                    return Err(ModelError::DuplicateEntityId { id: clip.id });
                }
                Ok(())
            }
            Self::SetClipName {
                clip_id, old_name, ..
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetTrackName`] / [`Op::SetAuthor`]
                // 同一口径）⇒ 陈旧载荷必被拒。
                if clip.name != *old_name {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                // ⚠ 内容类型门必须**早于**陈旧载荷比较：MIDI 片段没有 `gain_db` 可读
                // ⇒ 报 `ClipContentKindMismatch`（⛔ 不 panic、⛔ 不静默当作 0 dB）。
                let ClipContent::Audio { gain_db, .. } = &clip.content else {
                    return Err(ModelError::ClipContentKindMismatch { id: *clip_id });
                };
                // `f32` 逐位比较（`-0.0` 与 `0.0` 位不同）⇒ 陈旧载荷必被拒。
                if !same_f32(*gain_db, *old_gain_db) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // ⚠ 值域**照抄现状**：只查有限性，**没有** dB 上下限（见枚举文档）。
                if !new_gain_db.is_finite() {
                    return Err(ModelError::NonFiniteValue {
                        field: "clip.audio.gain_db",
                        value: f64::from(*new_gain_db),
                    });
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                let ClipContent::Audio {
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &clip.content
                else {
                    return Err(ModelError::ClipContentKindMismatch { id: *clip_id });
                };
                if !same_f32(*stretch_ratio, *old_stretch_ratio)
                    || !same_f32(*pitch_shift_cents, *old_pitch_shift_cents)
                {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                // ⚠ 内容类型门必须**早于**陈旧载荷比较：MIDI 片段没有 `asset` 可读
                // ⇒ 报 `ClipContentKindMismatch`（⛔ 不 panic、⛔ 不静默）。
                let ClipContent::Audio { asset, .. } = &clip.content else {
                    return Err(ModelError::ClipContentKindMismatch { id: *clip_id });
                };
                // `AssetHash` 逐字节比较 ⇒ 陈旧载荷必被拒。
                if asset != old_asset {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // ⚠ 新资产必须已注册：交付总在同一提交里先 `SetAsset` 注册、
                // 再换引用（`Batch` 按序施加）；未注册 ⇒ 悬空引用，拒。
                if !doc.assets.contains_key(new_asset) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::RemoveClip { clip_id, .. } => {
                if !doc.clip_pool.contains_key(clip_id) {
                    return Err(ModelError::ClipNotFound { id: *clip_id });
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
                    return Err(ModelError::DuplicateEntityId { id: *node });
                }
                Ok(())
            }
            Self::RemoveRoutingNode { node } => {
                if !doc.routing_graph.nodes.contains(node) {
                    return Err(ModelError::RoutingNodeNotFound { id: *node });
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
                        return Err(ModelError::RoutingNodeNotFound { id: endpoint });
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
                    return Err(ModelError::DuplicateEntityId { id: edge.id });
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
                if current != previous_edge {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if !same_optional_f32(current.gain_db, *old_gain_db) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if let Some(gain_db) = new_gain_db
                    && !gain_db.is_finite()
                {
                    return Err(ModelError::NonFiniteValue {
                        field: "routing.edge.gain_db",
                        value: f64::from(*gain_db),
                    });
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
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: track.devices.len(),
                        len: track.devices.len(),
                    })?;
                // ⚠ `bool` 的比较是**值比较**（与 [`Op::SetTrackMute`] 同口径）⇒ 陈旧载荷必被拒。
                if track.devices[index].bypassed != *old_bypassed {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: track.devices.len(),
                        len: track.devices.len(),
                    })?;
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetTrackName`] /
                // [`Op::SetClipName`] 同一口径）⇒ 陈旧载荷必被拒。
                if track.devices[index].name != *old_name {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: track.devices.len(),
                        len: track.devices.len(),
                    })?;
                let device = &track.devices[index];
                // ⚠ `Option<PluginBinding>` 的相等是**逐字段**（含状态字节）的
                // ⇒ 陈旧载荷必被拒（同 SetDeviceName 的字符串逐字节口径）。
                if device.plugin != *old_binding {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    return Err(ModelError::DeviceSlotOutOfRange {
                        index: *slot_index,
                        len: track.devices.len(),
                    });
                }
                device.validate()?;
                if track
                    .devices
                    .iter()
                    .any(|existing| existing.id == device.id)
                {
                    return Err(ModelError::DuplicateEntityId { id: device.id });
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
                        .ok_or(ModelError::DeviceSlotOutOfRange {
                            index: *slot_index,
                            len: track.devices.len(),
                        })?;
                if current != previous_device {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                        return Err(ModelError::DeviceSlotOutOfRange { index, len });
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
                if !same_f32(current, *old_val) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if doc.track(track_id)?.color != *old_color {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            // 与 `SetTrackColor` **逐字同型**（同样是 `Option<T>` 的"逐字节 + 同态"比较）：
            // `None` 是一等状态（"这条轨不用采样器"）⇒ 陈旧载荷必被拒。
            Self::SetTrackSampler {
                track_id,
                old_sampler,
                ..
            } => {
                if doc.track(track_id)?.sampler != *old_sampler {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if doc.track(track_id)?.lane_chains != *old_lane_chains {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackPreset {
                track_id,
                old_preset,
                ..
            } => {
                if doc.track(track_id)?.preset.as_deref() != old_preset.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackName {
                track_id, old_name, ..
            } => {
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetAuthor`] 同一口径）
                // ⇒ 陈旧载荷必被拒。
                if doc.track(track_id)?.name != *old_name {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackMute {
                track_id, old_mute, ..
            } => {
                if doc.track(track_id)?.mute != *old_mute {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackSolo {
                track_id, old_solo, ..
            } => {
                if doc.track(track_id)?.solo != *old_solo {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackFolder {
                track_id,
                old_folder,
                new_folder,
            } => {
                if doc.track(track_id)?.folder_id != *old_folder {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
            Self::SetTrackSoloSafe {
                track_id,
                old_solo_safe,
                ..
            } => {
                if doc.track(track_id)?.solo_safe != *old_solo_safe {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if track.is_armed() != *old_armed {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if track.kind != TrackKind::Audio {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            // ⚠ `None` 解出 `false` 的比较 ⇒ 陈旧载荷必被拒；冻结不限轨道种类
            // （与 `SetTrackArmed` 仅限 Audio 不同），故这里不挡种类。
            Self::SetTrackFrozen {
                track_id,
                old_frozen,
                ..
            } => {
                if doc.track(track_id)?.is_frozen() != *old_frozen {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackDelay {
                track_id,
                old_delay_samples,
                new_delay_samples,
            } => {
                // ⚠ `None` 视作 0 的解出值比较 ⇒ 陈旧载荷必被拒。
                if doc.track(track_id)?.delay_samples.unwrap_or(0) != *old_delay_samples {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if !same_f64(
                    canonical_zero(doc.track(track_id)?.tune_offset_cents.unwrap_or(0.0)),
                    canonical_zero(*old_tune_cents),
                ) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if doc.track(track_id)?.invert_polarity.unwrap_or(false) != *old_invert {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTransportConfig { old_config, .. } => {
                if doc.transport != *old_config {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTempo { old_bpm, new_bpm } => {
                // ① 载荷自身必须是**有限且在区间内**的值（⛔ 不靠 apply 之后的
                //    `YebanProjectV1::validate` 兜底）。
                if !new_bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(new_bpm) {
                    return Err(ModelError::BpmOutOfRange { value: *new_bpm });
                }
                // ② 文档现值必须逐位等于 `old_bpm`（⛔ 不信调用方声明的旧状态）。
                if !same_f64(doc.bpm, *old_bpm) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if old_bpm.is_none() && new_bpm.is_none() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let current = doc.tempo_map.get(tick).copied();
                if !same_optional_f64(current, *old_bpm) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                if let Some(new_bpm) = new_bpm {
                    if !new_bpm.is_finite() {
                        return Err(ModelError::NonFiniteValue {
                            field: "tempo_map.bpm",
                            value: *new_bpm,
                        });
                    }
                    if !(MIN_BPM..=MAX_BPM).contains(new_bpm) {
                        return Err(ModelError::BpmOutOfRange { value: *new_bpm });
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
                let Some(current) = doc.assets.get(asset_hash) else {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                };
                if current != previous_asset {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetAsset {
                asset_hash,
                old_asset,
                new_asset,
            } => {
                // 身份一致性：键（`assets` 的键）必须等于载荷里的身份，与 `SetScene` 同型。
                if new_asset.hash != *asset_hash {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // 陈旧载荷必被拒：文档现值必须**逐字段**等于声明的 `old_asset`
                // （`None` = 本工程尚未声明过它）。
                if doc.assets.get(asset_hash) != old_asset.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetAuthor {
                old_author,
                new_author: _,
            } => {
                // ⚠ `String` 的相等是**逐字节**的（`str` 的 `PartialEq` 就是字节序比较）
                // ⇒ 与数值字段的逐位比较同一条口径：陈旧载荷必被拒。
                if doc.author != *old_author {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTitle {
                old_title,
                new_title: _,
            } => {
                // 与 `SetAuthor` 同一条口径：`String` 逐字节比较，陈旧标题必被拒。
                // ⚠ `title` 在契约与 `validate` 里都**没有**长度/非空约束 ⇒ 这里也⛔ 不发明。
                if doc.title != *old_title {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetDescription {
                old_description,
                new_description: _,
            } => {
                // 自由文本的相等是逐字节比较 ⇒ 陈旧载荷必被拒（与 `SetTitle` 同口径）。
                if doc.metadata.description != *old_description {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTags {
                old_tags,
                new_tags: _,
            } => {
                // 整表逐项比较（`Vec<String>` 的派生 `PartialEq`）⇒ 陈旧标签必被拒。
                if doc.metadata.tags != *old_tags {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if doc.lyrics != *old_lines {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if doc.time_signature != *old_time_signature {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if old_time_signature.is_none() && new_time_signature.is_none() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let current = doc.time_signature_map.get(tick).copied();
                if current != *old_time_signature {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if doc.key_signature != *old_key_signature {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetMacro {
                track_id,
                macro_index,
                old_val,
                new_val,
            } => {
                let current = read_macro(doc, track_id, *macro_index)?;
                if !same_f32(current, *old_val) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                validate_macro_value(*new_val)
            }
            Self::SetMacroMappings {
                track_id,
                macro_index,
                old_mappings,
                new_mappings,
            } => {
                let current = read_macro_parameter(doc, track_id, *macro_index)?;
                if current.mappings != *old_mappings {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if new_point.id != *point_id {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // T-FIX-948：与 MCP 写入层同一口径 —— 目标必须先对账。否则本 op 会
                // 在"音轨存在但设备槽/参数/宏/路由边/CC 控制器不存在"时写出
                // 一条谁都不该读到的幽灵泳道：`automation_value_at` 随后报目标错误，
                // 而按轨遍历的界面仍会画出它。
                target.validate_against(doc)?;
                new_point.validate()?;
                let current = read_automation_point(doc, target, point_id)?;
                if current != old_point.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::RemoveAutomationPoint {
                target,
                point_id,
                previous_point,
            } => {
                let current = read_automation_point(doc, target, point_id)?
                    .ok_or(ModelError::AutomationPointNotFound { id: *point_id })?;
                if current != previous_point {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => {
                if new_lane.target != *target {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                // 与"隐式泳道"逐位不可区分的泳道**不允许被显式写入**：
                // 它的存亡由采样点决定（`SetAutomationPoint` 自动建、`RemoveAutomationPoint`
                // 自动回收），一旦允许显式创建，撤销就无法判定它该不该存在
                // （实测：该泳道被点填满又清空后会被自动回收，于是它的逆操作
                //  `RemoveAutomationLane` 找不到泳道而失败）。
                if new_lane.is_implicit() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                doc.track(&target.track_id())?;
                new_lane.validate()?;
                if doc.automation_lane(target) != old_lane.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::RemoveAutomationLane {
                target,
                previous_lane,
            } => {
                doc.track(&target.track_id())?;
                if previous_lane.is_implicit() {
                    // 同上的镜像：隐式形状的泳道不由本变体负责（它压根不该被持久化）。
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                let current = doc
                    .automation_lane(target)
                    .ok_or(ModelError::OpStateMismatch { op: self.name() })?;
                if current != previous_lane {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetSection {
                section_id,
                old_section,
                new_section,
            } => {
                if new_section.id != *section_id {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                new_section.validate()?;
                if doc.sections.get(section_id) != old_section.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if current != previous_section {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => {
                if new_scene.id != *scene_id {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                new_scene.validate()?;
                if doc.scenes.get(scene_id) != old_scene.as_ref() {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                if current != previous_scene {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            // 批量的前置条件刻意是"真空真"：原子性由 `commit` 在克隆体上
            // 整体模拟成功后一次性提交来保证（见 `Op::commit`），
            // 在这里重复模拟只会让每次 `apply` 多做一次全文档克隆。
            Self::AddPlaybackMarker { marker } => {
                if doc.markers.iter().any(|m| m.id == marker.id) {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::DeletePlaybackMarker { marker } => {
                let Some(current) = doc.markers.iter().find(|m| m.id == marker.id) else {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                };
                if current.tick != marker.tick || current.label != marker.label {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::RenamePlaybackMarker { id, old_label, .. } => {
                // ⚠ **按身份找、不按下标**（`markers` 是 `Vec`，增删会移位下标）。
                // ⚠ `String` 的相等是**逐字节**的（与 [`Op::SetTrackName`] /
                // [`Op::SetClipName`] / [`Op::SetDeviceName`] 同一口径）⇒ 陈旧载荷必被拒。
                // ⚠ `label` 可空（`PlaybackMarker::label` 注释"用户可见名称（可空）"）
                // ⇒ 空 `new_label` 在 Op 层合法，空草稿由 UI/宿主挡，不在这里拒。
                let Some(current) = doc.markers.iter().find(|m| m.id == *id) else {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                };
                if current.label != *old_label {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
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
                    .ok_or(ModelError::OpStateMismatch { op: self.name() })?,
                delta_pitch: delta_pitch
                    .checked_neg()
                    .ok_or(ModelError::OpStateMismatch { op: self.name() })?,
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                // 前置条件已经做过同一道内容类型门；apply 也**必*要**自己做一遍
                // （⛔ 不 assume 调用方一定先跑 precondition —— `apply` 是公开面）。
                let ClipContent::Audio { gain_db, .. } = &mut clip.content else {
                    return Err(ModelError::ClipContentKindMismatch { id: *clip_id });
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                let ClipContent::Audio {
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &mut clip.content
                else {
                    return Err(ModelError::ClipContentKindMismatch { id: *clip_id });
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
                    .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
                // 前置条件已经做过同一道内容类型门；apply 也**必*要**自己做一遍
                // （⛔ 不 assume 调用方一定先跑 precondition —— `apply` 是公开面）。
                let ClipContent::Audio { asset, .. } = &mut clip.content else {
                    return Err(ModelError::ClipContentKindMismatch { id: *clip_id });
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
                    .ok_or(ModelError::ClipPlacementNotFound { id: *placement_id })?;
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
                    Err(ModelError::DuplicateEntityId { id: edge.id })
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
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: track.devices.len(),
                        len: track.devices.len(),
                    })?;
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
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: track.devices.len(),
                        len: track.devices.len(),
                    })?;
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
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: track.devices.len(),
                        len: track.devices.len(),
                    })?;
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
                let Some(marker) = doc.markers.iter_mut().find(|m| m.id == *id) else {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                };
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
            let device = track
                .devices
                .get(slot_index)
                .ok_or(ModelError::DeviceSlotOutOfRange {
                    index: slot_index,
                    len: track.devices.len(),
                })?;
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
            let device =
                track
                    .devices
                    .get_mut(slot_index)
                    .ok_or(ModelError::DeviceSlotOutOfRange {
                        index: slot_index,
                        len: slot_count,
                    })?;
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
        return Err(ModelError::NonFiniteValue {
            field: "param.value",
            value: f64::from(value),
        });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::splitmix64;
    use crate::project::CompRegion;
    use crate::project::{
        ClipContent, ClipPoolEntry, LaunchQuantization, LoopConfig, MediaKind, ProjectAudioConfig,
        RoutingKind, TrackKind,
    };
    use proptest::prelude::*;
    use std::collections::BTreeMap;
    use std::str::FromStr;

    /// 本机默认的操作序列长度（CI 上自动提到 [`CI_SEQUENCE_STEPS`]）。
    const LOCAL_SEQUENCE_STEPS: usize = 256;

    /// CI 上的操作序列长度（`MUST-GATE-010` 要求 10,000 步）。
    const CI_SEQUENCE_STEPS: usize = 10_000;

    /// 构造确定性的规范 ULID 文本。
    fn fixture_id(index: u128) -> EntityId {
        EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
    }

    /// 操作序列长度：`YEBAN_PROPTEST_CASES` > `CI` > 本机默认。
    fn sequence_steps() -> usize {
        if let Ok(raw) = std::env::var("YEBAN_PROPTEST_CASES")
            && let Ok(parsed) = raw.parse::<usize>()
            && parsed > 0
        {
            return parsed;
        }
        if std::env::var_os("CI").is_some() {
            CI_SEQUENCE_STEPS
        } else {
            LOCAL_SEQUENCE_STEPS
        }
    }

    /// 固定夹具用的身份常量。
    struct Fixture {
        master: EntityId,
        lead: EntityId,
        bass: EntityId,
        clip: EntityId,
        audio_clip: EntityId,
        note: EntityId,
        edge: EntityId,
        device: EntityId,
        /// T-FIX-1134：master 轨上一台 `ExternalEffect` 设备，供 `SetPluginBinding` 判据用。
        ext_device: EntityId,
        placement: EntityId,
        section: EntityId,
        scene: EntityId,
    }

    fn fixture() -> Fixture {
        Fixture {
            master: fixture_id(1),
            lead: fixture_id(2),
            bass: fixture_id(3),
            clip: fixture_id(10),
            audio_clip: fixture_id(11),
            note: fixture_id(20),
            edge: fixture_id(30),
            device: fixture_id(40),
            ext_device: fixture_id(43),
            placement: fixture_id(50),
            section: fixture_id(60),
            scene: fixture_id(70),
        }
    }

    fn empty_midi_clip(id: EntityId) -> ClipPoolEntry {
        ClipPoolEntry {
            id,
            name: "Clip".to_owned(),
            content: ClipContent::default(),
        }
    }

    /// ops 夹具里那条音量泳道的**完整形状**。
    ///
    /// `showcase_ops()` 的 `RemoveAutomationLane` 必须携带与它逐位相同的撤销载荷，
    /// 因此这里只留一份定义（两份必然漂移）。
    fn fixture_volume_lane(lead_id: EntityId) -> AutomationLane {
        let target = AutomationTarget::TrackVolume { track_id: lead_id };
        AutomationLane {
            target,
            points: BTreeMap::from([(
                fixture_id(80),
                AutomationPoint {
                    id: fixture_id(80),
                    tick: 0,
                    value: -6.0,
                    curve: crate::music::CurveType::Linear,
                },
            )]),
            ..AutomationLane::implicit(target)
        }
    }

    /// 一份"五脏俱全"但体积很小的文档，供属性测试与逐变体测试使用。
    /// 夹具音频片段引用的资产身份（内容寻址键）。
    fn kick_asset() -> crate::ids::AssetHash {
        crate::ids::AssetHash::of_bytes(b"kick")
    }

    /// 夹具里第二份资产：`SetClipAsset` 的 showcase 实例的目标。
    ///
    /// 必须是已登记的资产 —— `SetClipAsset` 的前置条件要求新资产已在
    /// `doc.assets` 里（交付时先 `SetAsset` 登记再换引用；同批 `Batch` 内
    /// 顺序施加）。showcase 的每条 op 都要在**全新**夹具文档上第一遍成功，
    /// 因此目标资产只能住在夹具里（`set_asset_is_reversible…` 的计数前提
    /// 同步从"原有 1 条"改成"原有 2 条"）。
    fn kick_corrected_asset() -> crate::ids::AssetHash {
        crate::ids::AssetHash::of_bytes(b"kick-corrected")
    }

    /// ⭐ T-FIX-711：bass 夹具设备的唯一定义（fixture_document 与 showcase 共用）。
    fn fixture_bass_devices() -> Vec<DeviceDefinition> {
        vec![
            DeviceDefinition {
                id: fixture_id(41),
                name: "Bass EQ".to_owned(),
                ..DeviceDefinition::default()
            },
            DeviceDefinition {
                id: fixture_id(42),
                name: "Bass Comp".to_owned(),
                ..DeviceDefinition::default()
            },
        ]
    }

    fn fixture_document() -> YebanProjectV1 {
        let f = fixture();
        let mut lead = TrackV3 {
            id: f.lead,
            name: "Lead".to_owned(),
            kind: TrackKind::Midi,
            volume_db: -3.0,
            pan: -0.25,
            ..TrackV3::default()
        };
        lead.devices.push(DeviceDefinition {
            id: f.device,
            name: "PolySynth".to_owned(),
            params: vec![
                crate::project::ParameterValue {
                    name: "cutoff".to_owned(),
                    value: 1200.0,
                    unit: Some("Hz".to_owned()),
                },
                crate::project::ParameterValue {
                    name: "reso".to_owned(),
                    value: 0.3,
                    unit: None,
                },
            ],
            ..DeviceDefinition::default()
        });
        lead.macros.push(crate::project::MacroParameter {
            name: "Brightness".to_owned(),
            value: 0.5,
            ..crate::project::MacroParameter::default()
        });
        lead.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id: f.lead },
            fixture_volume_lane(f.lead),
        );
        lead.clips.insert(
            f.placement,
            ClipPlacement {
                id: f.placement,
                clip_id: f.clip,
                start_tick: 0,
                duration_ticks: 3840,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

        let mut clip = empty_midi_clip(f.clip);
        if let Some(notes) = clip.content.notes_mut() {
            notes.insert(f.note, MidiNote::new(f.note, 0, 60, 480));
            let second = fixture_id(21);
            notes.insert(second, MidiNote::new(second, 960, 64, 480));
        }

        let audio_clip = ClipPoolEntry {
            id: f.audio_clip,
            name: "Kick".to_owned(),
            content: ClipContent::Audio {
                asset: crate::ids::AssetHash::of_bytes(b"kick"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        };
        // 专用音频摆放：`SetClipPlacementSourceStart` 的 showcase 需要在**全新夹具**
        // 单步施加就能找到音频摆放（逐变体判据每步后立刻求逆，⛔ 依赖脚本前一步）。
        // 用新片段身份 ⇒ `RemoveClip` 仍能删 `f.audio_clip`（它保持未被摆放）。
        let trim_audio_clip = ClipPoolEntry {
            id: fixture_id(509),
            name: "Trim Kick".to_owned(),
            content: ClipContent::Audio {
                asset: crate::ids::AssetHash::of_bytes(b"trim-kick"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        };

        // T-FIX-2003634：两段相邻的空 MIDI 摆放，专供 `MergeClipPlacements` 的
        // showcase 在**全新夹具**上单步应用/求逆（⛔ 不能靠脚本里先 AddClip 再 Merge：
        // 逐变体判据会在每一步后立刻撤销，先加的池条目活不到下一步）。
        let merge_left_clip = empty_midi_clip(fixture_id(601));
        let merge_right_clip = empty_midi_clip(fixture_id(602));
        lead.clips.insert(
            fixture_id(603),
            ClipPlacement {
                id: fixture_id(603),
                clip_id: fixture_id(601),
                start_tick: 3840,
                duration_ticks: 480,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        lead.clips.insert(
            fixture_id(604),
            ClipPlacement {
                id: fixture_id(604),
                clip_id: fixture_id(602),
                start_tick: 4320,
                duration_ticks: 480,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

        let mut project = YebanProjectV1 {
            audio_config: ProjectAudioConfig::default(),
            id: fixture_id(999),
            title: "Ops Fixture".to_owned(),
            tracks: BTreeMap::from([
                (
                    f.master,
                    TrackV3 {
                        id: f.master,
                        name: "Master".to_owned(),
                        kind: TrackKind::Master,
                        // T-FIX-1134：master 轨上一台 ExternalEffect，供 SetPluginBinding
                        // 的 showcase/往返判据用（validate 只允许外部设备带 plugin）。
                        // 放这里不动 lead 的设备下标（indexed_targets 判据用 lead[1]）、
                        // 也不动 bass 的 2 台设备（MoveDevice 判据钉住 [EQ, COMP]）。
                        devices: vec![DeviceDefinition {
                            id: f.ext_device,
                            name: "External FX".to_owned(),
                            kind: crate::project::DeviceKind::ExternalEffect,
                            ..DeviceDefinition::default()
                        }],
                        ..TrackV3::default()
                    },
                ),
                (f.lead, lead),
                (
                    f.bass,
                    TrackV3 {
                        id: f.bass,
                        name: "Bass".to_owned(),
                        kind: TrackKind::Audio,
                        // ⭐ T-FIX-711：夹具里的 bass 链有两台设备，使 MoveDevice 的
                        // showcase 实例能在**全新**文档上单独施加（逐变体判据的前提）。
                        devices: fixture_bass_devices(),
                        ..TrackV3::default()
                    },
                ),
            ]),
            master_bus_track_id: f.master,
            // ⚠ 夹具的音频片段引用了 `b"kick"` 这份资产 ⇒ 它的**索引项**必须存在，
            // 否则 `RemoveAsset` 的代表实例没有可删的对象（也让夹具更接近真实文档）。
            assets: BTreeMap::from([
                (
                    kick_asset(),
                    AssetMetadata {
                        hash: kick_asset(),
                        original_path: "samples/kick.wav".to_owned(),
                        byte_len: 1_024,
                        media_kind: MediaKind::Audio,
                        license: "CC0-1.0".to_owned(),

                        frames: None,
                        sample_rate: None,
                    },
                ),
                (
                    kick_corrected_asset(),
                    AssetMetadata {
                        hash: kick_corrected_asset(),
                        original_path: "samples/kick-corrected.wav".to_owned(),
                        byte_len: 1_024,
                        media_kind: MediaKind::Audio,
                        license: "CC0-1.0".to_owned(),

                        frames: None,
                        sample_rate: None,
                    },
                ),
            ]),
            routing_graph: crate::project::RoutingGraph {
                nodes: vec![f.master, f.lead, f.bass],
                edges: BTreeMap::from([(
                    f.edge,
                    RoutingEdge {
                        id: f.edge,
                        source_node: f.lead,
                        destination_node: f.master,
                        kind: RoutingKind::TrackToBus,
                        gain_db: None,
                        source_lane: None,
                        dest_lane: None,
                    },
                )]),
            },
            sections: BTreeMap::from([(
                f.section,
                SectionV3 {
                    id: f.section,
                    name: "Intro".to_owned(),
                    start_tick: 0,
                    end_tick: 3840,
                    color: None,
                },
            )]),
            scenes: BTreeMap::from([(
                f.scene,
                SceneV3 {
                    id: f.scene,
                    name: "Scene 1".to_owned(),
                    tempo: None,
                    color: None,
                    slots: Default::default(),
                },
            )]),
            clip_pool: BTreeMap::from([
                (f.clip, clip),
                (f.audio_clip, audio_clip),
                (fixture_id(509), trim_audio_clip),
                (fixture_id(601), merge_left_clip),
                (fixture_id(602), merge_right_clip),
            ]),
            ..YebanProjectV1::default()
        };
        // 主总线不参与 `display_track_ids`，也不被 `RemoveTrack` showcase 盯上 ⇒
        // 在这里放一条音频摆放不会移动任何既有轨的 index / `previous_track`。
        project
            .tracks
            .get_mut(&f.master)
            .expect("master 轨存在")
            .clips
            .insert(
                fixture_id(508),
                ClipPlacement {
                    id: fixture_id(508),
                    clip_id: fixture_id(509),
                    start_tick: 1920,
                    duration_ticks: 960,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
        // 一条常驻标记点：让 `DeletePlaybackMarker` 在标准夹具上单步可达。
        project.markers.push(PlaybackMarker {
            id: fixture_id(600),
            tick: 960,
            label: "fixture".to_owned(),
        });
        project.validate().expect("夹具文档必须合法");
        project
    }

    /// 覆盖**每一个**变体的操作脚本（含 `Batch`）。
    ///
    /// 每个操作都针对同一个初始文档构造，测试逐个"应用 → 求逆 → 撤销"，
    /// 因此脚本可以一次性生成。
    fn showcase_ops() -> Vec<Op> {
        let f = fixture();
        let fresh_note = fixture_id(500);
        let fresh_track = fixture_id(501);
        let fresh_placement = fixture_id(502);
        let fresh_edge = fixture_id(503);
        let fresh_device = fixture_id(504);
        let fresh_point = fixture_id(505);
        let fresh_section = fixture_id(506);
        let fresh_scene = fixture_id(507);

        let new_placement = ClipPlacement {
            id: fresh_placement,
            clip_id: f.audio_clip,
            start_tick: 1920,
            duration_ticks: 960,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        };
        let new_edge = RoutingEdge {
            id: fresh_edge,
            source_node: f.bass,
            destination_node: f.master,
            kind: RoutingKind::TrackToBus,
            gain_db: Some(-6.0),
            source_lane: None,
            dest_lane: None,
        };
        let new_device = DeviceDefinition {
            id: fresh_device,
            name: "Insert".to_owned(),
            ..DeviceDefinition::default()
        };
        let new_point = AutomationPoint {
            id: fresh_point,
            tick: 1920,
            value: 0.0,
            curve: crate::music::CurveType::Linear,
        };
        let new_section = SectionV3 {
            id: fresh_section,
            name: "Drop".to_owned(),
            start_tick: 3840,
            end_tick: 7680,
            color: None,
        };
        let new_scene = SceneV3 {
            id: fresh_scene,
            name: "Scene 2".to_owned(),
            tempo: Some(140.0),
            color: None,
            slots: Default::default(),
        };
        let target_volume = AutomationTarget::TrackVolume { track_id: f.lead };
        let target_pan = AutomationTarget::TrackPan { track_id: f.lead };
        let target_param = AutomationTarget::DeviceParam {
            track_id: f.lead,
            slot_index: 0,
            param_index: 0,
        };
        // 新建一条**显式**泳道（带写模式与取值域 ⇒ 与隐式泳道可区分）。
        let new_lane = AutomationLane {
            target: target_pan,
            read_enabled: true,
            write_mode: crate::project::AutomationWriteMode::Touch,
            domain: Some(
                crate::project::AutomationValueDomain::new(-24.0, 6.0).expect("常量端点必然有限"),
            ),
            ..AutomationLane::implicit(target_pan)
        };

        vec![
            Op::AddNote {
                track_id: f.lead,
                clip_id: f.clip,
                note: MidiNote::new(fresh_note, 480, 67, 240),
            },
            Op::DeleteNote {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                previous_note: MidiNote::new(f.note, 0, 60, 480),
            },
            Op::MoveNote {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                delta_tick: 240,
                delta_pitch: 2,
            },
            Op::ModifyNoteVelocity {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_vel: 100,
                new_vel: 64,
            },
            // 音符时间位置：**此前只能"删 + 加"** —— `MoveNote` 只平移起点、
            // 时值没有任何字段级通路。0/480 ⇒ 240/960（后移 240 tick、拉长到两倍）。
            Op::SetNoteTiming {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_start_tick: 0,
                old_duration_ticks: 480,
                new_start_tick: 240,
                new_duration_ticks: 960,
            },
            // 三个表现力字段：**建音符时能收、之后改不了**（`AddNote` 是唯一入口）。
            // 目标仍是 `f.note` —— 上面那条 `SetNoteTiming` 只改起点/时值，⛔ 不碰这三个
            // 字段 ⇒ 旧值仍是 `None`；`None` 是一等状态，逆操作要能把它还原回去。
            Op::SetNoteExpression {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_probability: None,
                old_ratchet: None,
                old_micro_timing_ticks: None,
                new_probability: Some(0.75),
                new_ratchet: Some(3),
                new_micro_timing_ticks: Some(-17),
            },
            // 音高形状：**建音符时能收、之后改不了**（`pitchBendCurve` / `slide` 只在
            // `AddNote` 的载荷里）。目标仍是 `f.note` —— 上面两条只改时间/表现力字段，
            // ⛔ 不碰弯音/滑音 ⇒ 旧值仍是空曲线 / `None`（逆操作要能把它还原回去）。
            Op::SetNotePitchShape {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_bend: Vec::new(),
                old_slide: None,
                new_bend: vec![(0, 0), (240, 200)],
                new_slide: Some(SlideConfig {
                    duration_ticks: 240,
                    target_pitch: 72,
                    curve: crate::music::CurveType::SCurve,
                }),
            },
            // 单点弯音（ADR-0019）：上面那条刚写了 `(0, 0)` 与 `(240, 200)`，
            // 这里在空着的 tick 480 **插入**一个点（`old_cents: None`）⇒ 前置条件
            // 成立；逆操作把 `old/new` 对调 ⇒ 删掉同一个点。第二遍重放会被
            // "该 tick 已经有点"拒绝 ⇒ 归入值变换（幂等）。
            Op::SetNotePitchBendPoint {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                tick: 480,
                old_cents: None,
                new_cents: Some(-100),
            },
            Op::AddClipPlacement {
                track_id: f.bass,
                placement: new_placement,
            },
            // 摆放静音切换：**此前创建之后改不了**（`MoveClipPlacement` 只写 `start_tick`）。
            // ⚠ 必须放在下面那条 `RemoveClipPlacement` **之前** —— 那条会把 `f.placement`
            // 从 lead 轨取走，而本变体的前置条件要求摆放**还在**。
            Op::SetClipPlacementMuted {
                track_id: f.lead,
                placement_id: f.placement,
                old_muted: false,
                new_muted: true,
            },
            // 摆放循环（`#336`）：**此前创建之后改不了**（`loop_config` 只在 `add` 载荷里）。
            // ⚠ 同样必须在 `RemoveClipPlacement` **之前**（它要求摆放还在），且旧值必须
            // 等于夹具现值（缺省关闭 0..0）。
            Op::SetClipPlacementLoop {
                track_id: f.lead,
                placement_id: f.placement,
                old_loop_config: LoopConfig::default(),
                new_loop_config: LoopConfig {
                    enabled: true,
                    start_tick: 0,
                    end_tick: 1920,
                },
            },
            // 摆放长度：**此前创建之后改不了**（`MoveClipPlacement` 只写 `start_tick`）。
            // ⚠ 同样必须放在下面那条 `RemoveClipPlacement` **之前**（⭐ 它会把 `f.placement`
            // 取走、⭐ 而本变体的前置条件要求摆放还在）。⭐ 3840 ⇒ 1920 = 修剪一半。
            Op::SetClipPlacementDuration {
                track_id: f.lead,
                placement_id: f.placement,
                old_duration_ticks: 3840,
                new_duration_ticks: 1920,
            },
            // 摆放淡值：**此前创建之后改不了**（`SetClipPlacementDuration` 只写长度）。
            // ⚠ 必须放在 `SetClipPlacementDuration` **之后**（那时长度已是 1920）与
            // `RemoveClipPlacement` **之前**；淡值 `None → 480/480`，和 960 ≤ 1920 合法。
            Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(480),
                new_fade_out_ticks: Some(480),
            },
            // 多 take 组（T-FIX-637）：在夹具那条摆放上挂一组（单 take + 一段 comp）。
            // 夹具摆放原本指向 MIDI 片段；op 把 clip_id 同步成音频 take
            // ⇒ 差分同时看见 take_groups 与 tracks 两个根键。
            Op::SetClipTakes {
                track_id: f.lead,
                placement_id: f.placement,
                old_clip_id: f.clip,
                new_clip_id: f.audio_clip,
                old_group: None,
                new_group: Some(TakeGroup {
                    id: f.placement,
                    takes: vec![f.audio_clip],
                    active_take: 0,
                    comp_regions: vec![CompRegion {
                        start_tick: 0,
                        end_tick: 480,
                        take: 0,
                    }],
                }),
            },
            Op::SetClipPlacementOffset {
                track_id: f.lead,
                placement_id: f.placement,
                old_offset_samples: 0,
                // 48 kHz 下 1 ms。
                new_offset_samples: 48,
            },
            // 音频素材内起点（左裁剪）：夹具的 `source_start_samples` 是 `None`
            // （素材第 0 帧）⇒ 旧值成立，新值给 1 ms。
            Op::SetClipPlacementSourceStart {
                track_id: f.master,
                placement_id: fixture_id(508),
                old_source_start_samples: None,
                new_source_start_samples: Some(48),
            },
            Op::RemoveClipPlacement {
                track_id: f.lead,
                placement_id: f.placement,
                previous_placement: ClipPlacement {
                    id: f.placement,
                    clip_id: f.clip,
                    start_tick: 0,
                    duration_ticks: 3840,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            },
            Op::MoveClipPlacement {
                track_id: f.lead,
                placement_id: f.placement,
                old_start_tick: 0,
                new_start_tick: 960,
            },
            // 换轨（T-FIX-209）：同一条摆放从 lead 轨搬到 bass 轨，起点 0 ⇒ 960。
            Op::MoveClipPlacementToTrack {
                from_track: f.lead,
                to_track: f.bass,
                placement_id: f.placement,
                old_start_tick: 0,
                new_start_tick: 960,
            },
            Op::AddTrack {
                track: TrackV3 {
                    id: fresh_track,
                    name: "Pad".to_owned(),
                    ..TrackV3::default()
                },
                index: None,
            },
            Op::RemoveTrack {
                track_id: f.bass,
                previous_track: TrackV3 {
                    id: f.bass,
                    name: "Bass".to_owned(),
                    kind: TrackKind::Audio,
                    devices: fixture_bass_devices(),
                    ..TrackV3::default()
                },
                previous_index: Some(1),
                previous_routing_node: true,
                previous_routing_edges: Vec::new(),
            },
            // 显示顺序：lead（`0`）→ bass（`1`）；把 lead 移到 `1` 处 ⇒ [bass, lead]。
            Op::MoveTrack {
                track_id: f.lead,
                old_index: 0,
                new_index: 1,
            },
            Op::AddClip {
                clip: empty_midi_clip(fresh_placement),
            },
            Op::RemoveClip {
                clip_id: f.audio_clip,
                // 必须是夹具文档里**真实存在**的那一条(名字/内容/资产哈希都要对得上),
                // 否则"应用后取逆"还原不出原文档 —— 这正是 `every_variant_applies_and_inverts_exactly` 抓到的。
                previous_clip: ClipPoolEntry {
                    id: f.audio_clip,
                    name: "Kick".to_owned(),
                    content: ClipContent::Audio {
                        asset: crate::ids::AssetHash::of_bytes(b"kick"),
                        gain_db: 0.0,
                        stretch_ratio: 1.0,
                        pitch_shift_cents: 0.0,
                    },
                },
            },
            Op::AddPlaybackMarker {
                marker: PlaybackMarker {
                    id: fixture_id(601),
                    tick: 2880,
                    label: "New marker".to_owned(),
                },
            },
            Op::DeletePlaybackMarker {
                marker: PlaybackMarker {
                    id: fixture_id(600),
                    tick: 960,
                    label: "fixture".to_owned(),
                },
            },
            Op::RenamePlaybackMarker {
                id: fixture_id(600),
                old_label: "fixture".to_owned(),
                new_label: "Renamed marker".to_owned(),
            },
            Op::AddRoutingNode {
                node: fresh_placement,
            },
            Op::RemoveRoutingNode {
                // `f.bass` 在夹具的 `routing_graph.nodes` 里, 且**没有任何边引用它**
                // (唯一的边是 lead → master) —— 这正是 `RemoveRoutingNode` 的前置条件。
                node: f.bass,
            },
            Op::ConnectRouting { edge: new_edge },
            Op::DisconnectRouting {
                edge_id: f.edge,
                previous_edge: RoutingEdge {
                    id: f.edge,
                    source_node: f.lead,
                    destination_node: f.master,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            },
            Op::SetRoutingGain {
                edge_id: f.edge,
                old_gain_db: None,
                new_gain_db: Some(-3.0),
            },
            Op::InsertDevice {
                track_id: f.bass,
                slot_index: 0,
                device: new_device.clone(),
            },
            Op::MoveDevice {
                track_id: f.bass,
                from_slot: 0,
                to_slot: 1,
            },
            Op::RemoveDevice {
                track_id: f.lead,
                slot_index: 0,
                previous_device: DeviceDefinition {
                    id: f.device,
                    name: "PolySynth".to_owned(),
                    params: vec![
                        crate::project::ParameterValue {
                            name: "cutoff".to_owned(),
                            value: 1200.0,
                            unit: Some("Hz".to_owned()),
                        },
                        crate::project::ParameterValue {
                            name: "reso".to_owned(),
                            value: 0.3,
                            unit: None,
                        },
                    ],
                    ..DeviceDefinition::default()
                },
            },
            Op::SetParam {
                target: target_volume,
                old_val: -3.0,
                new_val: -9.0,
            },
            Op::SetParam {
                target: target_param,
                old_val: 1200.0,
                new_val: 2400.0,
            },
            // 夹具的每条轨道 `mute` / `solo` 都是 `false`（`TrackV3::default`）⇒
            // 这两条的前置条件在 `fixture_document()` 上成立。
            Op::SetTrackMute {
                track_id: f.lead,
                old_mute: false,
                new_mute: true,
            },
            Op::SetTrackSolo {
                track_id: f.bass,
                old_solo: false,
                new_solo: true,
            },
            // T-FIX-2005645：独奏安全与 solo 独立；夹具起点 false。
            Op::SetTrackSoloSafe {
                track_id: f.lead,
                old_solo_safe: false,
                new_solo_safe: true,
            },
            // 夹具的 bass 是**音频轨**且 `armed = None`（解出 false）⇒ 前置条件成立
            // （`SetTrackArmed` 只接受 `TrackKind::Audio`）。
            Op::SetTrackArmed {
                track_id: f.bass,
                old_armed: false,
                new_armed: true,
            },
            // 夹具的 lead 轨 `frozen = None`（解出 false）⇒ 前置条件成立
            // （`SetTrackFrozen` 不限轨道种类）。
            Op::SetTrackFrozen {
                track_id: f.lead,
                old_frozen: false,
                new_frozen: true,
            },
            // Fixture tracks are roots (folder_id None), so moving bass under
            // lead satisfies the precondition and creates no cycle.
            Op::SetTrackFolder {
                track_id: f.bass,
                old_folder: None,
                new_folder: Some(f.lead),
            },
            Op::SetTrackDelay {
                track_id: f.lead,
                old_delay_samples: 0,
                // 48 kHz 下 5 ms。
                new_delay_samples: 240,
            },
            Op::SetTrackTune {
                track_id: f.lead,
                old_tune_cents: 0.0,
                // ixox 长笛库全键区约 −100 音分的系统性偏差（第四份报告 B1）。
                new_tune_cents: -100.0,
            },
            Op::SetTrackPolarity {
                track_id: f.lead,
                old_invert: false,
                new_invert: true,
            },
            // 走带配置：夹具的 `transport` 是 `TransportConfig::default()`
            // （`metronome_enabled=false` / `count_in_bars=0` / `Bar`）⇒ `old_config`
            // 取默认值，前置条件在 `fixture_document()` 上成立。
            Op::SetTransportConfig {
                old_config: TransportConfig::default(),
                new_config: TransportConfig {
                    metronome_enabled: true,
                    metronome_volume: 55,
                    count_in_bars: 2,
                    launch_quantization: LaunchQuantization::TwoBars,
                    punch_in_tick: None,
                    punch_out_tick: None,
                    cycle_start_tick: None,
                    cycle_end_tick: None,
                    playhead_ticks: None,
                },
            },
            // 速度：夹具的 `bpm` 是 `DEFAULT_BPM`（`YebanProjectV1::default()`）⇒
            // `old_bpm` 取它，前置条件在 `fixture_document()` 上成立。
            Op::SetTempo {
                old_bpm: crate::project::DEFAULT_BPM,
                new_bpm: 140.0,
            },
            Op::SetTempoPoint {
                tick: 960,
                old_bpm: None,
                new_bpm: Some(135.0),
            },
            // 署名：夹具的 `author` 是空串（`YebanProjectV1::default()`）⇒ 前置条件成立。
            Op::SetAuthor {
                old_author: String::new(),
                new_author: "Yeban Author".to_owned(),
            },
            // 标题：夹具的 `title` 是 `"Ops Fixture"`（见 `fixture_document`）⇒ 前置条件成立。
            // ⭐ 本变体补的是「建得出、改不了」的那**最后一个**顶层文档字段（`title`）。
            Op::SetTitle {
                old_title: "Ops Fixture".to_owned(),
                new_title: "夜半 · Yeban".to_owned(),
            },
            // 歌词：夹具的 `lyrics` 是缺省空表（`YebanProjectV1::default()`）⇒
            // `old_lines` 取空表，前置条件成立；新表过 `validate_lyrics`。
            Op::SetLyrics {
                old_lines: Vec::new(),
                new_lines: vec![crate::lyrics::LyricLine {
                    start_tick: 0,
                    text: "第一行".to_owned(),
                }],
            },
            // 拍号：夹具的 `time_signature` 是 `YebanProjectV1::default()`（4/4）⇒
            // 前置条件成立。⭐ 本变体补的是「建得出、改不了」的顶层字段（创建之后
            // 唯一的写点只有 `yeban_open_project` 的 `timeSignature` 实参）。
            Op::SetTimeSignature {
                old_time_signature: TimeSignature::default(),
                new_time_signature: TimeSignature {
                    numerator: 6,
                    denominator: 8,
                },
            },
            Op::SetTimeSignaturePoint {
                tick: 960,
                old_time_signature: None,
                new_time_signature: Some(TimeSignature {
                    numerator: 3,
                    denominator: 4,
                }),
            },
            // 调号：夹具的 `key_signature` 缺省为 `None` ⇒ 前置条件成立。
            Op::SetKeySignature {
                old_key_signature: None,
                new_key_signature: Some(KeySignature {
                    sharps_flats: 2,
                    is_minor: false,
                }),
            },
            // 改名：**唯一的名字通路**（此前只能删轨重建 ⇒ 换 `EntityId`）。
            // 音轨色标：**此前只能在建轨时给**（`AddTrack` 的载荷）⇒ 改色只能删轨重建。
            // ⚠ `old_color: None` 对应夹具的 `TrackV3::default()`（⭐ `color` 默认 `None`
            // ＝"不设色，投影时回退品牌分支 `#2C3A63`"，⭐ 是一等状态）；⭐ `new_color: Some(…)` 用#RRGGBB 形态。
            Op::SetTrackColor {
                track_id: f.lead,
                old_color: None,
                new_color: Some("#22AA88".to_owned()),
            },
            // 采样器绑定：**此前只能在建轨时给**（`AddTrack` 的载荷）⇒ 换 SFZ 只能删轨重建。
            // ⚠ `old_sampler: None` 对应夹具的 `TrackV3::default()`（⭐ `sampler` 默认 `None`
            // ＝"这条轨不用采样器"，⭐ 是一等状态）；⭐ 新值只是一个**路径字符串**，
            // ⛔ 不带任何已解析乐器（模型的持久化 AST 里不放运行时对象）。
            Op::SetTrackSampler {
                track_id: f.lead,
                old_sampler: None,
                new_sampler: Some(SamplerBinding {
                    note_octave_override: None,
                    path: "instruments/lead.sfz".to_owned(),
                }),
            },
            // 逐件链组：整表替换。`old_lane_chains: Vec::new()` 对应夹具的
            // `TrackV3::default()`（空表 = 无逐件链，是一等状态）；新值一组
            // 帽键（闭镲 42 / 脚踏 44 / 开镲 46 同一 choke 组，必须同组）。
            Op::SetTrackLaneChains {
                track_id: f.lead,
                old_lane_chains: Vec::new(),
                new_lane_chains: vec![LaneChainDef {
                    keys: vec![42, 44, 46],
                    name: "hats".to_owned(),
                    devices: Vec::new(),
                    pan: None,
                    gain_db: None,
                }],
            },
            // 预制状态：**此前只能在建轨时给**（`AddTrack` 的载荷）⇒ 换预制只能删轨重建。
            // `old_preset: None` 对应夹具的 `TrackV3::default()`（`preset` 默认 `None`
            // ＝“这条轨不用预制”，是一等状态）；新值只记标识与开关，不带设备链。
            Op::SetTrackPreset {
                track_id: f.lead,
                old_preset: None,
                new_preset: Some(crate::preset::TrackPresetState {
                    preset_id: Some("sys:salamander-grand:piano-warm-room".to_owned()),
                    bypassed: false,
                    auto_load: true,
                    previous: None,
                }),
            },
            Op::SetTrackName {
                track_id: f.lead,
                old_name: "Lead".to_owned(),
                new_name: "Lead (renamed)".to_owned(),
            },
            // 改片段显示名：**唯一的改名通路**（此前只能删 + 加，而 `RemoveClip`
            // 还要求先把该片段的每一处摆放拆掉）。
            // ⚠ 用 `f.clip`（而不是 `f.audio_clip`）—— 后者在同一条 showcase 里
            // 已被 `RemoveClip` 取走，本变体的前置条件要求条目**在**池子里。
            Op::SetClipName {
                clip_id: f.clip,
                old_name: "Clip".to_owned(),
                new_name: "Clip (renamed)".to_owned(),
            },
            // 改**音频片段**增益：**建得出、改不了**的那一半（`import_audio` 只在创建时写
            // `gainDb`）。⚠ 目标必须是**音频**片段（`f.audio_clip`，夹具里 `gain_db = 0.0`
            // 且**没有任何摆放**引用它）—— 内容类型门由本变体自己判；MIDI 片段会红
            // `ClipContentKindMismatch`（那条由专项判据覆盖，⛔ 不放进 showcase）。
            Op::SetClipGain {
                clip_id: f.audio_clip,
                old_gain_db: 0.0,
                new_gain_db: -6.0,
            },
            // 弹性参数：片段级恒定的拉伸/移调，⛔ 不碰增益/资产/名字。
            // 目标仍是 `f.audio_clip`（音频、无摆放引用）；恒等 1.0/0.0 ⇒ 2×/+1200。
            Op::SetClipAudioTransform {
                clip_id: f.audio_clip,
                old_stretch_ratio: 1.0,
                old_pitch_shift_cents: 0.0,
                new_stretch_ratio: 2.0,
                new_pitch_shift_cents: 1_200.0,
            },
            // 换**音频片段**的资产引用（OTCP 音高校正交付）：只换 `asset` 字段，
            // 不碰增益、不碰名字。⚠ 新资产必须是已登记的（夹具里第二条
            // `kick_corrected_asset`）—— 前置条件要求；旧资产的索引条目保留
            // （历史仍引用它，逆操作换回即复原）。
            Op::SetClipAsset {
                clip_id: f.audio_clip,
                old_asset: kick_asset(),
                new_asset: kick_corrected_asset(),
            },
            // 改设备显示名：**唯一的改名通路**（此前只能"删 + 加"，而 `devices` 是
            // `Vec` ⇒ 增删还会移位下标）。
            // ⚠ 目标用 `fixture_document()` 里 lead 轨上那个设备（`f.device`，名
            // "PolySynth"）；showcase 自己的 `InsertDevice` 加的是 `f.bass` 上的另一台。
            Op::SetDeviceName {
                track_id: f.lead,
                device_id: f.device,
                old_name: "PolySynth".to_owned(),
                new_name: "PolySynth (renamed)".to_owned(),
            },
            // 旁通切换：**此前连一次"旁通"都做不出来**（`Default` 与所有夹具写死 `false`）。
            // ⚠ 目标仍是 lead 轨那台设备（`f.device`）；旁通是布尔开关 ⇒ 切回去即复原。
            Op::SetDeviceBypassed {
                track_id: f.lead,
                device_id: f.device,
                old_bypassed: false,
                new_bypassed: true,
            },
            // T-FIX-1134：设置设备插件绑定 —— 此前 plugin 只能在 InsertDevice 时给，
            // 之后无 Op 可改。⚠ 目标是 master 轨那台 ExternalEffect（f.ext_device），
            // 因为 validate 只允许外部设备带绑定；夹具里它无绑定（old_binding: None）。
            Op::SetPluginBinding {
                track_id: f.master,
                device_id: f.ext_device,
                old_binding: None,
                new_binding: Some(PluginBinding {
                    path: "stub:showcase-plugin".to_owned(),
                    class: None,
                    state: b"YBPGST01-showcase".to_vec(),
                }),
            },
            // 资产声明（**创建**：夹具里尚未声明过这份新哈希 ⇒ `old_asset: None`）。
            Op::SetAsset {
                asset_hash: crate::ids::AssetHash::of_bytes(b"snare"),
                old_asset: None,
                new_asset: AssetMetadata {
                    hash: crate::ids::AssetHash::of_bytes(b"snare"),
                    original_path: "samples/snare.wav".to_owned(),
                    byte_len: 2_048,
                    media_kind: MediaKind::Audio,
                    license: "CC-BY-4.0".to_owned(),

                    frames: None,
                    sample_rate: None,
                },
            },
            // 资产删除（夹具里已登记的 `b"kick"`）。
            Op::RemoveAsset {
                asset_hash: kick_asset(),
                previous_asset: AssetMetadata {
                    hash: kick_asset(),
                    original_path: "samples/kick.wav".to_owned(),
                    byte_len: 1_024,
                    media_kind: MediaKind::Audio,
                    license: "CC0-1.0".to_owned(),

                    frames: None,
                    sample_rate: None,
                },
            },
            Op::SetMacro {
                track_id: f.lead,
                macro_index: 0,
                old_val: 0.5,
                new_val: 0.75,
            },
            Op::SetMacroMappings {
                track_id: f.lead,
                macro_index: 0,
                old_mappings: Vec::new(),
                new_mappings: vec![crate::project::MacroMapping {
                    target: AutomationTarget::TrackVolume { track_id: f.lead },
                    depth: 6.0,
                }],
            },
            Op::SetAutomationPoint {
                target: target_volume,
                point_id: fixture_id(80),
                old_point: Some(AutomationPoint {
                    id: fixture_id(80),
                    tick: 0,
                    value: -6.0,
                    curve: crate::music::CurveType::Linear,
                }),
                new_point: AutomationPoint {
                    id: fixture_id(80),
                    tick: 0,
                    value: -12.0,
                    curve: crate::music::CurveType::SCurve,
                },
            },
            Op::SetAutomationPoint {
                target: target_volume,
                point_id: fresh_point,
                old_point: None,
                new_point,
            },
            Op::RemoveAutomationPoint {
                target: target_volume,
                point_id: fixture_id(80),
                previous_point: AutomationPoint {
                    id: fixture_id(80),
                    tick: 0,
                    value: -6.0,
                    curve: crate::music::CurveType::Linear,
                },
            },
            Op::SetAutomationLane {
                target: target_pan,
                old_lane: None,
                new_lane: new_lane.clone(),
            },
            Op::RemoveAutomationLane {
                target: target_volume,
                previous_lane: fixture_volume_lane(f.lead),
            },
            Op::SetSection {
                section_id: f.section,
                old_section: Some(SectionV3 {
                    id: f.section,
                    name: "Intro".to_owned(),
                    start_tick: 0,
                    end_tick: 3840,
                    color: None,
                }),
                new_section: SectionV3 {
                    id: f.section,
                    name: "Intro A".to_owned(),
                    start_tick: 0,
                    end_tick: 1920,
                    color: None,
                },
            },
            Op::SetSection {
                section_id: fresh_section,
                old_section: None,
                new_section,
            },
            Op::RemoveSection {
                section_id: f.section,
                previous_section: SectionV3 {
                    id: f.section,
                    name: "Intro".to_owned(),
                    start_tick: 0,
                    end_tick: 3840,
                    color: None,
                },
            },
            Op::SetScene {
                scene_id: f.scene,
                old_scene: Some(SceneV3 {
                    id: f.scene,
                    name: "Scene 1".to_owned(),
                    tempo: None,
                    color: None,
                    slots: Default::default(),
                }),
                new_scene: SceneV3 {
                    id: f.scene,
                    name: "Scene 1".to_owned(),
                    tempo: Some(120.0),
                    color: None,
                    slots: Default::default(),
                },
            },
            Op::SetScene {
                scene_id: fresh_scene,
                old_scene: None,
                new_scene,
            },
            Op::RemoveScene {
                scene_id: f.scene,
                previous_scene: SceneV3 {
                    id: f.scene,
                    name: "Scene 1".to_owned(),
                    tempo: None,
                    color: None,
                    slots: Default::default(),
                },
            },
            // T-FIX-2003634：合并两段**相邻**空 MIDI 摆放（夹具里已就位，见
            // `fixture_document`）；单步 apply 后立刻 invert，文档逐字节还原。
            Op::MergeClipPlacements {
                track_id: f.lead,
                old_placements: vec![
                    ClipPlacement {
                        id: fixture_id(603),
                        clip_id: fixture_id(601),
                        start_tick: 3840,
                        duration_ticks: 480,
                        loop_config: LoopConfig::default(),
                        muted: false,
                        offset_samples: None,
                        fade_in_ticks: None,
                        fade_out_ticks: None,
                        source_start_samples: None,
                    },
                    ClipPlacement {
                        id: fixture_id(604),
                        clip_id: fixture_id(602),
                        start_tick: 4320,
                        duration_ticks: 480,
                        loop_config: LoopConfig::default(),
                        muted: false,
                        offset_samples: None,
                        fade_in_ticks: None,
                        fade_out_ticks: None,
                        source_start_samples: None,
                    },
                ],
                new_placement: ClipPlacement {
                    id: fixture_id(606),
                    clip_id: fixture_id(605),
                    start_tick: 3840,
                    duration_ticks: 960,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
                new_clip: empty_midi_clip(fixture_id(605)),
            },
            // 工程注记：夹具的 `metadata` 是 `ProjectMetadata::default()`（描述空串、
            // 标签空集）⇒ 两条 `old_*` 的前置条件成立；逆操作分别还原空串与空表。
            Op::SetDescription {
                old_description: String::new(),
                new_description: "夜半 · 工程注记".to_owned(),
            },
            Op::SetTags {
                old_tags: Vec::new(),
                new_tags: vec!["ambient".to_owned(), "demo".to_owned()],
            },
            Op::Batch {
                ops: vec![
                    Op::ModifyNoteVelocity {
                        track_id: f.lead,
                        clip_id: f.clip,
                        note_id: f.note,
                        old_vel: 100,
                        new_vel: 90,
                    },
                    Op::SetRoutingGain {
                        edge_id: f.edge,
                        old_gain_db: None,
                        new_gain_db: Some(-4.0),
                    },
                ],
                description: "AI 提案".to_owned(),
            },
        ]
    }

    #[test]
    fn every_variant_is_covered_by_the_showcase_script() {
        let names: Vec<&str> = showcase_ops().iter().map(Op::name).collect();
        for expected in [
            "AddNote",
            "DeleteNote",
            "MoveNote",
            "ModifyNoteVelocity",
            "AddClipPlacement",
            "RemoveClipPlacement",
            "MergeClipPlacements",
            "MoveClipPlacement",
            "MoveClipPlacementToTrack",
            "SetClipPlacementOffset",
            "AddTrack",
            "RemoveTrack",
            "MoveTrack",
            "ConnectRouting",
            "DisconnectRouting",
            "SetRoutingGain",
            "InsertDevice",
            "RemoveDevice",
            "MoveDevice",
            "SetParam",
            "SetTrackMute",
            "SetTrackSolo",
            "SetTrackFolder",
            "SetTrackDelay",
            "SetTrackTune",
            "SetTrackPolarity",
            "SetMacro",
            "SetMacroMappings",
            "SetAutomationPoint",
            "RemoveAutomationPoint",
            "SetAutomationLane",
            "RemoveAutomationLane",
            "SetSection",
            "RemoveSection",
            "SetScene",
            "RemoveScene",
            "SetKeySignature",
            "Batch",
        ] {
            assert!(names.contains(&expected), "脚本缺少变体 {expected}");
        }
    }

    /// `RenamePlaybackMarker` 改名且一步撤销回原名（T-FIX-2006456）。
    ///
    /// 判据钉四件事：
    ///
    /// 1. **改名** —— 夹具常驻标记（id 600 / tick 960 / label "fixture"）的 label
    ///    改为新名，tick 与 id 一位不动；
    /// 2. **一步撤销** —— `invert()` 之后再 `apply`，文档逐字节回到施加前；
    /// 3. **陈旧载荷必被拒** —— `old_label` 与文档现值不符时 `OpStateMismatch`，
    ///    且文档一位不动；目标标记不存在同样被拒；
    /// 4. **只改 label** —— 施加前后除该标记的 label 外文档其余部分逐字节相同。
    #[test]
    fn rename_playback_marker_renames_and_undoes_in_one_step() {
        let mut doc = fixture_document();
        let before = doc.clone();
        let op = Op::RenamePlaybackMarker {
            id: fixture_id(600),
            old_label: "fixture".to_owned(),
            new_label: "Renamed marker".to_owned(),
        };
        assert_eq!(op.precondition(&doc), Ok(()));
        op.apply(&mut doc).expect("施加");
        let renamed = doc
            .markers
            .iter()
            .find(|m| m.id == fixture_id(600))
            .expect("目标标记仍在文档里");
        assert_eq!(renamed.label, "Renamed marker");
        assert_eq!(renamed.tick, 960, "位置一位不动");
        assert_eq!(doc.markers.len(), 1, "没有增删标记");
        // 除该标记的 label 外，其余部分逐字节相同。
        let mut expected = before.clone();
        expected.markers[0].label = "Renamed marker".to_owned();
        assert_eq!(doc, expected);
        // 一步撤销回原名。
        let inverse = op.invert(&doc).expect("逆操作可构造");
        inverse.apply(&mut doc).expect("撤销施加");
        assert_eq!(doc, before);
        // 陈旧载荷必被拒（`apply` 先过 `precondition`，文档一位不动）。
        let stale = Op::RenamePlaybackMarker {
            id: fixture_id(600),
            old_label: "stale".to_owned(),
            new_label: "Nope".to_owned(),
        };
        assert!(matches!(
            stale.precondition(&doc),
            Err(ModelError::OpStateMismatch { .. })
        ));
        let mut doc2 = doc.clone();
        assert!(stale.apply(&mut doc2).is_err());
        assert_eq!(doc2, doc, "被拒的操作不得改文档");
        // 目标不存在必被拒。
        let missing = Op::RenamePlaybackMarker {
            id: fixture_id(9999),
            old_label: "fixture".to_owned(),
            new_label: "Nope".to_owned(),
        };
        assert!(matches!(
            missing.precondition(&doc),
            Err(ModelError::OpStateMismatch { .. })
        ));
    }

    /// `MoveClipPlacementToTrack` 换轨且保持摆放身份，一步撤销回原轨（T-FIX-209）。
    ///
    /// 判据钉四件事：
    ///
    /// 1. **换轨** —— 摆放从 lead 轨搬到 bass 轨，`id` 与除起点外的字段一位不动；
    /// 2. **一步撤销** —— `invert()` 之后再 `apply`，文档逐字节回到施加前；
    /// 3. **陈旧载荷必被拒** —— `old_start_tick` 与文档现值不符时 `OpStateMismatch`，
    ///    且文档一位不动；目标轨不存在、原地不动（`from == to`）同样被拒；
    /// 4. **纯换轨** —— `new_start_tick == old_start_tick` 时只换容器，起点不变。
    #[test]
    fn move_clip_placement_to_track_moves_and_undoes_in_one_step() {
        let f = fixture();
        let mut doc = fixture_document();
        let before = doc.clone();

        // ① 换轨 + 改起点：lead ⇒ bass，0 ⇒ 960。
        let op = Op::MoveClipPlacementToTrack {
            from_track: f.lead,
            to_track: f.bass,
            placement_id: f.placement,
            old_start_tick: 0,
            new_start_tick: 960,
        };
        assert_eq!(op.precondition(&doc), Ok(()));
        op.apply(&mut doc).expect("施加");
        assert!(
            !doc.track(&f.lead)
                .expect("lead 轨在夹具里")
                .clips
                .contains_key(&f.placement),
            "原轨上必须没有这条摆放了"
        );
        let moved = doc
            .track(&f.bass)
            .expect("bass 轨在夹具里")
            .clips
            .get(&f.placement)
            .expect("目标轨上必须有这条摆放");
        assert_eq!(moved.id, f.placement, "摆放身份不变");
        assert_eq!(moved.clip_id, f.clip, "片段引用不变");
        assert_eq!(moved.start_tick, 960);
        assert_eq!(moved.duration_ticks, 3840, "除起点外其余字段一位不动");
        assert!(!moved.muted);

        // ② 一步撤销：invert 之后再 apply，文档逐字节回到施加前。
        let undo = op.invert(&doc).expect("逆操作可构造");
        undo.apply(&mut doc).expect("撤销");
        assert_eq!(doc, before, "撤销后文档逐字节还原");

        // ③ 陈旧载荷必被拒，且文档一位不动。
        let stale = Op::MoveClipPlacementToTrack {
            from_track: f.lead,
            to_track: f.bass,
            placement_id: f.placement,
            old_start_tick: 960,
            new_start_tick: 1920,
        };
        assert_eq!(
            stale.apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "MoveClipPlacementToTrack"
            }),
            "陈旧载荷必须被拒"
        );
        assert_eq!(doc, before, "被拒的操作不得改动文档");
        // 目标轨不存在 ⇒ 拒；原地不动 ⇒ 拒。
        let missing_target = Op::MoveClipPlacementToTrack {
            from_track: f.lead,
            to_track: fixture_id(999),
            placement_id: f.placement,
            old_start_tick: 0,
            new_start_tick: 0,
        };
        assert!(
            missing_target.precondition(&doc).is_err(),
            "目标轨不存在必须被拒"
        );
        let no_op = Op::MoveClipPlacementToTrack {
            from_track: f.lead,
            to_track: f.lead,
            placement_id: f.placement,
            old_start_tick: 0,
            new_start_tick: 0,
        };
        assert_eq!(
            no_op.precondition(&doc),
            Err(ModelError::OpStateMismatch {
                op: "MoveClipPlacementToTrack"
            }),
            "原地不动不是一次编辑"
        );

        // ④ 纯换轨：起点不变，只换容器。
        let pure = Op::MoveClipPlacementToTrack {
            from_track: f.lead,
            to_track: f.bass,
            placement_id: f.placement,
            old_start_tick: 0,
            new_start_tick: 0,
        };
        pure.apply(&mut doc).expect("纯换轨施加");
        let moved = doc
            .track(&f.bass)
            .expect("bass 轨在夹具里")
            .clips
            .get(&f.placement)
            .expect("目标轨上必须有这条摆放");
        assert_eq!(moved.start_tick, 0, "纯换轨不改起点");
    }

    /// `SetTrackSampler` 只写**那一个**字段，且"陈旧载荷必被拒"（任务单 `#76`）。
    ///
    /// 判据的设计意图：`sampler` 是**路径引用**（⛔ 不是运行时对象），所以这一条同时钉三件事：
    ///
    /// 1. **只有 `sampler` 变** —— ⛔ 不动设备链 / 名字 / 色标 / 集合 / 混音标量；
    /// 2. **陈旧载荷必被拒** —— 声明"旧值"与文档现值不符时 `OpStateMismatch`，且文档一位不动；
    /// 3. **`None` 是一等状态** —— 逆操作把 `Some(path)` 还原成 `None`（解绑），
    ///    ⛔ 不是"丢失"（`None` 在字段自己的文档里就写着"这条轨不用采样器"）。
    ///
    /// ⚠ 路径**原样**写进文档：⛔ 模型不解析、不查存在性（那是 `yeban-engine` / `yeban-sfz`
    /// 的后续单要做的事；本变体只管"这一个字段能表达、能序列化、能撤销"）。
    #[test]
    fn set_track_sampler_writes_exactly_one_field_and_rejects_a_stale_payload() {
        let f = fixture();
        let mut doc = fixture_document();
        let binding = SamplerBinding {
            note_octave_override: None,
            path: "instruments/lead.sfz".to_owned(),
        };
        let before = doc.track(&f.lead).expect("lead 轨在夹具里").clone();

        // ① 陈旧载荷：文档现值是 `None`，声明 `Some(…)` 必须被拒，且文档一位不动。
        let stale = Op::SetTrackSampler {
            track_id: f.lead,
            old_sampler: Some(binding.clone()),
            new_sampler: None,
        };
        assert_eq!(
            stale.apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetTrackSampler"
            }),
            "陈旧载荷必须被拒"
        );
        assert_eq!(doc, fixture_document(), "被拒的操作不得改动文档");

        // ② 正路：`None` ⇒ `Some(path)`，且**只有** `sampler` 变。
        let op = Op::SetTrackSampler {
            track_id: f.lead,
            old_sampler: None,
            new_sampler: Some(binding.clone()),
        };
        assert_eq!(op.precondition(&doc), Ok(()));
        op.apply(&mut doc).expect("施加");
        let after = doc.track(&f.lead).expect("lead 轨在夹具里");
        assert_eq!(after.sampler, Some(binding.clone()));
        assert_eq!(
            TrackV3 {
                sampler: before.sampler.clone(),
                ..after.clone()
            },
            before,
            "`SetTrackSampler` 只许改 `sampler`：其余字段必须逐字段不变"
        );

        // ③ 逆操作：`Some(path)` ⇒ `None`（一等状态 = 解绑），逐字节精确还原。
        let inverse = op.invert(&doc).expect("求逆");
        assert_eq!(
            inverse.name(),
            "SetTrackSampler",
            "同族 `Option<T>` setter 的逆仍是它自己（照 `SetTrackColor`）"
        );
        inverse.apply(&mut doc).expect("施加逆操作");
        assert_eq!(doc, fixture_document(), "逆操作必须精确还原");
    }

    /// `SetTrackLaneChains` 只写**那一个**字段、陈旧载荷必被拒、且 `new` 侧
    /// 非规范化（组内未升序）必须在校验期响亮拒绝（逐件处理线期 2）。
    #[test]
    fn set_track_lane_chains_writes_exactly_one_field_and_rejects_stale_or_unnormalized() {
        let f = fixture();
        let mut doc = fixture_document();
        let hats = LaneChainDef {
            keys: vec![42, 44, 46],
            name: "hats".to_owned(),
            devices: Vec::new(),
            pan: None,
            gain_db: None,
        };
        let before = doc.track(&f.lead).expect("lead 轨在夹具里").clone();

        // ① 陈旧载荷：文档现值是空表，声明非空旧值必须被拒，文档一位不动。
        let stale = Op::SetTrackLaneChains {
            track_id: f.lead,
            old_lane_chains: vec![hats.clone()],
            new_lane_chains: Vec::new(),
        };
        assert_eq!(
            stale.apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetTrackLaneChains"
            }),
            "陈旧载荷必须被拒"
        );
        assert_eq!(doc, fixture_document(), "被拒的操作不得改动文档");

        // ② 非规范化新值：键组未升序 ⇒ 校验期拒绝（不静默重排）。
        let unnormalized = Op::SetTrackLaneChains {
            track_id: f.lead,
            old_lane_chains: Vec::new(),
            new_lane_chains: vec![LaneChainDef {
                keys: vec![46, 42],
                ..hats.clone()
            }],
        };
        assert_eq!(
            unnormalized.apply(&mut doc),
            Err(ModelError::LaneChainKeysNotAscending {
                name: "hats".to_owned()
            }),
            "非规范化载荷必须响亮拒绝"
        );
        assert_eq!(doc, fixture_document(), "被拒的操作不得改动文档");

        // ③ 正路：空表 ⇒ 一组，且**只有** `lane_chains` 变。
        let op = Op::SetTrackLaneChains {
            track_id: f.lead,
            old_lane_chains: Vec::new(),
            new_lane_chains: vec![hats.clone()],
        };
        assert_eq!(op.precondition(&doc), Ok(()));
        op.apply(&mut doc).expect("施加");
        let after = doc.track(&f.lead).expect("lead 轨在夹具里");
        assert_eq!(after.lane_chains, vec![hats]);
        assert_eq!(
            TrackV3 {
                lane_chains: before.lane_chains.clone(),
                ..after.clone()
            },
            before,
            "`SetTrackLaneChains` 只许改 `lane_chains`：其余字段必须逐字段不变"
        );

        // ④ 逆操作：整表还原为空表，逐字节精确还原。
        let inverse = op.invert(&doc).expect("求逆");
        assert_eq!(inverse.name(), "SetTrackLaneChains");
        inverse.apply(&mut doc).expect("施加逆操作");
        assert_eq!(doc, fixture_document(), "逆操作必须精确还原");
    }

    /// T-FIX-2003634：合并两条相邻 MIDI 摆放时，**时长和**与**音符多重集**守恒，
    /// 且单步逆操作必须把文档逐字节还原。
    #[test]
    fn merge_clip_placements_preserves_duration_and_note_multiset_and_inverts_exactly() {
        let mut doc = fixture_document();
        let track_id = fixture_id(2);
        let left_placement = fixture_id(701);
        let right_placement = fixture_id(702);
        let left_clip = fixture_id(703);
        let right_clip = fixture_id(704);
        let merged_clip = fixture_id(705);
        let merged_placement = fixture_id(706);

        let mut left_notes = BTreeMap::new();
        left_notes.insert(fixture_id(711), MidiNote::new(fixture_id(711), 0, 60, 480));
        left_notes.insert(
            fixture_id(712),
            MidiNote::new(fixture_id(712), 480, 62, 480),
        );
        let mut right_notes = BTreeMap::new();
        right_notes.insert(fixture_id(713), MidiNote::new(fixture_id(713), 0, 64, 240));
        doc.clip_pool.insert(
            left_clip,
            ClipPoolEntry {
                id: left_clip,
                name: "Merge Left".to_owned(),
                content: ClipContent::Midi { notes: left_notes },
            },
        );
        doc.clip_pool.insert(
            right_clip,
            ClipPoolEntry {
                id: right_clip,
                name: "Merge Right".to_owned(),
                content: ClipContent::Midi { notes: right_notes },
            },
        );
        doc.track_mut(&track_id).expect("lead").clips.insert(
            left_placement,
            ClipPlacement {
                id: left_placement,
                clip_id: left_clip,
                start_tick: 6000,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        doc.track_mut(&track_id).expect("lead").clips.insert(
            right_placement,
            ClipPlacement {
                id: right_placement,
                clip_id: right_clip,
                start_tick: 6960,
                duration_ticks: 480,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

        let old_placements = vec![
            doc.tracks[&track_id].clips[&left_placement],
            doc.tracks[&track_id].clips[&right_placement],
        ];
        let mut merged_notes = BTreeMap::new();
        for (note_id, start, pitch, duration) in [
            (fixture_id(721), 0_u64, 60_u8, 480_u64),
            (fixture_id(722), 480, 62, 480),
            (fixture_id(723), 960, 64, 240),
        ] {
            let note = MidiNote::new(note_id, start, pitch, duration);
            merged_notes.insert(note_id, note);
        }
        let new_clip = ClipPoolEntry {
            id: merged_clip,
            name: "Merged".to_owned(),
            content: ClipContent::Midi {
                notes: merged_notes,
            },
        };
        let new_placement = ClipPlacement {
            id: merged_placement,
            clip_id: merged_clip,
            start_tick: 6000,
            duration_ticks: 1440,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        };
        let op = Op::MergeClipPlacements {
            track_id,
            old_placements: old_placements.clone(),
            new_placement,
            new_clip,
        };
        let before = doc.clone();
        let mut old_signatures: Vec<String> = old_placements
            .iter()
            .flat_map(|placement| Op::clip_merge_signatures(&before, placement).expect("旧音符"))
            .collect();
        old_signatures.sort_unstable();

        op.apply(&mut doc).expect("合并必须成立");
        let track = doc.track(&track_id).expect("lead");
        let merged = track.clips.get(&merged_placement).expect("合并摆放");
        assert_eq!(merged.start_tick, 6000);
        assert_eq!(merged.duration_ticks, 1440, "时长和必须守恒");
        assert_eq!(merged.duration_ticks, 960 + 480);
        let mut new_signatures: Vec<String> = Op::clip_merge_signatures(&doc, merged)
            .expect("新音符")
            .into_iter()
            .collect();
        new_signatures.sort_unstable();
        assert_eq!(
            new_signatures, old_signatures,
            "音符多重集必须守恒（按绝对 tick）"
        );
        assert_eq!(new_signatures.len(), 3);

        let inverse = op.invert(&doc).expect("求逆");
        inverse.apply(&mut doc).expect("撤销");
        assert_eq!(doc, before, "合并撤销必须逐字节还原");
    }

    /// 合并前置条件必须拒绝空隙、重叠与音频内容，且拒绝时不动文档。
    #[test]
    fn merge_clip_placements_rejects_wrong_span_and_gap() {
        let mut doc = fixture_document();
        let track_id = fixture_id(2);
        let old = vec![
            doc.tracks[&track_id].clips[&fixture_id(603)],
            doc.tracks[&track_id].clips[&fixture_id(604)],
        ];
        let new_clip = empty_midi_clip(fixture_id(730));
        let new_placement = ClipPlacement {
            id: fixture_id(731),
            clip_id: fixture_id(730),
            start_tick: 4000,
            duration_ticks: 960,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        };
        let op = Op::MergeClipPlacements {
            track_id,
            old_placements: old.clone(),
            new_placement,
            new_clip,
        };
        let error = op.apply(&mut doc).expect_err("起点与旧聚合不符必须拒绝");
        assert!(matches!(error, ModelError::MergePlacementsInvalid { .. }));
        assert_eq!(doc, fixture_document(), "拒绝时文档不得改变");

        // 把新摆放起点改对，但两条旧摆放之间留 1 tick 空隙 ⇒ 仍拒绝。
        let gap_old = vec![
            doc.tracks[&track_id].clips[&fixture_id(603)],
            ClipPlacement {
                start_tick: 4321,
                ..doc.tracks[&track_id].clips[&fixture_id(604)]
            },
        ];
        let mut gap_doc = fixture_document();
        gap_doc
            .track_mut(&track_id)
            .expect("lead")
            .clips
            .insert(gap_old[1].id, gap_old[1]);
        let error = Op::MergeClipPlacements {
            track_id,
            old_placements: gap_old,
            new_placement,
            new_clip: empty_midi_clip(fixture_id(732)),
        }
        .apply(&mut gap_doc)
        .expect_err("空隙必须拒绝");
        assert!(matches!(error, ModelError::MergePlacementsInvalid { .. }));
    }

    /// 新增两个"池/图成员"变体后，规范 §7.2 的"新建片段 → 摆放 → 撤销"整链必须真的走得通，
    /// 且**每一步的破坏性尝试都要被拒绝**（[ARCH-OPS-001]，ADR-0001 D27）。
    ///
    /// 这条判据的价值在于：它同时钉住"能力**可表达**"与"悬空引用**不被允许**"——
    /// 前者是这条 ADR 存在的理由，后者是它不引入新破绽的保证。
    #[test]
    fn clip_pool_and_routing_node_ops_are_guarded_and_reversible() {
        let f = fixture();
        let mut doc = fixture_document();

        // ① 仍被摆放引用的片段不能移除。
        let error = Op::RemoveClip {
            clip_id: f.clip,
            previous_clip: empty_midi_clip(f.clip),
        }
        .apply(&mut doc)
        .expect_err("被摆放引用的片段必须拒绝移除");
        assert!(
            matches!(error, ModelError::ClipInUse { placement_count, .. } if placement_count >= 1),
            "期望 ClipInUse, 实际 {error:?}"
        );

        // ② 仍被路由边引用的节点不能移除。
        let error = Op::RemoveRoutingNode { node: f.lead }
            .apply(&mut doc)
            .expect_err("被边引用的节点必须拒绝移除");
        assert!(
            matches!(error, ModelError::RoutingNodeInUse { edge_count, .. } if edge_count >= 1),
            "期望 RoutingNodeInUse, 实际 {error:?}"
        );

        // ③ 重复加入要被拒(池与图各一次)。
        let error = Op::AddRoutingNode { node: f.master }
            .apply(&mut doc)
            .expect_err("重复节点必须被拒");
        assert!(matches!(error, ModelError::DuplicateEntityId { .. }));
        let error = Op::AddClip {
            clip: empty_midi_clip(f.clip),
        }
        .apply(&mut doc)
        .expect_err("重复片段必须被拒");
        assert!(matches!(error, ModelError::DuplicateEntityId { .. }));

        // ④ 正向能力: 新建片段 → 摆放 → 逐级撤销 → **逐字节**回到原状。
        //    在 D27 之前这一步在 `Op` 层根本无法表达(没有任何变体能把片段放进池子)。
        let mut chain = fixture_document();
        let before = serde_json::to_string(&chain).expect("serialize");
        let fresh_clip = fixture_id(600);
        let add_clip = Op::AddClip {
            clip: empty_midi_clip(fresh_clip),
        };
        add_clip.apply(&mut chain).expect("新建片段");
        let place = Op::AddClipPlacement {
            track_id: f.bass,
            placement: ClipPlacement {
                id: fixture_id(601),
                clip_id: fresh_clip,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        };
        place.apply(&mut chain).expect("摆放新建的片段");
        place.apply_inverse(&mut chain).expect("撤销摆放");
        add_clip.apply_inverse(&mut chain).expect("撤销新建片段");
        assert_eq!(
            serde_json::to_string(&chain).expect("serialize"),
            before,
            "新建片段 → 摆放 → 全链撤销必须逐字节回到原状"
        );
    }

    /// 摆放的 `clip_id` 必须在片段池里：Op 入口自己就要拦住悬空引用。
    ///
    /// 实测：把 `AddClipPlacement` 的 `doc.clip_pool.contains_key(...)` 检查关掉时，
    /// `apply` 返回 `Ok(())` 并把悬空摆放落进文档 —— 既有判据只从
    /// `YebanProjectV1::validate`（另一层）看过悬空引用，于是"先污染、后报错"的那条
    /// 入口没有任何判据看得见。
    #[test]
    fn add_clip_placement_rejects_a_clip_that_is_not_in_the_pool() {
        let f = fixture();
        let mut doc = fixture_document();
        let snapshot = doc.clone();
        let ghost_clip = fixture_id(700);
        let op = Op::AddClipPlacement {
            track_id: f.bass,
            placement: ClipPlacement {
                id: fixture_id(701),
                clip_id: ghost_clip,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        };
        assert_eq!(
            op.apply(&mut doc),
            Err(ModelError::ClipNotFound { id: ghost_clip })
        );
        assert_eq!(doc, snapshot, "被拒之后文档必须逐字节不动");
    }

    /// `AddRoutingNode` 的文档承诺 `nodes` 恒按字典序 ⇒ 两条**独立**的加法可交换，
    /// 且结果与插入顺序无关（顺序独立性 / `ARCH-DET-001` 的写入确定性）。
    ///
    /// 实测：把 `partition_point` + 有序 `insert` 换成 `push` 时，全仓判据保持全绿
    /// —— 于是 `nodes` 的字节形态取决于操作顺序，同一份逻辑内容会写出两种工程字节。
    #[test]
    fn routing_node_insertion_is_order_independent_and_keeps_the_list_sorted() {
        let first = fixture_id(800);
        let second = fixture_id(801);

        let mut forward = fixture_document();
        Op::AddRoutingNode { node: second }
            .apply(&mut forward)
            .expect("加第二个节点");
        Op::AddRoutingNode { node: first }
            .apply(&mut forward)
            .expect("加第一个节点");

        let mut backward = fixture_document();
        Op::AddRoutingNode { node: first }
            .apply(&mut backward)
            .expect("加第一个节点");
        Op::AddRoutingNode { node: second }
            .apply(&mut backward)
            .expect("加第二个节点");

        assert_eq!(
            forward, backward,
            "两条独立的 AddRoutingNode 必须可交换（结果与顺序无关）"
        );
        let mut expected = forward.routing_graph.nodes.clone();
        expected.sort();
        assert_eq!(
            forward.routing_graph.nodes, expected,
            "routing_graph.nodes 必须恒按字典序"
        );
        forward.validate().expect("加完节点之后文档仍然合法");

        // 成对撤销必须逐位回到原状。
        let snapshot = fixture_document();
        Op::AddRoutingNode { node: second }
            .apply_inverse(&mut backward)
            .expect("撤销第二个节点");
        Op::AddRoutingNode { node: first }
            .apply_inverse(&mut backward)
            .expect("撤销第一个节点");
        assert_eq!(backward, snapshot, "成对撤销必须逐位回到原状");
    }

    /// 三个可寻址向量轴（设备槽 / 设备参数 / 宏）的**下标 1** 必须被真正寻址。
    ///
    /// 实测：夹具里只有 1 个设备、1 个宏，而既有判据从不用 `param_index = 1` ⇒ 把
    /// `write_param` 的 `get_mut(slot_index)` / `get_mut(param_index)` /
    /// `get_mut(macro_index)`、或 `read_param` 的 `get(param_index)`、或 `read_macro`
    /// 的 `get(macro_index)` 换成 `get(0)` 时，全仓判据保持全绿 —— "写到了 0 号而不是
    /// 被寻址的那一个"没有任何判据看得见。
    #[test]
    fn indexed_targets_address_the_exact_device_param_and_macro() {
        let f = fixture();
        let mut doc = fixture_document();
        // 造出"三个轴上都有下标 1"的文档。
        doc.track_mut(&f.lead)
            .expect("lead")
            .devices
            .push(DeviceDefinition {
                id: fixture_id(41),
                name: "Second".to_owned(),
                params: vec![
                    crate::project::ParameterValue {
                        name: "a".to_owned(),
                        value: 1.0,
                        unit: None,
                    },
                    crate::project::ParameterValue {
                        name: "b".to_owned(),
                        value: 2.0,
                        unit: None,
                    },
                ],
                ..DeviceDefinition::default()
            });
        doc.track_mut(&f.lead)
            .expect("lead")
            .macros
            .push(crate::project::MacroParameter {
                name: "Second".to_owned(),
                value: 0.25,
                mappings: Vec::new(),
            });
        doc.validate().expect("探针文档必须合法");

        let param = |doc: &YebanProjectV1, slot: usize, index: usize| -> f32 {
            doc.track(&f.lead).expect("lead").devices[slot].params[index].value
        };
        let macro_value = |doc: &YebanProjectV1, index: usize| -> f32 {
            doc.track(&f.lead).expect("lead").macros[index].value
        };

        // ---- ① 设备参数：寻址 (slot 1, param 1) ----
        let before = doc.clone();
        assert_eq!(param(&doc, 1, 1), 2.0, "夹具的下标 (1,1) 值变了");
        let op = Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: f.lead,
                slot_index: 1,
                param_index: 1,
            },
            old_val: 2.0,
            new_val: 7.5,
        };
        op.apply(&mut doc).expect("SetParam 必须可应用");
        assert_eq!(param(&doc, 1, 1), 7.5, "必须写到被寻址的那一格");
        assert_eq!(param(&doc, 0, 0), 1200.0, "0 号设备 0 号参数不许被动");
        assert_eq!(param(&doc, 0, 1), 0.3, "0 号设备 1 号参数不许被动");
        assert_eq!(param(&doc, 1, 0), 1.0, "1 号设备 0 号参数不许被动");
        op.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("撤销");
        assert_eq!(doc, before, "下标 1 的设备参数写入必须逐位可逆");

        // ---- ② 宏：寻址 macro_index 1 ----
        let before = doc.clone();
        assert_eq!(macro_value(&doc, 1), 0.25, "夹具的 1 号宏值变了");
        let op = Op::SetMacro {
            track_id: f.lead,
            macro_index: 1,
            old_val: 0.25,
            new_val: 0.75,
        };
        op.apply(&mut doc).expect("SetMacro 必须可应用");
        assert_eq!(macro_value(&doc, 1), 0.75, "必须写到被寻址的宏");
        assert_eq!(macro_value(&doc, 0), 0.5, "0 号宏不许被动");
        op.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("撤销");
        assert_eq!(doc, before, "下标 1 的宏写入必须逐位可逆");

        // ---- ②′ 同一个宏轴也可以经 `SetParam`（`write_param` 的宏分支）寻址 ----
        // `Op::SetMacro` 与 `Op::SetParam { target: Macro }` 走的是**两条**不同的写路径，
        // 因此这一格必须单独钉住：把 `write_param` 的 `get_mut(macro_index)` 换成
        // `get_mut(0)` 时，只有这一格会变红（实测：只用 `Op::SetMacro` 时它保持全绿）。
        let before = doc.clone();
        let op = Op::SetParam {
            target: AutomationTarget::Macro {
                track_id: f.lead,
                macro_index: 1,
            },
            old_val: 0.25,
            new_val: 0.75,
        };
        op.apply(&mut doc).expect("SetParam(Macro) 必须可应用");
        assert_eq!(
            macro_value(&doc, 1),
            0.75,
            "SetParam(Macro) 必须写到被寻址的宏"
        );
        assert_eq!(macro_value(&doc, 0), 0.5, "SetParam(Macro) 不许碰到 0 号宏");
        op.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("撤销");
        assert_eq!(doc, before, "SetParam(Macro) 必须逐位可逆");

        // ---- ③ 越界下标必须报**它们自己的**错误码（不是笼统的状态不符） ----
        let snapshot = doc.clone();
        let bad_param = Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: f.lead,
                slot_index: 1,
                param_index: 9,
            },
            old_val: 0.0,
            new_val: 0.0,
        };
        assert!(
            matches!(
                bad_param.apply(&mut doc),
                Err(ModelError::ParamIndexOutOfRange { index: 9, .. })
            ),
            "参数下标越界必须报 ParamIndexOutOfRange"
        );
        let bad_macro = Op::SetMacro {
            track_id: f.lead,
            macro_index: 9,
            old_val: 0.0,
            new_val: 0.5,
        };
        assert!(
            matches!(
                bad_macro.apply(&mut doc),
                Err(ModelError::MacroIndexOutOfRange { index: 9, .. })
            ),
            "宏下标越界必须报 MacroIndexOutOfRange"
        );
        let bad_slot = Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: f.lead,
                slot_index: 9,
                param_index: 0,
            },
            old_val: 0.0,
            new_val: 0.0,
        };
        assert!(
            matches!(
                bad_slot.apply(&mut doc),
                Err(ModelError::DeviceSlotOutOfRange { index: 9, .. })
            ),
            "设备槽越界必须报 DeviceSlotOutOfRange"
        );
        assert_eq!(doc, snapshot, "越界路径不得改文档");
    }

    /// **每一个**自带 `previous_*` 撤销载荷的删除类变体都要核对"载荷 == 文档现值"。
    ///
    /// 实测：`stale_payloads_are_rejected_before_mutating` 只覆盖 `DeleteNote` 与
    /// `ModifyNoteVelocity`；把 `RemoveClipPlacement` / `RemoveDevice` / `RemoveTrack`
    /// / `DisconnectRouting` / `RemoveSection` / `RemoveScene` /
    /// `RemoveAutomationPoint` / `RemoveAutomationLane` 的比对**逐个**关掉时，全仓判据
    /// 保持全绿 —— 于是一个陈旧的撤销载荷会静默删掉**别的**东西。
    #[test]
    fn every_remove_with_a_previous_payload_rejects_a_stale_payload() {
        let f = fixture();
        let volume_target = AutomationTarget::TrackVolume { track_id: f.lead };
        let cases: Vec<(&'static str, Op)> = vec![
            (
                "RemoveClipPlacement",
                Op::RemoveClipPlacement {
                    track_id: f.lead,
                    placement_id: f.placement,
                    previous_placement: ClipPlacement {
                        start_tick: 1,
                        ..fixture_document().tracks[&f.lead].clips[&f.placement]
                    },
                },
            ),
            (
                "RemoveDevice",
                Op::RemoveDevice {
                    track_id: f.lead,
                    slot_index: 0,
                    previous_device: DeviceDefinition {
                        name: "Stale".to_owned(),
                        ..fixture_document().tracks[&f.lead].devices[0].clone()
                    },
                },
            ),
            (
                "RemoveTrack",
                Op::RemoveTrack {
                    track_id: f.bass,
                    previous_track: TrackV3 {
                        name: "Stale".to_owned(),
                        ..fixture_document().tracks[&f.bass].clone()
                    },
                    previous_index: None,
                    previous_routing_node: false,
                    previous_routing_edges: Vec::new(),
                },
            ),
            (
                "DisconnectRouting",
                Op::DisconnectRouting {
                    edge_id: f.edge,
                    previous_edge: RoutingEdge {
                        gain_db: Some(-1.0),
                        ..fixture_document().routing_graph.edges[&f.edge]
                    },
                },
            ),
            (
                "RemoveSection",
                Op::RemoveSection {
                    section_id: f.section,
                    previous_section: SectionV3 {
                        end_tick: 1,
                        ..fixture_document().sections[&f.section].clone()
                    },
                },
            ),
            (
                "RemoveScene",
                Op::RemoveScene {
                    scene_id: f.scene,
                    previous_scene: SceneV3 {
                        name: "Stale".to_owned(),
                        ..fixture_document().scenes[&f.scene].clone()
                    },
                },
            ),
            (
                "RemoveAutomationPoint",
                Op::RemoveAutomationPoint {
                    target: volume_target,
                    point_id: fixture_id(80),
                    previous_point: AutomationPoint {
                        value: 0.0,
                        ..fixture_document().tracks[&f.lead].automation_lanes[&volume_target].points
                            [&fixture_id(80)]
                    },
                },
            ),
            (
                "RemoveAutomationLane",
                Op::RemoveAutomationLane {
                    target: volume_target,
                    previous_lane: AutomationLane {
                        write_mode: crate::project::AutomationWriteMode::Write,
                        ..fixture_document().tracks[&f.lead].automation_lanes[&volume_target]
                            .clone()
                    },
                },
            ),
        ];

        for (name, op) in cases {
            let mut doc = fixture_document();
            let snapshot = doc.clone();
            assert_eq!(
                op.apply(&mut doc),
                Err(ModelError::OpStateMismatch { op: name }),
                "{name} 的陈旧载荷必须被拒绝"
            );
            assert_eq!(doc, snapshot, "{name} 被拒之后文档必须逐字节不动");
        }
    }

    /// 判据（混音开关 `MUST-GATE-010` 的一格）：`SetTrackMute` / `SetTrackSolo` 的三条硬性质
    /// —— **可逆** / **前置条件走既有错误码** / **无操作（`new == old`）被放行**。
    ///
    /// 这三条就是这两个变体进入 `Op` 全集的条件（负责人批准时点名）。
    /// 怎么变红：
    /// - 把 `structural_inverse()` 里两个字段都写成 `*new_*` ⇒ 逆操作的前置条件不成立，
    ///   下面的 `invert` 直接 `Err`；
    /// - 把 `precondition()` 里的比较删掉（或把 `!=` 写成 `==`）⇒ 第二段断言红；
    /// - 把 `commit()` 写成只读不写 ⇒ 第一段的 `read(&doc)` 断言红。
    #[test]
    fn the_mix_switch_ops_are_reversible_and_check_their_payloads() {
        let f = fixture();
        let mut doc = fixture_document();
        // 夹具起点：lead 的 `mute` 与 bass 的 `solo` 都是 `false`。
        assert!(!doc.track(&f.lead).expect("lead").mute);
        assert!(!doc.track(&f.bass).expect("bass").solo);

        // ---- ① 真的写下去，并按载荷精确还原 ----
        let before_mute = doc.clone();
        let mute = Op::SetTrackMute {
            track_id: f.lead,
            old_mute: false,
            new_mute: true,
        };
        mute.apply(&mut doc).expect("静音必须可应用");
        assert!(doc.track(&f.lead).expect("lead").mute, "必须真的写成 true");
        mute.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before_mute, "静音的逆必须逐位还原");

        let before_solo = doc.clone();
        let solo = Op::SetTrackSolo {
            track_id: f.bass,
            old_solo: false,
            new_solo: true,
        };
        solo.apply(&mut doc).expect("独奏必须可应用");
        assert!(doc.track(&f.bass).expect("bass").solo, "必须真的写成 true");
        solo.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before_solo, "独奏的逆必须逐位还原");

        // ---- ② 载荷与文档不符 ⇒ 既有错误码 `OpStateMismatch`（不发明新码, D25） ----
        assert_eq!(
            Op::SetTrackMute {
                track_id: f.lead,
                old_mute: true,
                new_mute: false,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "SetTrackMute" }),
            "文档现值是 false 而载荷说 true ⇒ 必须拒绝"
        );
        assert_eq!(
            Op::SetTrackSolo {
                track_id: f.bass,
                old_solo: true,
                new_solo: false,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "SetTrackSolo" })
        );
        // 轨道的**其它**布尔字段不许被顺手改掉（载荷里没有 `solo_safe`）。
        assert!(!doc.track(&f.lead).expect("lead").solo_safe);

        // ---- ③ 不存在的轨道 ⇒ 既有的"轨道找不到"，不是新码 ----
        let ghost = fixture_id(998);
        assert!(
            Op::SetTrackMute {
                track_id: ghost,
                old_mute: false,
                new_mute: true,
            }
            .apply(&mut doc)
            .is_err(),
            "不存在的轨道必须被拒绝（既有错误码，不是新码）"
        );

        // ---- ④ 无操作（`new == old`）：与 `SetParam` 同口径 —— **前置条件放行** ----
        //
        // 模型**允许**无操作（`SetParam` 也允许）；"要不要把它变成一次可撤销的编辑"由调用方
        // 决定 —— GUI 侧在值没变时**不提交**（`host::end_mixer_drag` 返回 `false`）。
        let mut noop_doc = fixture_document();
        let noop = Op::SetTrackMute {
            track_id: f.lead,
            old_mute: false,
            new_mute: false,
        };
        assert_eq!(noop.apply(&mut noop_doc), Ok(()), "无操作必须被放行");
        assert_eq!(noop_doc, fixture_document(), "无操作不得改变文档的任何一位");
    }

    /// T-FIX-2005645 / 审计 201 F2：`SetTrackSoloSafe` 是**独立**于 `solo` 的开关。
    ///
    /// 怎么变红：把 `commit()` 里写 `solo_safe` 的那一句删掉（或改成写 `solo`）⇒
    /// 第一段断言红；把 `precondition()` 的比较删掉 ⇒ 第二段断言红；把
    /// `structural_inverse()` 两个字段都写成 `*new_*` ⇒ 逆应用的前置条件不成立。
    #[test]
    fn set_track_solo_safe_writes_only_that_field_and_inverts() {
        let f = fixture();
        let mut doc = fixture_document();
        assert!(!doc.track(&f.lead).expect("lead").solo_safe);
        assert!(!doc.track(&f.lead).expect("lead").solo);
        let before = doc.clone();
        let op = Op::SetTrackSoloSafe {
            track_id: f.lead,
            old_solo_safe: false,
            new_solo_safe: true,
        };
        op.apply(&mut doc).expect("独奏安全必须可应用");
        assert!(
            doc.track(&f.lead).expect("lead").solo_safe,
            "必须真的写成 true"
        );
        assert!(
            !doc.track(&f.lead).expect("lead").solo,
            "⛔ 不得顺手打开独奏"
        );
        op.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before, "独奏安全的逆必须逐位还原");

        assert_eq!(
            Op::SetTrackSoloSafe {
                track_id: f.lead,
                old_solo_safe: true,
                new_solo_safe: false,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetTrackSoloSafe"
            }),
            "文档现值 false 而载荷说 true ⇒ 必须拒绝"
        );
    }

    /// 判据（手动相位对齐第一层 ＋ 轨级调律 B8）：`SetTrackDelay` / `SetTrackPolarity` /
    /// `SetClipPlacementOffset` / `SetTrackTune` 的四条硬性质 —— **可逆** / **前置条件走既有错误码** /
    /// **范围越界走模型校验口径** / **0 与 false 归一化为 `None`**。
    ///
    /// 怎么变红：
    /// - 把 `structural_inverse()` 里两个字段都写成 `*new_*` ⇒ 逆操作的前置条件不成立；
    /// - 把 `precondition()` 里的比较删掉 ⇒ 第二段断言红；
    /// - 把 `commit()` 里的归一化删掉（0 存成 `Some(0)`）⇒ 第一段的还原断言红；
    /// - 把范围校验删掉 ⇒ 第三段断言红。
    #[test]
    fn phase_align_ops_are_reversible_and_check_their_payloads() {
        let f = fixture();
        let mut doc = fixture_document();
        // 夹具起点：lead 的 `delay_samples` 与摆放的 `offset_samples` 都是 `None`，
        // `invert_polarity` 也是 `None`。
        assert_eq!(doc.track(&f.lead).expect("lead").delay_samples, None);
        assert_eq!(doc.track(&f.lead).expect("lead").invert_polarity, None);
        assert_eq!(
            doc.track(&f.lead)
                .expect("lead")
                .clips
                .get(&f.placement)
                .expect("摆放")
                .offset_samples,
            None
        );

        // ---- ① 真的写下去，并按载荷精确还原（含 0/false → None 的归一化） ----
        let before = doc.clone();
        let delay = Op::SetTrackDelay {
            track_id: f.lead,
            old_delay_samples: 0,
            new_delay_samples: 240,
        };
        delay.apply(&mut doc).expect("延时必须可应用");
        assert_eq!(
            doc.track(&f.lead).expect("lead").delay_samples,
            Some(240),
            "必须真的写成 240"
        );
        delay
            .invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before, "延时的逆必须逐位还原（含归一化为 None）");

        // B8：调律偏移同样可逆，且小数（432 Hz 约 −31.77 音分）逐位还原。
        let tune = Op::SetTrackTune {
            track_id: f.lead,
            old_tune_cents: 0.0,
            new_tune_cents: -31.766_068,
        };
        tune.apply(&mut doc).expect("调律偏移必须可应用");
        assert_eq!(
            doc.track(&f.lead).expect("lead").tune_offset_cents,
            Some(-31.766_068),
            "必须真的写成 −31.766068"
        );
        tune.invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before, "调律偏移的逆必须逐位还原（含归一化为 None）");

        let polarity = Op::SetTrackPolarity {
            track_id: f.lead,
            old_invert: false,
            new_invert: true,
        };
        polarity.apply(&mut doc).expect("极性必须可应用");
        assert_eq!(
            doc.track(&f.lead).expect("lead").invert_polarity,
            Some(true),
            "必须真的写成 true"
        );
        polarity
            .invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before, "极性的逆必须逐位还原（含归一化为 None）");

        let offset = Op::SetClipPlacementOffset {
            track_id: f.lead,
            placement_id: f.placement,
            old_offset_samples: 0,
            new_offset_samples: 48,
        };
        offset.apply(&mut doc).expect("偏移必须可应用");
        assert_eq!(
            doc.track(&f.lead)
                .expect("lead")
                .clips
                .get(&f.placement)
                .expect("摆放")
                .offset_samples,
            Some(48),
            "必须真的写成 48"
        );
        offset
            .invert(&doc)
            .expect("求逆")
            .apply(&mut doc)
            .expect("逆应用");
        assert_eq!(doc, before, "偏移的逆必须逐位还原（含归一化为 None）");

        // ---- ② 载荷与文档不符 ⇒ 既有错误码 `OpStateMismatch` ----
        assert_eq!(
            Op::SetTrackDelay {
                track_id: f.lead,
                old_delay_samples: 240,
                new_delay_samples: 0,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetTrackDelay"
            }),
            "文档现值是 0 而载荷说 240 ⇒ 必须拒绝"
        );
        assert_eq!(
            Op::SetTrackTune {
                track_id: f.lead,
                old_tune_cents: -31.766_068,
                new_tune_cents: 0.0,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "SetTrackTune" }),
            "文档现值是 0.0 而载荷说 −31.766068 ⇒ 必须拒绝"
        );
        assert_eq!(
            Op::SetTrackPolarity {
                track_id: f.lead,
                old_invert: true,
                new_invert: false,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetTrackPolarity"
            })
        );
        assert_eq!(
            Op::SetClipPlacementOffset {
                track_id: f.lead,
                placement_id: f.placement,
                old_offset_samples: 48,
                new_offset_samples: 0,
            }
            .apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetClipPlacementOffset"
            })
        );
        assert_eq!(doc, before, "被拒的载荷不得改变文档的任何一位");

        // ---- ③ 新值越界 ⇒ 与模型校验同一条口径（不自造新错误） ----
        assert_eq!(
            Op::SetTrackDelay {
                track_id: f.lead,
                old_delay_samples: 0,
                new_delay_samples: crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES + 1,
            }
            .apply(&mut doc),
            Err(ModelError::TrackDelayOutOfRange {
                value: crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES + 1
            })
        );
        assert_eq!(
            Op::SetTrackTune {
                track_id: f.lead,
                old_tune_cents: 0.0,
                new_tune_cents: crate::music::TRACK_TUNE_MAX_ABS_CENTS + 0.5,
            }
            .apply(&mut doc),
            Err(ModelError::TrackTuneOutOfRange {
                value: crate::music::TRACK_TUNE_MAX_ABS_CENTS + 0.5
            })
        );
        // ⚠ NaN 不能用 `assert_eq!` 比（`NaN != NaN`）：只认变体。
        assert!(
            matches!(
                Op::SetTrackTune {
                    track_id: f.lead,
                    old_tune_cents: 0.0,
                    new_tune_cents: f64::NAN,
                }
                .apply(&mut doc),
                Err(ModelError::TrackTuneOutOfRange { .. })
            ),
            "非有限调律偏移必须拒绝"
        );
        assert_eq!(
            Op::SetClipPlacementOffset {
                track_id: f.lead,
                placement_id: f.placement,
                old_offset_samples: 0,
                new_offset_samples: -crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES - 1,
            }
            .apply(&mut doc),
            Err(ModelError::ClipOffsetOutOfRange {
                value: -crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES - 1
            })
        );
        // 边界值必须放行。
        Op::SetTrackDelay {
            track_id: f.lead,
            old_delay_samples: 0,
            new_delay_samples: crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES,
        }
        .apply(&mut doc)
        .expect("边界值必须放行");
        Op::SetTrackDelay {
            track_id: f.lead,
            old_delay_samples: crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES,
            new_delay_samples: 0,
        }
        .apply(&mut doc)
        .expect("边界值还原");
        assert_eq!(doc, before, "边界值往返后文档必须还原");

        // ---- ④ 无操作（`new == old`）必须被放行，且文档一位不动 ----
        let noop = Op::SetTrackDelay {
            track_id: f.lead,
            old_delay_samples: 0,
            new_delay_samples: 0,
        };
        assert_eq!(noop.apply(&mut doc), Ok(()), "无操作必须被放行");
        assert_eq!(doc, before, "无操作不得改变文档的任何一位");
        let tune_noop = Op::SetTrackTune {
            track_id: f.lead,
            old_tune_cents: 0.0,
            new_tune_cents: 0.0,
        };
        assert_eq!(tune_noop.apply(&mut doc), Ok(()), "调律无操作必须被放行");
        assert_eq!(doc, before, "调律无操作不得改变文档的任何一位");
    }

    /// M1-D2：`-0.0` 调律偏移的往返 —— 设为 `-0.0` 后撤销不得报 `OpStateMismatch`。
    ///
    /// `SetTrackTune` 的 apply 把 `0.0` 归一化为 `None`（读出 `+0.0`），但逆操作
    /// 原样记录 `old_tune_cents: -0.0`；撤销时前置校验用逐位比较
    /// `same_f64(0.0, -0.0)` 为 false ⇒ 旧写法在这里红。
    #[test]
    fn set_track_tune_negative_zero_round_trips_through_undo() {
        let f = fixture();
        let mut doc = fixture_document();
        assert_eq!(doc.track(&f.lead).expect("lead").tune_offset_cents, None);
        let op = Op::SetTrackTune {
            track_id: f.lead,
            old_tune_cents: 0.0,
            new_tune_cents: -0.0,
        };
        op.apply(&mut doc).expect("设为 -0.0 必须可应用");
        assert_eq!(
            doc.track(&f.lead).expect("lead").tune_offset_cents,
            None,
            "-0.0 归一化为 None"
        );
        let inverse = op.structural_inverse().expect("结构逆必须可构造");
        inverse
            .apply(&mut doc)
            .expect("撤销 -0.0 设定不得报 OpStateMismatch");
        assert_eq!(doc.track(&f.lead).expect("lead").tune_offset_cents, None);
        assert_eq!(doc, fixture_document(), "往返后文档必须还原");
        // 另一方向：旧值 `-0.0` 与现值 `+0.0` 语义相同，不得拒收。
        let stale = Op::SetTrackTune {
            track_id: f.lead,
            old_tune_cents: -0.0,
            new_tune_cents: 5.0,
        };
        stale
            .apply(&mut doc)
            .expect("旧值 -0.0 与现值 +0.0 语义相同，不得拒收");
    }

    /// 判据：`SetTrackTune` 的逆操作载荷本身必须是规范零值 —— `structural_inverse`
    /// 不得把 `-0.0` 原样带进逆操作。`precondition` 里的 `canonical_zero` 只是兜底：
    /// 逆操作序列化进日志/历史后，逐位比较仍会看到非规范的 `-0.0`。
    ///
    /// 怎么变红：把 `structural_inverse` 里的 `canonical_zero` 去掉，
    /// `(0.0 -> -0.0)` 的逆的 `old_tune_cents` 逐位仍是 `-0.0`。
    #[test]
    fn set_track_tune_inverse_carries_canonical_zero() {
        let f = fixture();
        let mut doc = fixture_document();
        assert_eq!(
            doc.track(&f.lead).expect("lead").tune_offset_cents,
            None,
            "夹具起点必须是无偏移"
        );
        for (old_tune_cents, new_tune_cents) in [(-0.0_f64, 0.0_f64), (0.0, -0.0)] {
            let before = doc.clone();
            let op = Op::SetTrackTune {
                track_id: f.lead,
                old_tune_cents,
                new_tune_cents,
            };
            let inverse = op.invert(&doc).expect("±0.0 的逆必须可构造");
            match &inverse {
                Op::SetTrackTune {
                    old_tune_cents: inv_old,
                    new_tune_cents: inv_new,
                    ..
                } => {
                    assert_eq!(
                        inv_old.to_bits(),
                        0.0_f64.to_bits(),
                        "逆的 old 不得携带 -0.0"
                    );
                    assert_eq!(
                        inv_new.to_bits(),
                        0.0_f64.to_bits(),
                        "逆的 new 不得携带 -0.0"
                    );
                }
                _ => panic!("逆操作必须是 SetTrackTune"),
            }
            op.apply(&mut doc).expect("−0.0 作为旧值或新值都必须可应用");
            assert_eq!(
                doc.track(&f.lead).expect("lead").tune_offset_cents,
                None,
                "±0.0 都必须提交为 None"
            );
            inverse.apply(&mut doc).expect("±0.0 的逆必须可应用");
            assert_eq!(doc, before, "±0.0 往返后文档必须逐位还原");
        }
    }

    /// 判据：轨延时与片段偏移的范围校验（`TrackV3::validate` /
    /// [`ClipPlacement::validate`] 的边界值）。
    #[test]
    fn track_delay_and_clip_offset_ranges_are_validated() {
        let mut track = TrackV3 {
            delay_samples: Some(crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES),
            ..Default::default()
        };
        assert!(track.validate().is_ok(), "边界值必须合法");
        track.delay_samples = Some(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES);
        assert!(track.validate().is_ok(), "负边界值必须合法");
        track.delay_samples = Some(crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES + 1);
        assert_eq!(
            track.validate(),
            Err(ModelError::TrackDelayOutOfRange {
                value: crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES + 1
            })
        );

        // B8：调律偏移的边界值（±100 音分放行，之外拒绝；非有限拒绝）。
        let mut tuned = TrackV3 {
            tune_offset_cents: Some(crate::music::TRACK_TUNE_MAX_ABS_CENTS),
            ..Default::default()
        };
        assert!(tuned.validate().is_ok(), "边界值必须合法");
        tuned.tune_offset_cents = Some(-crate::music::TRACK_TUNE_MAX_ABS_CENTS);
        assert!(tuned.validate().is_ok(), "负边界值必须合法");
        tuned.tune_offset_cents = Some(crate::music::TRACK_TUNE_MAX_ABS_CENTS + 0.5);
        assert_eq!(
            tuned.validate(),
            Err(ModelError::TrackTuneOutOfRange {
                value: crate::music::TRACK_TUNE_MAX_ABS_CENTS + 0.5
            })
        );
        tuned.tune_offset_cents = Some(f64::NAN);
        assert!(
            matches!(tuned.validate(), Err(ModelError::NonFiniteValue { .. })),
            "非有限调律偏移必须拒绝"
        );

        let mut placement = ClipPlacement {
            offset_samples: Some(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES),
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
            ..Default::default()
        };
        assert!(placement.validate().is_ok(), "负边界值必须合法");
        placement.offset_samples = Some(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES - 1);
        assert_eq!(
            placement.validate(),
            Err(ModelError::ClipOffsetOutOfRange {
                value: -crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES - 1
            })
        );
    }

    /// ⭐ T-FIX-711 判据①：一条 `MoveDevice` 把 [EQ, COMP] 变成 [COMP, EQ]，
    /// 一次求逆应用回到原文档（逐字节），⛔ 不需要 remove+insert 两步。
    #[test]
    fn move_device_reorders_in_one_op_and_one_inverse_restores_it() {
        let mut doc = fixture_document();
        let before = doc.clone();
        let bass = fixture().bass;
        assert_eq!(
            doc.track(&bass)
                .expect("bass")
                .devices
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Bass EQ", "Bass Comp"]
        );
        let op = Op::MoveDevice {
            track_id: bass,
            from_slot: 0,
            to_slot: 1,
        };
        op.apply(&mut doc).expect("一次移动");
        assert_eq!(
            doc.track(&bass)
                .expect("bass")
                .devices
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Bass Comp", "Bass EQ"]
        );
        let inverse = op.invert(&doc).expect("精确求逆");
        inverse.apply(&mut doc).expect("逆操作应用");
        assert_eq!(doc, before, "一次撤销回到原序（逐字节）");
    }

    /// ⭐ T-FIX-711 判据②：`from` / `to` 越界一律响亮拒绝，且文档不变。
    #[test]
    fn move_device_out_of_range_is_rejected_and_leaves_document_unchanged() {
        let mut doc = fixture_document();
        let before = doc.clone();
        for (from, to) in [(0, 2), (2, 1), (9, 0), (0, 9)] {
            let op = Op::MoveDevice {
                track_id: fixture().bass,
                from_slot: from,
                to_slot: to,
            };
            let err = op.apply(&mut doc).expect_err("越界必须拒绝");
            assert!(
                matches!(err, ModelError::DeviceSlotOutOfRange { .. }),
                "越界错误必须是 DeviceSlotOutOfRange: {err:?}"
            );
            assert_eq!(doc, before, "越界拒绝后文档必须逐字节不变");
        }
    }

    #[test]
    fn every_variant_applies_and_inverts_exactly() {
        let mut doc = fixture_document();
        for op in showcase_ops() {
            let snapshot = doc.clone();
            op.apply(&mut doc)
                .unwrap_or_else(|error| panic!("{} 应用失败: {error}", op.name()));
            assert_ne!(doc, snapshot, "{} 必须真的改变文档", op.name());
            let inverse = op
                .invert(&doc)
                .unwrap_or_else(|error| panic!("{} 求逆失败: {error}", op.name()));
            inverse
                .apply(&mut doc)
                .unwrap_or_else(|error| panic!("{} 的逆操作应用失败: {error}", op.name()));
            assert_eq!(doc, snapshot, "{} 的逆操作必须精确还原", op.name());
            doc.validate()
                .unwrap_or_else(|error| panic!("{} 撤销后文档必须仍合法: {error}", op.name()));
        }
    }

    /// 类别⑤（幂等性）：同一 `Op` 连续施加**两次**之后，文档必须与只施加一次**逐字节相同**。
    ///
    /// 为什么需要这条：`MUST-GATE-010` 的 `proptest` 量的是"施加 N 步再逆序撤销 N 步 ⇒
    /// 状态守恒"，也就是**逆向**幂等；改动前 `ops.rs` 的测试模块里 **19** 条 `#[test]`
    /// （读数：`grep -c '^\s*#\[test\]' src/ops.rs`）没有一条量**正向重放**。
    /// 而"重放同一条 op 会不会把状态改两遍"恰恰是重试 / 重连 / AI 代理重复提交的安全前提
    /// （`MCP-TOOL-006` 的 `idempotencyKey` 就是为它存在的）。
    ///
    /// 机械枚举：`showcase_ops()` 的 **66** 条覆盖 `Op` 的**全部 60 个变体**
    /// （由 `every_op_variant_is_declared_in_the_contract` 从源码的穷举 `match` 机械抽取证明），
    /// 每一条都在**全新** `fixture_document()` 上跑（与
    /// `every_variant_applies_and_inverts_exactly` 同一前提：脚本里的每条 op 都针对初始文档构造）。
    ///
    /// 判定分三类，**双向**登记：
    ///
    /// | 类 | 行为 | 期望 |
    /// | :--- | :--- | :--- |
    /// | 值变换（绝大多数） | 第二遍被前置条件拒绝（`Err`） | 文档与第一遍之后**逐字节相同** |
    /// | 相对变换（[`Op::MoveNote`] / [`Op::MoveDevice`]） | 第二遍被接受，状态**再动一次** | 必须在登记表里 |
    /// | 其它 | —— | 红 |
    ///
    /// 登记表是双向的：漏登记（观察到的"被接受"不在表里）与多登记（表里的名字没被接受）
    /// 都会让判据变红。因此谁把某个变体从相对改成绝对值（或反之），都必须同步改这张表。
    #[test]
    fn re_applying_the_same_op_is_rejected_and_leaves_the_document_byte_identical() {
        /// 相对变换登记表（见 [`Op::MoveNote`] / [`Op::MoveDevice`] 的文档）：
        /// `MoveNote` 的载荷是增量，第二遍再加一次；`MoveDevice` 的 `from/to` 是
        /// **移动前**下标，同一条重放会再交换一次（回到原位）——两者都不许盲目重试。
        const RELATIVE_TRANSFORMS: [&str; 2] = ["MoveDevice", "MoveNote"];

        let all_ops = showcase_ops();
        let mut accepted_second_apply: std::collections::BTreeSet<&'static str> =
            std::collections::BTreeSet::new();

        for op in &all_ops {
            let name = op.name();
            let mut doc = fixture_document();
            op.apply(&mut doc)
                .unwrap_or_else(|error| panic!("{name} 第一遍必须成功: {error}"));
            // 空转的前提对照：这条 op 必须真的改变了文档，否则下面的比较没有内容。
            assert_ne!(doc, fixture_document(), "{name} 必须真的改变文档");

            let after_once = serde_json::to_vec(&doc).expect("序列化第一遍之后的状态");
            let second = op.apply(&mut doc);
            let after_twice = serde_json::to_vec(&doc).expect("序列化第二遍之后的状态");

            match second {
                Ok(()) => {
                    accepted_second_apply.insert(name);
                    assert!(
                        RELATIVE_TRANSFORMS.contains(&name),
                        "{name} 的第二遍被接受了，但它不在相对变换登记表里 —— \
                         要么它是缺陷，要么请把它登记进 RELATIVE_TRANSFORMS 并写清理由"
                    );
                    assert_ne!(
                        after_once, after_twice,
                        "{name} 被登记为相对变换，第二遍就必须真的**再动一次**状态"
                    );
                }
                Err(_) => {
                    assert!(
                        !RELATIVE_TRANSFORMS.contains(&name),
                        "{name} 已在相对变换登记表里，第二遍却被拒绝了 —— 请同步删掉登记"
                    );
                    assert_eq!(
                        after_once, after_twice,
                        "{name} 的第二遍被拒绝，文档就必须逐字节不动"
                    );
                }
            }
        }

        assert_eq!(
            accepted_second_apply,
            RELATIVE_TRANSFORMS
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>(),
            "相对变换登记表必须与实测的\"第二遍被接受\"集合**一一对应**（双向）"
        );
        // ⚠ **计数不写死**（负责人 2026-10-14 授权：纯计数类断言放开、功能优先）。
        // `showcase_ops()` 的**完整性**（每个 `Op` 变体都有代表实例）由
        // `every_op_variant_round_trips_byte_for_byte_or_is_explicitly_not_applicable`
        // 保证：它对**现读的**变体清单逐个取 `showcase_ops()` 的实例，取不到记 `Fail`，
        // 并断言 `table.len() == declared.len()` 且**零失败** ⇒ 少一条实例必红
        // ⇒ 把 38 写在这里是**冗余**，而且每加一个 `Op` 就要改一次。
        // 这里只留**防空**：脚本解析出 0 条必须**响亮失败**（台账第 41 条）。
        assert!(
            !all_ops.is_empty(),
            "showcase_ops() 解析出 0 条 ⇒ 脚本失灵，判据必须响亮失败而不是空绿"
        );
    }

    /// 类别⑤（确定性）：同一条 `Op` / 同一条 `StampedOp` 连续序列化两次必须**逐字节相同**。
    ///
    /// 判什么：`serde_json::to_vec` 两次的字节数组长度与内容（单位 = 字节）。
    /// 为什么需要：`Op` 的载荷里有 `f32`（`SetParam` / `SetRoutingGain` / `SetMacro`）、
    /// 嵌套的 `BTreeMap`（自动化点）与外部标签枚举；任何一处引入哈希序或浮点格式化抖动，
    /// 都会让"同一份 op 日志导出两次不同"，而既有判据只做了一次 `to_value` 往返。
    #[test]
    fn every_op_and_stamped_op_serializes_twice_byte_identically() {
        for op in showcase_ops() {
            let name = op.name();
            let first = serde_json::to_vec(&op).expect("序列化第一遍");
            let second = serde_json::to_vec(&op).expect("序列化第二遍");
            assert_eq!(first, second, "{name} 两次序列化必须逐字节相同");

            let after_round_trip: Op = serde_json::from_slice(&first).expect("反序列化必须成功");
            assert_eq!(
                serde_json::to_vec(&after_round_trip).expect("往返后再序列化"),
                first,
                "{name} 反序列化后再序列化必须回到同一串字节"
            );
        }

        for origin in all_origin_variants() {
            let stamped = StampedOp::new(origin, 42, showcase_ops()[0].clone());
            let first = serde_json::to_vec(&stamped).expect("序列化第一遍");
            let second = serde_json::to_vec(&stamped).expect("序列化第二遍");
            assert_eq!(
                first, second,
                "来源 {:?} 的 StampedOp 两次序列化必须逐字节相同",
                stamped.origin
            );
        }
    }

    #[test]
    fn inverted_batch_is_applied_in_reverse_order() {
        let f = fixture();
        let mut doc = fixture_document();
        let snapshot = doc.clone();
        let batch = Op::Batch {
            ops: vec![
                Op::AddNote {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note: MidiNote::new(fixture_id(600), 0, 60, 240),
                },
                Op::AddNote {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note: MidiNote::new(fixture_id(601), 240, 62, 240),
                },
            ],
            description: "two notes".to_owned(),
        };
        batch.apply(&mut doc).expect("apply");
        assert_eq!(
            doc.clip_pool[&f.clip].content.notes().expect("midi").len(),
            4
        );
        let inverse = batch.invert(&doc).expect("invert");
        match &inverse {
            Op::Batch { ops, .. } => {
                assert_eq!(ops.len(), 2);
                assert!(matches!(ops[0], Op::DeleteNote { .. }));
                assert_eq!(ops[0].name(), "DeleteNote");
            }
            other => panic!("批量的逆必须是批量, 实际 {}", other.name()),
        }
        inverse.apply(&mut doc).expect("apply inverse");
        assert_eq!(doc, snapshot);
    }

    #[test]
    fn batch_is_atomic_when_a_sub_op_fails() {
        let f = fixture();
        let mut doc = fixture_document();
        let snapshot = doc.clone();
        let batch = Op::Batch {
            ops: vec![
                Op::AddNote {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note: MidiNote::new(fixture_id(610), 0, 60, 240),
                },
                // 第二个子操作必然失败（音符不存在）
                Op::ModifyNoteVelocity {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note_id: fixture_id(611),
                    old_vel: 0,
                    new_vel: 1,
                },
            ],
            description: "must roll back".to_owned(),
        };
        assert!(batch.apply(&mut doc).is_err());
        assert_eq!(doc, snapshot, "批量失败必须整体不生效 (原子性)");
    }

    #[test]
    fn batch_success_matches_sequential_application() {
        let f = fixture();
        let ops = vec![
            Op::AddNote {
                track_id: f.lead,
                clip_id: f.clip,
                note: MidiNote::new(fixture_id(630), 0, 60, 240),
            },
            Op::AddNote {
                track_id: f.lead,
                clip_id: f.clip,
                note: MidiNote::new(fixture_id(631), 240, 62, 240),
            },
            Op::AddNote {
                track_id: f.lead,
                clip_id: f.clip,
                note: MidiNote::new(fixture_id(632), 480, 64, 240),
            },
        ];
        let mut batched = fixture_document();
        Op::Batch {
            ops: ops.clone(),
            description: "success path".to_owned(),
        }
        .apply(&mut batched)
        .expect("批量成功");
        let mut sequential = fixture_document();
        for op in &ops {
            op.apply(&mut sequential).expect("逐条成功");
        }
        assert_eq!(
            batched, sequential,
            "批量成功后的文档必须与逐条施加逐位一致"
        );
    }

    #[test]
    fn batch_rolls_back_every_prior_op_after_a_late_failure() {
        let f = fixture();
        let mut doc = fixture_document();
        let snapshot = doc.clone();
        let batch = Op::Batch {
            ops: vec![
                Op::AddNote {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note: MidiNote::new(fixture_id(620), 0, 60, 240),
                },
                Op::AddNote {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note: MidiNote::new(fixture_id(621), 240, 62, 240),
                },
                Op::AddNote {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note: MidiNote::new(fixture_id(622), 480, 64, 240),
                },
                // 第四条必然失败：音符不存在。
                Op::ModifyNoteVelocity {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note_id: fixture_id(623),
                    old_vel: 0,
                    new_vel: 1,
                },
            ],
            description: "rollback three applied notes".to_owned(),
        };
        assert!(batch.apply(&mut doc).is_err());
        assert_eq!(
            doc, snapshot,
            "第四条失败必须把前三条已施加的 AddNote 全部回滚"
        );
    }

    #[test]
    fn batch_commit_never_clones_the_whole_document() {
        // 结构断言：Batch 的成功/失败路径都不再出现整份 `doc.clone()`。
        // 旧实现正是这里做整份深拷贝；把这段代码钉住，防止回退。
        let source = include_str!("ops.rs");
        let start = source
            .find("Self::Batch { ops, .. } => {")
            .expect("Batch commit 分支必须存在");
        let rest = &source[start..];
        let end = rest
            .find("/// 按相反顺序回放已成功施加的批量子操作")
            .expect("Batch commit 分支后必须紧跟 rollback_batch");
        let batch_arm = &rest[..end];
        assert!(
            !batch_arm.contains("doc.clone()"),
            "Batch commit 不得整份克隆文档"
        );
        assert!(
            batch_arm.contains("structural_inverse") && batch_arm.contains("rollback_batch"),
            "Batch commit 必须走结构化逆操作回滚"
        );
    }

    /// `crates/yeban-model/../../schemas/<name>`。
    fn schema_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("schemas")
            .join(name)
    }

    /// 解析 `schemas/ops.schema.json`。
    /// ⭐ **按 `enum` 键**取 `origin.oneOf` 里的**单元变体**分支（⛔ **不按下标**）。
    ///
    /// ⚠ 为什么不能写 `oneOf[0]`：`origin.oneOf` 的分支**顺序**不是契约的一部分 ——
    /// 实测（本仓历史）把 `McpEdit` 插到 `oneOf[0]` 位置会让按下标读的判据读到**错的形状**
    /// （`106 passed / 3 failed`）。⭐ 而"挪动时要记得同步下标"**⛔ 不是守卫**：
    /// 顺序一变，按下标读会**静默**取到 `McpProposal`／`McpEdit` 分支，判据却仍绿。
    ///
    /// ⭐ 现在改成**按内容定位**：谁的 `enum` 是数组，谁就是单元枚举分支。
    /// ⚠ **找不到 ⇒ 返回 `None`，调用方必须响亮失败**（第 41 条）——
    /// ⛔ 不许退回"找不到就跳过"，那会让判据永远绿。
    fn origin_unit_enum_branch(schema: &serde_json::Value) -> Option<&serde_json::Value> {
        let branches = schema["properties"]["origin"]["oneOf"].as_array()?;
        assert!(
            !branches.is_empty(),
            "`origin.oneOf` 是空数组 ⇒ 契约损坏或路径变了（⛔ 不是静默跳过）"
        );
        branches.iter().find(|branch| branch["enum"].is_array())
    }

    fn ops_schema() -> serde_json::Value {
        let path = schema_path("ops.schema.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()));
        serde_json::from_str(&text).expect("ops.schema.json 必须是合法 JSON")
    }

    /// 契约里 `op.oneOf[*].required[0]` 声明的变体清单。
    fn schema_op_variant_names() -> std::collections::BTreeSet<String> {
        ops_schema()["properties"]["op"]["oneOf"]
            .as_array()
            .expect("op.oneOf 必须是数组")
            .iter()
            .map(|branch| {
                branch["required"][0]
                    .as_str()
                    .expect("每个分支必须 required 一个变体键")
                    .to_owned()
            })
            .collect()
    }

    /// **本线新增、契约里暂时还没有**的 `Op` 变体（显式欠账清单）。
    ///
    /// `schemas/ops.schema.json` 是**契约**：本线（`line/model-automation`）按工作线纪律
    /// **禁改** `schemas/**`，它由集成者与契约线共同拥有。于是这两个变体此刻只存在于
    /// 枚举里，契约的 `op.oneOf` 仍是 27 个分支。
    ///
    /// 这份清单是**机器校验的欠账**，而不是"把判据放松"：
    /// `op_variants_match_ops_schema_exactly` 断言
    /// `enum − contract == PENDING_CONTRACT_OPS`（且两集合不相交）。因此
    ///
    /// - 契约补上这两个分支 ⇒ 差集变空 ≠ 本清单 ⇒ **判据立刻红并指名"清空本清单"**
    ///   （欠账不会腐烂成静默漂移，也不需要谁记得它）；
    /// - 枚举再多出一个未登记的变体 ⇒ 差集 ≠ 本清单 ⇒ 红；
    /// - 契约少一个分支（枚举有、契约没有、又不在本清单） ⇒ 红。
    ///
    /// 集成者把两个分支加进 `schemas/ops.schema.json` 的 `op.oneOf` 后，
    /// **同时**把这里清成空数组即可（`needs` 里已点名）。
    /// **已清空**：集成者已在 `schemas/ops.schema.json` 的 `op.oneOf` 补上
    /// `SetAutomationLane` / `RemoveAutomationLane`（27 → 29），欠账归零。
    /// 这份清单保留为空数组，是为了让"契约落后于枚举"这件事**仍有地方可登记**
    /// （下一次谁加了变体又来不及改契约，就往这里加一个名字，棘轮会替他记住）。
    /// ⚠ **本轮非空**（第一次重新启用这份欠账）：新增的 `SetAsset` / `RemoveAsset`
    /// 是**资产声明**那两个变体，集成者用 `scripts/dev/gen-ops-schema-branches.py`
    /// 从枚举**现读**并重生成 `properties.op.oneOf` ⇒ 补齐后本清单**必须清空**，
    /// 否则 `op_variants_match_ops_schema_exactly` 会一直红并指名"清空本清单"。
    // ⚠ 已清空（**集成者**在补完契约分支后清）：契约现在**含有** `SetAsset` / `RemoveAsset`
    // ⇒ `enum − contract == ∅` ⇒ 若仍留着这两条，本清单会与差集不等并**指名"清空本清单"**
    // （⭐ 这正是欠账机制的设计: ⭐ 补完即红、⭐ 不靠谁记得）。
    const PENDING_CONTRACT_OPS: [&str; 0] = [];

    /// [`PENDING_CONTRACT_OPS`] 的集合形态。
    fn pending_contract_ops() -> std::collections::BTreeSet<String> {
        PENDING_CONTRACT_OPS
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    }

    /// 每个 `Op` 变体的 JSON 形状必须与 `schemas/ops.schema.json` **一一对应**。
    ///
    /// 这条判据**直接读契约文件**：不再手抄一份变体名清单（第二份事实源会在契约改动后
    /// 变成谎言 —— `project.rs` 里那版手抄表就是前车之鉴）。
    /// 由于契约的每个分支各自 `required` 一个互不相同的键，`oneOf` 的
    /// "恰好匹配一个"在 JSON 层面等价于"`op` 对象恰好 1 个键，且键名 == 变体名"。
    #[test]
    fn op_variants_match_ops_schema_exactly() {
        let contract = schema_op_variant_names();
        let pending = pending_contract_ops();
        assert!(
            contract.is_disjoint(&pending),
            "契约已经补上了 {pending:?} 中的分支 —— 请把 PENDING_CONTRACT_OPS 清空, \
             否则这条判据会一直假装契约仍缺这两个变体"
        );
        // ⚠ **计数不写死**（负责人 2026-10-14 授权：纯计数类断言放开、功能优先）。
        // 「契约 ↔ 枚举」的**集合相等**已由 `every_op_variant_is_declared_in_the_contract`
        // 与 `op_variants_match_ops_schema_exactly` 保证 ⇒ 把 34 写在这里是**冗余**，
        // 而且每加一个 `Op` 就要改一次（本会话已因此级联过两次）。
        // 这里只留**防空**：解析失灵必须**响亮失败**（台账第 41 条），⛔ 不许静默通过。
        assert!(
            !contract.is_empty(),
            "op.oneOf 解析出 0 个变体 ⇒ 解析失灵或契约损坏: {contract:?}"
        );

        let mut implemented: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for op in showcase_ops() {
            let name = op.name();
            implemented.insert(name.to_owned());
            let value = serde_json::to_value(&op).expect("serialize");
            let object = value.as_object().expect("externally tagged object");
            assert_eq!(
                object.len(),
                1,
                "{name} 必须是单键外部标签 (oneOf 恰好匹配一个)"
            );
            assert!(object.contains_key(name), "{name} 的 JSON 键必须同名");
            let back: Op = serde_json::from_value(value).expect("deserialize");
            assert_eq!(back, op, "{name} 必须能往返");
        }
        assert_eq!(
            implemented,
            contract
                .union(&pending)
                .cloned()
                .collect::<std::collections::BTreeSet<String>>(),
            "实现必须与 schemas/ops.schema.json 的 op.oneOf **加上显式欠账 {}** 一一对应",
            PENDING_CONTRACT_OPS.len()
        );
    }

    /// **枚举全集**必须与契约一致 —— 补上 `op_variants_match_ops_schema_exactly` 的盲区。
    ///
    /// 为什么需要这条：那条判据比较的是 `showcase_ops()` 与契约。
    /// 于是"给 `Op` 加了一个变体，但既没加进 `showcase_ops()` 也没加进契约"这种情况
    /// **两边都看不见，判据全绿** —— 而它恰恰是最危险的漂移
    /// （`line/tools-domain` 实测：`Op` 全集缺 `AddClip`/`AddRoutingNode` 等 4 个变体，
    /// 导致规范 §7.2 的"声部连接"在操作日志层**不可表达**，而所有判据都是绿的）。
    ///
    /// 做法：`name()` 里的 `match self` 是**穷举**的（少一个变体就编译不过），
    /// 因此从源码里抽取 `Self::<Variant>` 就是枚举全集 —— 这是不用过程宏也能拿到全集的唯一办法。
    #[test]
    fn every_op_variant_is_declared_in_the_contract() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ops.rs"),
        )
        .expect("读取 ops.rs");
        // ⚠ 读入后**立刻归一到 LF**（Windows 工作树是 CRLF ⇒ 多行锚点会找不到）。
        let source = normalize_lf(&raw);
        // ⭐ 用**花括号配对**取代 `find("\n    }")`：同时免疫 CRLF 与缩进。
        let body = braced_body_after(&source, "pub const fn name(&self)");
        let mut declared: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for chunk in body.split("Self::").skip(1) {
            let name: String = chunk
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if !name.is_empty() {
                declared.insert(name);
            }
        }
        let contract = schema_op_variant_names();
        let pending = pending_contract_ops();
        // 双向漂移都必须红。唯一的**显式**例外是 PENDING_CONTRACT_OPS（本线禁改
        // `schemas/**` 造成的已知欠账）：差集必须**恰好等于**那份清单，
        // 多一个、少一个、或契约补上后没清空清单，都会在这里变红。
        assert_eq!(
            declared
                .difference(&contract)
                .cloned()
                .collect::<std::collections::BTreeSet<String>>(),
            pending,
            "枚举里多出来的变体必须**恰好**是 PENDING_CONTRACT_OPS;\n\
             若契约已补齐, 请把该清单清空;\n\
             只在枚举里而契约缺失: {:?}",
            declared.difference(&contract).collect::<Vec<_>>(),
        );
        assert!(
            contract.difference(&declared).next().is_none(),
            "只在契约里而枚举缺失: {:?}",
            contract.difference(&declared).collect::<Vec<_>>(),
        );
    }

    /// **枚举全集**（测试里的单一事实源）：`OpOrigin` 的每一个变体。
    ///
    /// 手写是因为 Rust 没有反射；完整性由
    /// [`Self::declared_origin_variant_names`]（源码扫描）在
    /// `origin_wire_shape_is_frozen_byte_for_byte` 里机械对齐。
    fn all_origin_variants() -> Vec<OpOrigin> {
        vec![
            OpOrigin::UserUi,
            OpOrigin::MidiInput,
            OpOrigin::McpProposal {
                proposal_id: fixture_id(1),
                agent_name: "claude".to_owned(),
            },
            OpOrigin::McpEdit {
                agent_name: "yeban-mcp".to_owned(),
            },
            OpOrigin::UndoRedo,
            OpOrigin::AutomationRecord,
            OpOrigin::Import,
            OpOrigin::Migration,
        ]
    }

    /// 从**源码文本**里抽取 `pub enum OpOrigin` 的全部变体名。
    ///
    /// 为什么扫源码：`OpOrigin` **没有**任何穷举 `match`（它只被 serde 派生消费），
    /// 所以拿不到"编译器保证的全集"。这里用与
    /// `every_op_variant_is_declared_in_the_contract` 同族的做法：只认**第一层**
    /// （`depth == 1`）的标识符 —— 于是 `McpProposal { proposal_id: ... }` 的载荷键
    /// 不会被误当成变体，文档注释整行跳过。
    fn declared_origin_variant_names() -> std::collections::BTreeSet<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ops.rs");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()));
        let start = source
            .find("pub enum OpOrigin {")
            .expect("找到 OpOrigin 枚举");
        let mut depth: i32 = 0;
        let mut in_comment = false;
        let mut current = String::new();
        let mut declared = std::collections::BTreeSet::new();
        for ch in source[start..].chars() {
            if in_comment {
                if ch == '\n' {
                    in_comment = false;
                }
                continue;
            }
            match ch {
                '/' => {
                    in_comment = true;
                    continue;
                }
                '{' => {
                    depth += 1;
                    current.clear();
                    continue;
                }
                '}' => {
                    depth -= 1;
                    current.clear();
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                _ => {}
            }
            if depth != 1 {
                continue;
            }
            if current.is_empty() {
                if ch.is_ascii_uppercase() {
                    current.push(ch);
                }
            } else if ch.is_ascii_alphanumeric() || ch == '_' {
                current.push(ch);
            } else {
                declared.insert(std::mem::take(&mut current));
            }
        }
        declared
    }

    /// **枚举有、契约 `origin.oneOf` 还没有**的对象标签（显式欠账清单）。
    ///
    /// 与 `PENDING_CONTRACT_OPS` 同一族的机械欠账：`schemas/**` 由契约线独占、
    /// 本线禁改 ⇒ `OpOrigin::McpEdit` 此刻只存在于枚举里。判据
    /// `origin_variants_match_ops_schema_origin_one_of` 断言
    /// "枚举的对象标签 − 契约的对象标签 **恰好等于**这份清单"，因此
    ///
    /// - 契约补上 `McpEdit` 分支 ⇒ 差集变空 ≠ 本清单 ⇒ **立刻红并指名清空本清单**；
    /// - 谁再往枚举里加一个对象标签而没登记 ⇒ 红；
    /// - 契约多出一个枚举里没有的对象分支 ⇒ 红。
    ///
    /// **已清空**：`line/origin-contract` 已在 `schemas/ops.schema.json` 的
    /// `origin.oneOf` 末尾补上 `McpEdit` 对象分支（`additionalProperties: false`，
    /// 只许 `agent_name`），并追平了 `docs/ledger/origin-contract-notes.md` 里的三处改动。
    /// 与 `PENDING_CONTRACT_OPS` 一样保留**空数组**：下一次谁在枚举里加了对象标签
    /// 又来不及改契约，就往这里加一个名字，棘轮会替他记住。
    /// 给契约线的请求原文见 `docs/ledger/op-origin-mcp-notes.md` 的 needs 节。
    const PENDING_CONTRACT_ORIGINS: [&str; 0] = [];

    /// [`PENDING_CONTRACT_ORIGINS`] 的集合形态。
    fn pending_contract_origins() -> std::collections::BTreeSet<String> {
        PENDING_CONTRACT_ORIGINS
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    }

    /// 每个 `OpOrigin` 变体的**线上字节**必须逐字节冻住（既有语义一字不改）。
    ///
    /// 这是"新增变体不得顺手改动任何既有变体"的机械钉：重命名、加字段、改标签都会
    /// 在这里变红。它同时是"枚举全集"的棘轮 —— 冻结表必须与源码里的变体**恰好**
    /// 一一对应（多一个没登记 ⇒ 红；登记了但枚举里没有 ⇒ 红）。
    #[test]
    fn origin_wire_shape_is_frozen_byte_for_byte() {
        let frozen: [(&str, OpOrigin, &str); 8] = [
            ("UserUi", OpOrigin::UserUi, "\"UserUi\""),
            ("MidiInput", OpOrigin::MidiInput, "\"MidiInput\""),
            (
                "McpProposal",
                OpOrigin::McpProposal {
                    proposal_id: fixture_id(1),
                    agent_name: "claude".to_owned(),
                },
                "{\"McpProposal\":{\"proposal_id\":\"01J8ZQ00000000000000000001\",\
                 \"agent_name\":\"claude\"}}",
            ),
            (
                "McpEdit",
                OpOrigin::McpEdit {
                    agent_name: "yeban-mcp".to_owned(),
                },
                "{\"McpEdit\":{\"agent_name\":\"yeban-mcp\"}}",
            ),
            ("UndoRedo", OpOrigin::UndoRedo, "\"UndoRedo\""),
            (
                "AutomationRecord",
                OpOrigin::AutomationRecord,
                "\"AutomationRecord\"",
            ),
            ("Import", OpOrigin::Import, "\"Import\""),
            ("Migration", OpOrigin::Migration, "\"Migration\""),
        ];
        let mut frozen_names = std::collections::BTreeSet::new();
        for (name, origin, wire) in &frozen {
            frozen_names.insert((*name).to_owned());
            assert_eq!(
                serde_json::to_string(origin).expect("serialize"),
                *wire,
                "`{name}` 的线上字节变了 —— 既有来源变体的语义**不许**被顺手改动"
            );
            let back: OpOrigin = serde_json::from_str(wire).expect("deserialize");
            assert_eq!(&back, origin);
        }
        assert_eq!(
            frozen_names,
            declared_origin_variant_names(),
            "冻结表必须覆盖 `OpOrigin` 的**全部**变体：新增变体要在这里补一行, \
             并在 PENDING_CONTRACT_ORIGINS 里登记契约欠账"
        );
    }

    /// ⭐ **顺序无关的证明**（内存 JSON，⛔ 不碰 `schemas/**`）：把带 `enum` 的分支
    /// **挪到末尾**（模拟"有人插一个分支到前面"）⇒ 按内容定位仍取到**同一批**单元变体，
    /// ⭐ 而同一份内存文档若按**下标 `[0]`** 读会取到 `McpProposal`（⛔ 不是 enum）。
    ///
    /// ⚠ 存在理由：`origin.oneOf` 的分支顺序**不是契约**，而按下标读的那两处会**静默**
    /// 取错分支（历史实测 `106 passed / 3 failed`）⇒ "挪动时记得同步下标"⛔ 不是守卫。
    ///
    /// ⚠ 实测教训（本判据第一版）：`serde_json::json!` 会**移动**它的操作数 ⇒ 同一批
    /// `Value` 不能在两个 `json!` 之间复用（第二处会拿到 `Null`，让判据假红）。
    /// 这里用**独立的字面构造**，⛔ 不共享变量。
    #[test]
    fn origin_unit_branch_is_found_regardless_of_branch_order() {
        let wrap = |one_of: serde_json::Value| serde_json::json!({"properties": {"origin": {"oneOf": one_of}}});
        let unit_literal = || serde_json::json!({"enum": ["UserUi", "MidiInput", "UndoRedo"]});
        let proposal_literal = || serde_json::json!({"required": ["McpProposal"]});
        let mcp_edit_literal = || serde_json::json!({"required": ["McpEdit"]});

        // 契约现状：enum 分支在 `[0]`。
        let as_declared = wrap(serde_json::json!([
            unit_literal(),
            proposal_literal(),
            mcp_edit_literal()
        ]));
        // ⭐ 变异：把 enum 分支挪到**末尾**（= 有人插了一个分支到前面）。
        let reordered = wrap(serde_json::json!([
            proposal_literal(),
            mcp_edit_literal(),
            unit_literal()
        ]));

        let from_declared = origin_unit_enum_branch(&as_declared).expect("现状必须找得到");
        let from_reordered = origin_unit_enum_branch(&reordered).expect("挪动后仍必须找得到");
        assert_eq!(
            from_declared["enum"], from_reordered["enum"],
            "按**内容**定位必须与分支顺序无关"
        );
        assert_eq!(
            from_reordered["enum"],
            serde_json::json!(["UserUi", "MidiInput", "UndoRedo"]),
            "挪动之后取到的必须仍是**单元变体**那一支"
        );

        // ⭐ 反证：同一份挪动后的文档，若按**下标 [0]** 读会取到 `McpProposal`（⛔ 不是 enum）。
        let by_index = &reordered["properties"]["origin"]["oneOf"][0];
        assert!(
            by_index["enum"].is_null(),
            "证明：按 `[0]` 读挪动后的文档取到的**不是** enum 分支（旧写法的失效形态）"
        );
        assert_eq!(
            by_index["required"][0], "McpProposal",
            "证明：按下标读到的确实是 `McpProposal` 分支"
        );

        // ⭐ 防空（第 41 条）：没有 enum 分支 ⇒ 返回 None（调用方随之响亮失败）。
        let no_enum = wrap(serde_json::json!([proposal_literal(), mcp_edit_literal()]));
        assert!(
            origin_unit_enum_branch(&no_enum).is_none(),
            "没有 enum 分支时必须返回 None（⛔ 不静默给空表）"
        );
        // 空 `oneOf` ⇒ 必须**响亮失败**（panic），⛔ 不是静默跳过。
        let empty = wrap(serde_json::json!([]));
        let panicked = std::panic::catch_unwind(|| origin_unit_enum_branch(&empty).is_some());
        assert!(panicked.is_err(), "空 `oneOf` 必须响亮失败（第 41 条）");
    }

    /// `OpOrigin` 的两种形状必须与契约的 `origin.oneOf` 对应（ADR-0001 D13）。
    #[test]
    fn origin_variants_match_ops_schema_origin_one_of() {
        let schema = ops_schema();
        let unit_names: std::collections::BTreeSet<String> = origin_unit_enum_branch(&schema)
            .expect("origin.oneOf 里必须有一个带 `enum` 的分支（单元变体）")["enum"]
            .as_array()
            .expect("带 `enum` 的那个 `origin.oneOf` 分支必须是数组")
            .iter()
            .map(|name| name.as_str().expect("enum 元素是字符串").to_owned())
            .collect();

        let mut serialized_units: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        let mut serialized_objects: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        for origin in all_origin_variants() {
            let value = serde_json::to_value(&origin).expect("serialize");
            match &value {
                serde_json::Value::String(name) => {
                    serialized_units.insert(name.clone());
                }
                serde_json::Value::Object(object) => {
                    assert_eq!(object.len(), 1, "外部标签必须是单键对象: {value}");
                    serialized_objects.insert(object.keys().next().expect("唯一键").clone());
                }
                other => panic!("OpOrigin 只能序列化为纯字符串或单键对象, 实际 {other}"),
            }
            let back: OpOrigin = serde_json::from_value(value).expect("deserialize");
            assert_eq!(back, origin);
        }
        assert_eq!(
            serialized_units, unit_names,
            "单元来源变体必须与契约 origin.oneOf[0].enum 一一对应"
        );

        // 对象分支：契约里每个对象分支的 `required` 就是它的标签。
        let contract_objects: std::collections::BTreeSet<String> =
            schema["properties"]["origin"]["oneOf"]
                .as_array()
                .expect("origin.oneOf 必须是数组")
                .iter()
                .filter_map(|branch| branch.get("required").and_then(serde_json::Value::as_array))
                .flat_map(|required| {
                    required
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .collect();
        let pending = pending_contract_origins();
        assert!(
            contract_objects.is_disjoint(&pending),
            "契约已经补上了 {pending:?} 里的对象分支 —— 请把 PENDING_CONTRACT_ORIGINS 清空"
        );
        assert_eq!(
            serialized_objects
                .difference(&contract_objects)
                .cloned()
                .collect::<std::collections::BTreeSet<String>>(),
            pending,
            "枚举里多出来的对象标签必须**恰好**是 PENDING_CONTRACT_ORIGINS;\n\
             若契约已补齐, 请把该清单清空;\n\
             只在枚举里而契约缺失: {:?}",
            serialized_objects
                .difference(&contract_objects)
                .collect::<Vec<_>>(),
        );
        assert!(
            contract_objects
                .difference(&serialized_objects)
                .next()
                .is_none(),
            "只在契约里而枚举缺失的对象标签: {:?}",
            contract_objects
                .difference(&serialized_objects)
                .collect::<Vec<_>>(),
        );

        // McpProposal 必须落在契约的第二个分支：外部标签对象 + 恰好两个载荷键。
        let proposal = serde_json::to_value(OpOrigin::McpProposal {
            proposal_id: fixture_id(1),
            agent_name: "claude".to_owned(),
        })
        .expect("serialize");
        let object = proposal.as_object().expect("McpProposal 必须是对象");
        assert_eq!(object.len(), 1, "McpProposal 必须是单键外部标签");
        let payload = object
            .get("McpProposal")
            .and_then(serde_json::Value::as_object)
            .expect("载荷必须是对象");
        let contract_payload: std::collections::BTreeSet<String> =
            schema["properties"]["origin"]["oneOf"][1]["properties"]["McpProposal"]["required"]
                .as_array()
                .expect("契约必须声明 McpProposal 的 required")
                .iter()
                .map(|key| key.as_str().expect("键名是字符串").to_owned())
                .collect();
        let actual_payload: std::collections::BTreeSet<String> = payload.keys().cloned().collect();
        assert_eq!(actual_payload, contract_payload);
    }

    /// `McpEdit` 的载荷形状必须与契约分支**逐字段**一致（任务书判据 ①③）。
    ///
    /// 为什么单开一条判据，而不是并进上面那条：
    /// `origin_variants_match_ops_schema_origin_one_of` 只把对象分支当作**标签**核对
    /// （`oneOf[*].required[0]` 的集合差），它对"标签带的载荷"只有一处硬编码检查 ——
    /// 而且只查 `McpProposal`（`oneOf[1].properties.McpProposal.required`，只看键集合，
    /// 不看 `additionalProperties`，也不看类型）。于是契约若被写成
    /// `{"McpEdit": {"type": "object"}}`（没有 `required`、没有
    /// `additionalProperties: false`），上面那条**依然全绿** —— 而契约 ① 的牙齿正是
    /// "只许 `agent_name`"。本判据：
    ///
    /// 1. 按**标签名**定位分支（不写下标 —— 上面那条按下标读契约的教训见本模块头部：
    ///    把新分支插到 `oneOf[0]` 位置实测 106 passed / 3 failed，两条判据读到错的形状）；
    /// 2. 分支与载荷**两处** `additionalProperties` 都必须为 `false`；
    /// 3. `serde_json` 实测载荷的键集合 == 契约载荷的 `required` == 契约载荷声明的
    ///    `properties`（三个集合相等 ⇒ 既没有"实现多写一个字段"，也没有"契约声明了
    ///    一个实现不写的字段"）；
    /// 4. 值的类型也与契约一致（`string`），并能往返。
    #[test]
    fn mcp_edit_origin_shape_matches_its_contract_branch() {
        let origin = OpOrigin::McpEdit {
            agent_name: "yeban-mcp".to_owned(),
        };
        let value = serde_json::to_value(&origin).expect("serialize");
        assert_eq!(
            serde_json::to_string(&origin).expect("serialize"),
            "{\"McpEdit\":{\"agent_name\":\"yeban-mcp\"}}",
            "McpEdit 的线上字节（serde_json 实测）必须与契约分支允许的形状一致"
        );

        let schema = ops_schema();
        let branch = schema["properties"]["origin"]["oneOf"]
            .as_array()
            .expect("origin.oneOf 必须是数组")
            .iter()
            .find(|branch| branch["required"][0].as_str() == Some("McpEdit"))
            .expect("契约必须有一个 `required` 恰好是 [\"McpEdit\"] 的对象分支");
        assert_eq!(branch["type"], "object", "McpEdit 必须是外部标签对象分支");
        assert_eq!(
            branch["required"],
            serde_json::json!(["McpEdit"]),
            "分支的标签键必须恰好是 McpEdit"
        );
        assert_eq!(
            branch["additionalProperties"],
            serde_json::json!(false),
            "分支只许 `McpEdit` 一个键（additionalProperties: false，不许放宽）"
        );

        let payload = &branch["properties"]["McpEdit"];
        assert_eq!(
            payload["additionalProperties"],
            serde_json::json!(false),
            "McpEdit 载荷只许 `agent_name` 一个字段（additionalProperties: false，不许放宽）"
        );
        assert_eq!(
            payload["required"],
            serde_json::json!(["agent_name"]),
            "McpEdit 载荷必须 required 恰好 [`agent_name`]"
        );
        // 载荷字段的**形状**（名字 → 类型）必须恰好是 `{agent_name: string}`。
        // 只比"名字 + type"，不比整段子 schema：`description` 是给人看的文档，
        // 不改变线上形状（`McpProposal.proposal_id` 同样带 description）。
        let contract_types: std::collections::BTreeMap<String, String> = payload["properties"]
            .as_object()
            .expect("契约必须声明载荷的 properties")
            .iter()
            .map(|(name, spec)| {
                (
                    name.clone(),
                    spec["type"]
                        .as_str()
                        .expect("每个载荷字段都要声明 type")
                        .to_owned(),
                )
            })
            .collect();
        assert_eq!(
            contract_types,
            std::collections::BTreeMap::from([("agent_name".to_owned(), "string".to_owned())]),
            "McpEdit 载荷声明的字段形状必须恰好是「一个 string 型的 agent_name」"
        );

        let object = value.as_object().expect("McpEdit 必须是单键外部标签对象");
        assert_eq!(object.len(), 1, "McpEdit 必须是单键外部标签: {value}");
        let serialized_payload = object
            .get("McpEdit")
            .and_then(serde_json::Value::as_object)
            .expect("载荷必须是对象");
        let serialized_keys: std::collections::BTreeSet<String> =
            serialized_payload.keys().cloned().collect();
        let contract_required: std::collections::BTreeSet<String> = payload["required"]
            .as_array()
            .expect("契约必须声明载荷的 required")
            .iter()
            .map(|key| key.as_str().expect("键名是字符串").to_owned())
            .collect();
        let contract_declared: std::collections::BTreeSet<String> = payload["properties"]
            .as_object()
            .expect("契约必须声明载荷的 properties")
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            serialized_keys, contract_required,
            "serde 实测载荷键必须与契约 required **逐字段一致**（实测输出 {value}）"
        );
        assert_eq!(
            contract_declared, contract_required,
            "契约声明的载荷字段必须与 required 一致（不许声明一个谁都不会写的字段）"
        );
        assert!(
            serialized_payload["agent_name"].is_string(),
            "agent_name 必须是字符串（契约 type: string），实际 {value}"
        );

        let back: OpOrigin = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, origin, "McpEdit 必须能往返");
    }

    #[test]
    fn origin_variants_round_trip() {
        for origin in all_origin_variants() {
            let json = serde_json::to_string(&origin).expect("serialize");
            let back: OpOrigin = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, origin);
        }
        let stamped = StampedOp::user_ui(42, showcase_ops()[0].clone());
        let json = serde_json::to_string(&stamped).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse");
        for key in ["origin", "timestamp", "op"] {
            assert!(value.get(key).is_some(), "StampedOp 缺键 {key}");
        }
        let back: StampedOp = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, stamped);
    }

    /// 来源标签**不得**影响 Op 的施加/撤销语义：同一个 op 换成 `McpEdit` 之后，
    /// 施加与逆操作的结果必须与 `UserUi` 来源**逐字节相同**。
    ///
    /// 这是任务书判据 ③ 的模型侧那一半：新增变体不可能让撤销/重做"失配"，
    /// 因为 `origin` 只出现在 `StampedOp` 的信封上，逆操作只看 `op` 本体。
    #[test]
    fn the_new_origin_variant_never_changes_an_op_or_its_inverse() {
        let f = fixture();
        let op = Op::AddNote {
            track_id: f.lead,
            clip_id: f.clip,
            note: MidiNote::new(fixture_id(700), 480, 64, 240),
        };
        let mcp_edit = || OpOrigin::McpEdit {
            agent_name: "yeban-mcp".to_owned(),
        };
        let mut by_ui = fixture_document();
        let mut by_mcp = fixture_document();
        StampedOp::new(OpOrigin::UserUi, 42, op.clone())
            .apply(&mut by_ui)
            .expect("apply ui");
        StampedOp::new(mcp_edit(), 42, op.clone())
            .apply(&mut by_mcp)
            .expect("apply mcp");
        assert_eq!(by_ui, by_mcp, "来源标签不得改变工程内容");
        assert_ne!(by_mcp, fixture_document(), "前提: 施加确实改了工程");

        StampedOp::new(OpOrigin::UserUi, 42, op.clone())
            .apply_inverse(&mut by_ui)
            .expect("inverse ui");
        StampedOp::new(mcp_edit(), 42, op)
            .apply_inverse(&mut by_mcp)
            .expect("inverse mcp");
        assert_eq!(by_ui, by_mcp, "逆操作不得因来源标签而不同");
        assert_eq!(by_ui, fixture_document(), "逆操作必须精确还原");
    }

    #[test]
    fn stale_payloads_are_rejected_before_mutating() {
        let f = fixture();
        let mut doc = fixture_document();
        let snapshot = doc.clone();

        let stale_delete = Op::DeleteNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            previous_note: MidiNote::new(f.note, 0, 61, 480),
        };
        assert_eq!(
            stale_delete.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "DeleteNote" })
        );

        let stale_velocity = Op::ModifyNoteVelocity {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            old_vel: 99,
            new_vel: 50,
        };
        assert_eq!(
            stale_velocity.apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "ModifyNoteVelocity"
            })
        );
        assert_eq!(doc, snapshot, "失败的 apply 绝不能改文档");
    }

    /// "旧值必须与文档现值**逐位**相同"是几个入口（`SetParam` / `SetMacro` /
    /// `SetMacroMappings`（列表逐项相等）/
    /// `SetRoutingGain`）共用的契约，而 `-0.0` 与 `+0.0` 的**位**不同。
    ///
    /// 实测：把 `left.to_bits() == right.to_bits()` 换成 `left == right` 时，全仓判据
    /// 保持全绿 —— 既有判据只用正数与 `NaN` 探过"不相等"，从没有用**符号零**探过
    /// "位不同但 `==` 相等"的那一格；而同载荷的 `NaN` 在 `==` 下也变成"不相等"。
    #[test]
    fn same_f32_is_bitwise_so_signed_zero_and_nan_payloads_are_not_equal() {
        assert!(same_f32(0.0, 0.0));
        assert!(same_f32(-0.0, -0.0));
        assert!(!same_f32(0.0, -0.0), "-0.0 与 +0.0 逐位不同, 必须判为不同");
        assert!(!same_f32(-0.0, 0.0));
        // 同一个 NaN 位模式必须逐位相等（`==` 会把它判成不相等）。
        assert!(same_f32(f32::NAN, f32::NAN));
        assert!(!same_f32(f32::NAN, 1.0));
        // 一个 ULP 也必须不同。
        assert!(!same_f32(1.0, f32::from_bits(1.0_f32.to_bits() + 1)));
        // `Option` 形态走同一把尺子（`SetRoutingGain` 用它）。
        assert!(same_optional_f32(None, None));
        assert!(!same_optional_f32(None, Some(0.0)));
        assert!(!same_optional_f32(Some(0.0), Some(-0.0)));
    }

    /// 音高平移的合法区间是**闭区间** `0..=127`：上端点 127 必须可达。
    ///
    /// 实测：把 `(0..=127).contains(&shifted)` 改成 `(0..127)` 时，全仓判据保持全绿
    /// —— 既有判据只钉住"越界（`delta_pitch = 100`）被拒"这一侧，于是"最高音再也
    /// 移不到"这个缺陷没有任何判据看得见。
    #[test]
    fn moving_a_note_onto_the_top_pitch_is_accepted() {
        assert_eq!(shifted_pitch(0, 0), Some(0));
        assert_eq!(shifted_pitch(127, 0), Some(127));
        assert_eq!(shifted_pitch(127, 1), None);
        assert_eq!(shifted_pitch(0, -1), None);

        let f = fixture();
        let mut doc = fixture_document();
        let pitch = doc.note(&f.clip, &f.note).expect("音符存在").pitch;
        assert_eq!(pitch, 60, "夹具的音高变了, 本判据的增量要跟着改");
        let to_top = Op::MoveNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            delta_tick: 0,
            delta_pitch: i8::try_from(i16::from(127_u8) - i16::from(pitch)).expect("差值在 i8 内"),
        };
        to_top.apply(&mut doc).expect("移到音高 127 必须被接受");
        assert_eq!(doc.note(&f.clip, &f.note).expect("音符存在").pitch, 127);

        let beyond = Op::MoveNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            delta_tick: 0,
            delta_pitch: 1,
        };
        assert_eq!(
            beyond.apply(&mut doc),
            Err(ModelError::PitchOutOfRange { value: 127 }),
            "127 之上必须被拒"
        );
    }

    /// `SetParam` **永不**接受发送增益目标：那条路径必须用 `SetRoutingGain`
    /// （否则 `Option<f32>` 的"`None` = 单位增益"语义会被压平）。
    ///
    /// 实测：把 `read_param` 的 `SendGain` 分支改成 `Ok(0.0)` 时，全仓判据保持全绿
    /// —— 既有判据用的 `old_val` 恰好是 `0.0`，于是前置条件放行后由 `write_param`
    /// 报出同一个错误码，"两处守卫"里少掉一处也看不出来。这里用一个**陈旧的**
    /// `old_val`，于是唯一的拒绝理由只能是目标不适用。
    #[test]
    fn set_param_never_edits_send_gain_even_with_a_stale_old_value() {
        let f = fixture();
        let mut doc = fixture_document();
        let snapshot = doc.clone();
        let send_gain = Op::SetParam {
            target: AutomationTarget::SendGain {
                track_id: f.lead,
                edge_id: f.edge,
            },
            old_val: 1.0,
            new_val: 0.0,
        };
        assert!(matches!(
            send_gain.apply(&mut doc),
            Err(ModelError::AutomationTargetNotApplicable { .. })
        ));
        assert_eq!(doc, snapshot, "被拒之后文档必须逐字节不动");
    }

    #[test]
    fn out_of_range_payloads_are_rejected() {
        let f = fixture();
        let mut doc = fixture_document();

        let bad_velocity = Op::ModifyNoteVelocity {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            old_vel: 100,
            new_vel: 200,
        };
        assert_eq!(
            bad_velocity.apply(&mut doc),
            Err(ModelError::VelocityOutOfRange { value: 200 })
        );

        let bad_pitch = Op::MoveNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            delta_tick: 0,
            delta_pitch: 100,
        };
        assert_eq!(
            bad_pitch.apply(&mut doc),
            Err(ModelError::PitchOutOfRange { value: 60 })
        );

        let underflow = Op::MoveNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            delta_tick: -1,
            delta_pitch: 0,
        };
        assert_eq!(
            underflow.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveNote" })
        );

        let bad_cutoff = Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: f.lead,
                slot_index: 0,
                param_index: 0,
            },
            old_val: 1200.0,
            new_val: f32::INFINITY,
        };
        assert!(matches!(
            bad_cutoff.apply(&mut doc),
            Err(ModelError::NonFiniteValue { .. })
        ));

        let bad_slot = Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: f.lead,
                slot_index: 7,
                param_index: 0,
            },
            old_val: 0.0,
            new_val: 0.0,
        };
        assert!(matches!(
            bad_slot.apply(&mut doc),
            Err(ModelError::DeviceSlotOutOfRange { index: 7, .. })
        ));

        let send_gain = Op::SetParam {
            target: AutomationTarget::SendGain {
                track_id: f.lead,
                edge_id: f.edge,
            },
            old_val: 0.0,
            new_val: -3.0,
        };
        assert!(matches!(
            send_gain.apply(&mut doc),
            Err(ModelError::AutomationTargetNotApplicable { .. })
        ));

        let bad_macro = Op::SetMacro {
            track_id: f.lead,
            macro_index: 0,
            old_val: 0.5,
            new_val: 1.5,
        };
        assert_eq!(
            bad_macro.apply(&mut doc),
            Err(ModelError::MacroValueOutOfRange { value: 1.5 })
        );

        let bad_pan = Op::SetParam {
            target: AutomationTarget::TrackPan { track_id: f.lead },
            old_val: -0.25,
            new_val: 2.0,
        };
        assert_eq!(
            bad_pan.apply(&mut doc),
            Err(ModelError::PanOutOfRange { value: 2.0 })
        );

        assert_eq!(doc, fixture_document(), "全部失败路径都不得改文档");
    }

    #[test]
    fn removing_the_master_bus_track_is_refused() {
        let f = fixture();
        let mut doc = fixture_document();
        let op = Op::RemoveTrack {
            track_id: f.master,
            previous_track: doc.tracks[&f.master].clone(),
            previous_index: None,
            previous_routing_node: false,
            previous_routing_edges: Vec::new(),
        };
        assert_eq!(
            op.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "RemoveTrack" })
        );
    }

    /// `Op::MoveTrack`：应用 + 逆操作 + 撤销（`apply_inverse`）+ 边界 + 旧工程不变。
    #[test]
    fn move_track_applies_inverts_and_rejects_the_boundaries() {
        let f = fixture();
        let mut doc = fixture_document();
        // 夹具显示顺序：lead（`0`）→ bass（`1`）；主总线不参与。
        assert_eq!(doc.display_track_ids(), vec![f.lead, f.bass]);

        let forward = Op::MoveTrack {
            track_id: f.lead,
            old_index: 0,
            new_index: 1,
        };
        forward.apply(&mut doc).expect("lead 0→1 必须成功");
        assert_eq!(doc.display_track_ids(), vec![f.bass, f.lead]);
        // 第一次移动物化了整表（空表 ⇒ 写出），且表里只有两条非主总线轨。
        assert_eq!(doc.track_order, vec![f.bass, f.lead]);
        doc.validate().expect("移完的文档必须合法");

        // 逆操作精确还原（含空表还原：移回默认顺序 ⇒ 表清回空）。
        let inverse = forward.invert(&doc).expect("求逆");
        assert_eq!(
            inverse,
            Op::MoveTrack {
                track_id: f.lead,
                old_index: 1,
                new_index: 0,
            }
        );
        inverse.apply(&mut doc).expect("逆操作必须成功");
        assert_eq!(
            doc,
            fixture_document(),
            "逆操作必须精确还原（含 track_order 清空）"
        );

        // `apply_inverse` 与 `invert + apply` 等价。
        let mut staged = fixture_document();
        forward.apply(&mut staged).expect("apply");
        forward.apply_inverse(&mut staged).expect("apply_inverse");
        assert_eq!(staged, fixture_document());

        // 边界：首轨上移 / 末轨下移是空操作 ⇒ 前置条件拒绝，文档一位不动。
        let mut doc = fixture_document();
        let up_from_top = Op::MoveTrack {
            track_id: f.lead,
            old_index: 0,
            new_index: 0,
        };
        assert_eq!(
            up_from_top.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveTrack" })
        );
        let down_from_bottom = Op::MoveTrack {
            track_id: f.bass,
            old_index: 1,
            new_index: 1,
        };
        assert_eq!(
            down_from_bottom.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveTrack" })
        );
        let out_of_range = Op::MoveTrack {
            track_id: f.lead,
            old_index: 0,
            new_index: 2,
        };
        assert_eq!(
            out_of_range.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveTrack" })
        );
        // 陈旧的 old_index（重放同一条 op）⇒ 拒绝，文档逐位不动。
        forward.apply(&mut doc).expect("第一遍成功");
        assert_eq!(
            forward.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveTrack" })
        );
        // 主总线移不得。
        let master = Op::MoveTrack {
            track_id: f.master,
            old_index: 0,
            new_index: 1,
        };
        assert_eq!(
            master.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveTrack" })
        );
        // 不存在的轨 ⇒ TrackNotFound（前置条件的 `doc.track` 一臂）。
        let ghost = Op::MoveTrack {
            track_id: fixture_id(999),
            old_index: 0,
            new_index: 1,
        };
        assert_eq!(
            ghost.apply(&mut doc),
            Err(ModelError::TrackNotFound {
                id: fixture_id(999)
            })
        );
    }

    /// `T-FIX-2004531`：三轨自定义顺序删中间轨、撤销后顺序逐位恢复（含 `MoveTrack` 同款归正逻辑）。
    #[test]
    fn remove_track_undo_restores_custom_track_order() {
        let f = fixture();
        let mut doc = fixture_document();
        let pad_id = fixture_id(30);
        assert!(f.lead < f.bass && f.bass < pad_id);

        Op::AddTrack {
            track: TrackV3 {
                id: pad_id,
                name: "Pad".to_owned(),
                ..TrackV3::default()
            },
            index: None,
        }
        .apply(&mut doc)
        .expect("新增第三轨");
        assert_eq!(doc.display_track_ids(), vec![f.lead, f.bass, pad_id]);

        // 1. 构造三轨自定义顺序 `[pad, lead, bass]`（把 pad 从下标 2 移到下标 0）。
        Op::MoveTrack {
            track_id: pad_id,
            old_index: 2,
            new_index: 0,
        }
        .apply(&mut doc)
        .expect("重排为 [pad, lead, bass]");
        assert_eq!(doc.display_track_ids(), vec![pad_id, f.lead, f.bass]);
        assert_eq!(doc.track_order, vec![pad_id, f.lead, f.bass]);
        let before_remove = doc.clone();

        // 2. 删除中间轨 `lead`（下标 1），撤销后顺序必须逐位恢复为 `[pad, lead, bass]`。
        let (middle_node, middle_edges) = doc.routing_removal_snapshot(&f.lead);
        let remove_middle = Op::RemoveTrack {
            track_id: f.lead,
            previous_track: doc.tracks[&f.lead].clone(),
            previous_index: Some(1),
            previous_routing_node: middle_node,
            previous_routing_edges: middle_edges,
        };
        remove_middle.apply(&mut doc).expect("删除中间轨");
        assert_eq!(doc.display_track_ids(), vec![pad_id, f.bass]);
        assert_eq!(doc.track_order, vec![pad_id, f.bass]);

        remove_middle
            .apply_inverse(&mut doc)
            .expect("撤销删除中间轨");
        assert_eq!(doc.display_track_ids(), vec![pad_id, f.lead, f.bass]);
        assert_eq!(doc, before_remove, "撤销后整份文档与自定义顺序必须逐位恢复");

        // 3. 批处理（`Op::Batch`）内删中间轨再撤销同样必须逐位恢复（UI / MCP 删轨路径）。
        let batch = Op::Batch {
            description: "remove middle track".to_owned(),
            ops: vec![remove_middle.clone()],
        };
        batch.apply(&mut doc).expect("批删中间轨");
        assert_eq!(doc.display_track_ids(), vec![pad_id, f.bass]);
        batch.apply_inverse(&mut doc).expect("撤销批删中间轨");
        assert_eq!(doc, before_remove, "Batch 撤销同样必须逐位恢复自定义顺序");

        // 4. 边界：自定义顺序 `[lead, pad, bass]` 删中间轨 `pad`（下标 1）后剩余 `[lead, bass]`
        //    恰好等于默认身份升序 ⇒ `remove_track` 规范化清空 `track_order`；撤销后仍须恢复 `[lead, pad, bass]`。
        let mut doc2 = fixture_document();
        Op::AddTrack {
            track: TrackV3 {
                id: pad_id,
                name: "Pad".to_owned(),
                ..TrackV3::default()
            },
            index: None,
        }
        .apply(&mut doc2)
        .expect("新增第三轨");
        Op::MoveTrack {
            track_id: pad_id,
            old_index: 2,
            new_index: 1,
        }
        .apply(&mut doc2)
        .expect("重排为 [lead, pad, bass]");
        let before_remove2 = doc2.clone();
        let (pad_node, pad_edges) = doc2.routing_removal_snapshot(&pad_id);
        let remove_pad = Op::RemoveTrack {
            track_id: pad_id,
            previous_track: doc2.tracks[&pad_id].clone(),
            previous_index: Some(1),
            previous_routing_node: pad_node,
            previous_routing_edges: pad_edges,
        };
        remove_pad.apply(&mut doc2).expect("删除 pad");
        assert!(
            doc2.track_order.is_empty(),
            "剩余 [lead, bass] 与默认升序一致时应规范化为空表"
        );
        remove_pad.apply_inverse(&mut doc2).expect("撤销删除 pad");
        assert_eq!(doc2.display_track_ids(), vec![f.lead, pad_id, f.bass]);
        assert_eq!(doc2, before_remove2);

        // 5. 默认升序 `[lead, bass, pad]` 删中间轨 `bass`（下标 1）再撤销 ⇒ 规范化保持空 `track_order`。
        let mut doc3 = fixture_document();
        Op::AddTrack {
            track: TrackV3 {
                id: pad_id,
                name: "Pad".to_owned(),
                ..TrackV3::default()
            },
            index: None,
        }
        .apply(&mut doc3)
        .expect("新增第三轨");
        let before_remove3 = doc3.clone();
        let (bass_node, bass_edges) = doc3.routing_removal_snapshot(&f.bass);
        let remove_bass = Op::RemoveTrack {
            track_id: f.bass,
            previous_track: doc3.tracks[&f.bass].clone(),
            previous_index: Some(1),
            previous_routing_node: bass_node,
            previous_routing_edges: bass_edges,
        };
        remove_bass.apply(&mut doc3).expect("删除默认顺序中间轨");
        remove_bass.apply_inverse(&mut doc3).expect("撤销删除");
        assert!(doc3.track_order.is_empty());
        assert_eq!(doc3, before_remove3);

        // 6. 阴性对照：错误的 `previous_index` 与越界的 `AddTrack.index` 必须响亮拒绝。
        let wrong_index = Op::RemoveTrack {
            track_id: f.lead,
            previous_track: doc.tracks[&f.lead].clone(),
            previous_index: Some(0),
            previous_routing_node: false,
            previous_routing_edges: Vec::new(),
        };
        assert_eq!(
            wrong_index.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "RemoveTrack" })
        );
        let oob_add = Op::AddTrack {
            track: TrackV3 {
                id: fixture_id(31),
                name: "OOB".to_owned(),
                ..TrackV3::default()
            },
            index: Some(99),
        };
        assert_eq!(
            oob_add.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "AddTrack" })
        );
    }

    /// 旧工程加载：没有 `track_order` 键 ⇒ 空表 ⇒ 顺序 = 身份升序，渲染逐位不变。
    #[test]
    fn old_project_without_track_order_loads_in_identity_order() {
        let f = fixture();
        let doc = fixture_document();
        let bytes = serde_json::to_vec(&doc).expect("夹具可序列化");
        assert!(
            !String::from_utf8_lossy(&bytes).contains("track_order"),
            "空表不得写出：旧工程的磁盘字节里没有 track_order"
        );
        let loaded: YebanProjectV1 = serde_json::from_slice(&bytes).expect("旧工程可加载");
        assert_eq!(loaded.track_order, Vec::<EntityId>::new());
        assert_eq!(loaded.display_track_ids(), vec![f.lead, f.bass]);
        assert_eq!(loaded, doc, "旧工程加载后逐位相同");
    }

    /// 显式顺序的防御语义：缺失轨追加在后（⛔ 永不丢轨），重复 / 未知身份拒收。
    #[test]
    fn display_order_appends_missing_tracks_and_validate_rejects_bad_tables() {
        let f = fixture();
        let mut doc = fixture_document();
        // 表里只有 bass ⇒ lead 缺失，按身份升序追加在后。
        doc.track_order = vec![f.bass];
        assert_eq!(doc.display_track_ids(), vec![f.bass, f.lead]);
        doc.validate().expect("缺失轨是合法的（追加在后）");

        // 主总线身份在表里 ⇒ 投影忽略它。
        doc.track_order = vec![f.master, f.bass];
        assert_eq!(doc.display_track_ids(), vec![f.bass, f.lead]);
        doc.validate().expect("主总线在表里也不拒收（投影忽略）");

        // 重复身份 ⇒ 拒收。
        doc.track_order = vec![f.bass, f.bass];
        assert_eq!(
            doc.validate(),
            Err(ModelError::DuplicateEntityId { id: f.bass })
        );
        // 未知身份 ⇒ 拒收。
        doc.track_order = vec![fixture_id(999)];
        assert_eq!(
            doc.validate(),
            Err(ModelError::TrackNotFound {
                id: fixture_id(999)
            })
        );
    }

    #[test]
    fn invert_rejects_an_op_that_never_touched_this_document() {
        let f = fixture();
        let doc = fixture_document();
        // 这份文档里并没有 fresh_note，因此 `AddNote` 的逆（DeleteNote）不可应用。
        let never_applied = Op::AddNote {
            track_id: f.lead,
            clip_id: f.clip,
            note: MidiNote::new(fixture_id(900), 0, 60, 240),
        };
        assert_eq!(
            never_applied.invert(&doc),
            Err(ModelError::NoteNotFound {
                id: fixture_id(900)
            })
        );

        // 已应用的 `AddNote` 求逆必须成功。
        let mut applied = doc.clone();
        never_applied.apply(&mut applied).expect("apply");
        assert!(never_applied.invert(&applied).is_ok());
    }

    #[test]
    fn apply_inverse_is_exactly_equivalent_to_invert_then_apply() {
        let f = fixture();
        let mut direct = fixture_document();
        let mut staged = fixture_document();
        let op = Op::SetRoutingGain {
            edge_id: f.edge,
            old_gain_db: None,
            new_gain_db: Some(-1.5),
        };
        op.apply(&mut direct).expect("apply");
        op.apply(&mut staged).expect("apply");
        op.apply_inverse(&mut direct).expect("apply_inverse");
        let inverse = op.invert(&staged).expect("invert");
        inverse.apply(&mut staged).expect("apply");
        assert_eq!(direct, staged);
        assert_eq!(direct, fixture_document());
    }

    /// 固定种子的确定性 PRNG：同一种子恒产生同一序列（测试可复现）。
    struct StableRng(u64);

    impl StableRng {
        fn new(seed: u64) -> Self {
            Self(splitmix64(seed ^ 0x5945_4241_4E00_5EED))
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = splitmix64(self.0);
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            if bound <= 1 {
                0
            } else {
                let bound = u64::try_from(bound).unwrap_or(u64::MAX);
                usize::try_from(self.next_u64() % bound).unwrap_or(0)
            }
        }

        /// 在 `0..=255` 上取一个随机字节。
        fn byte(&mut self) -> u8 {
            u8::try_from(self.below(256)).unwrap_or(0)
        }

        /// 从集合的前 `window` 个键里挑一个（O(window)，避免每步遍历整张表）。
        fn pick<K: Ord + Copy, V>(&mut self, map: &BTreeMap<K, V>, window: usize) -> Option<K> {
            if map.is_empty() {
                return None;
            }
            let bound = map.len().min(window.max(1));
            map.keys().nth(self.below(bound)).copied()
        }
    }

    /// 片段内的音符数量（非 MIDI 片段计 0）。
    fn notes_count(entry: &ClipPoolEntry) -> usize {
        entry.content.notes().map_or(0, BTreeMap::len)
    }

    /// 从节点切片里挑一个（O(window)）。
    fn pick_node(rng: &mut StableRng, nodes: &[EntityId]) -> Option<EntityId> {
        if nodes.is_empty() {
            return None;
        }
        let bound = nodes.len().min(8);
        nodes.get(rng.below(bound)).copied()
    }

    /// 文档规模上限：属性测试要跑 10,000 步，实体无限增长会让
    /// `Batch` 的原子克隆与 `validate` 变成瓶颈，因此给"新增类"操作设上限。
    fn has_room(doc: &YebanProjectV1) -> bool {
        doc.tracks.len() < 32
            && doc.clip_pool.len() < 16
            && doc.sections.len() < 16
            && doc.scenes.len() < 16
            && doc.routing_graph.edges.len() < 32
    }

    /// 生成一个**保证可应用**的操作（载荷全部取自当前文档）。
    fn generate_op(rng: &mut StableRng, doc: &YebanProjectV1, counter: &mut u128) -> Op {
        let fresh = |counter: &mut u128| {
            *counter += 1;
            fixture_id(*counter + 10_000)
        };
        let kind = rng.below(24);
        let midi_clip = || {
            doc.clip_pool
                .values()
                .find(|entry| entry.content.notes().is_some())
                .map(|entry| entry.id)
        };
        let a_note = || {
            doc.clip_pool
                .values()
                .filter_map(|entry| entry.content.notes())
                .flat_map(BTreeMap::iter)
                .next()
        };

        match kind {
            0 => {
                let room = has_room(doc)
                    && doc
                        .clip_pool
                        .values()
                        .map(notes_count)
                        .all(|count| count < 64);
                if room
                    && let Some(clip_id) =
                        midi_clip().or_else(|| doc.clip_pool.keys().next().copied())
                {
                    let track_id = rng.pick(&doc.tracks, 8).unwrap_or(doc.master_bus_track_id);
                    return Op::AddNote {
                        track_id,
                        clip_id,
                        note: MidiNote::new(fresh(counter), u64::from(rng.byte()) * 240, 60, 240),
                    };
                }
            }
            1 => {
                if let (Some(clip_id), Some((note_id, note))) = (midi_clip(), a_note()) {
                    let track_id = rng.pick(&doc.tracks, 8).unwrap_or(doc.master_bus_track_id);
                    return Op::DeleteNote {
                        track_id,
                        clip_id,
                        note_id: *note_id,
                        previous_note: note.clone(),
                    };
                }
            }
            2 => {
                if let (Some(clip_id), Some((note_id, note))) = (midi_clip(), a_note()) {
                    let track_id = rng.pick(&doc.tracks, 8).unwrap_or(doc.master_bus_track_id);
                    let delta_pitch = if note.pitch < 64 { 1_i8 } else { -1 };
                    // 夹住下界：start_tick + delta_tick 必须 >= 0，否则 Op 不可应用。
                    let floor = -i64::try_from(note.start_tick).unwrap_or(i64::MAX);
                    let delta_tick = (i64::from(rng.byte()) - 128).max(floor);
                    return Op::MoveNote {
                        track_id,
                        clip_id,
                        note_id: *note_id,
                        delta_tick,
                        delta_pitch,
                    };
                }
            }
            3 => {
                if let (Some(clip_id), Some((note_id, note))) = (midi_clip(), a_note()) {
                    let track_id = rng.pick(&doc.tracks, 8).unwrap_or(doc.master_bus_track_id);
                    return Op::ModifyNoteVelocity {
                        track_id,
                        clip_id,
                        note_id: *note_id,
                        old_vel: note.velocity,
                        new_vel: rng.byte() % 128,
                    };
                }
            }
            4 => {
                if has_room(doc)
                    && let (Some(track_id), Some(clip_id)) =
                        (rng.pick(&doc.tracks, 8), rng.pick(&doc.clip_pool, 8))
                {
                    let id = fresh(counter);
                    return Op::AddClipPlacement {
                        track_id,
                        placement: ClipPlacement {
                            id,
                            clip_id,
                            start_tick: u64::from(rng.byte()) * 240,
                            duration_ticks: 960,
                            loop_config: LoopConfig::default(),
                            muted: false,
                            offset_samples: None,
                            fade_in_ticks: None,
                            fade_out_ticks: None,
                            source_start_samples: None,
                        },
                    };
                }
            }
            5 => {
                let candidate = doc
                    .tracks
                    .values()
                    .find(|track| !track.clips.is_empty())
                    .and_then(|track| {
                        track
                            .clips
                            .values()
                            .next()
                            .map(|placement| (track.id, *placement))
                    });
                if let Some((track_id, placement)) = candidate {
                    return Op::RemoveClipPlacement {
                        track_id,
                        placement_id: placement.id,
                        previous_placement: placement,
                    };
                }
            }
            6 => {
                let candidate = doc
                    .tracks
                    .values()
                    .find(|track| !track.clips.is_empty())
                    .and_then(|track| {
                        track
                            .clips
                            .values()
                            .next()
                            .map(|placement| (track.id, placement.id, placement.start_tick))
                    });
                if let Some((track_id, placement_id, start_tick)) = candidate {
                    return Op::MoveClipPlacement {
                        track_id,
                        placement_id,
                        old_start_tick: start_tick,
                        new_start_tick: start_tick + 480,
                    };
                }
            }
            7 => {
                if has_room(doc) {
                    return Op::AddTrack {
                        track: TrackV3 {
                            id: fresh(counter),
                            name: "Generated".to_owned(),
                            kind: TrackKind::Midi,
                            ..TrackV3::default()
                        },
                        index: None,
                    };
                }
            }
            8 => {
                let removable = doc
                    .tracks
                    .values()
                    .find(|track| {
                        track.id != doc.master_bus_track_id && track.kind != TrackKind::Master
                    })
                    .cloned();
                if let Some(track) = removable {
                    let previous_index = doc
                        .display_track_ids()
                        .iter()
                        .position(|id| *id == track.id);
                    let (previous_routing_node, previous_routing_edges) =
                        doc.routing_removal_snapshot(&track.id);
                    return Op::RemoveTrack {
                        track_id: track.id,
                        previous_track: track,
                        previous_index,
                        previous_routing_node,
                        previous_routing_edges,
                    };
                }
            }
            9 => {
                if has_room(doc)
                    && let (Some(source), Some(destination)) = (
                        pick_node(rng, &doc.routing_graph.nodes),
                        pick_node(rng, &doc.routing_graph.nodes),
                    )
                {
                    let id = fresh(counter);
                    let edge = RoutingEdge {
                        id,
                        source_node: source,
                        destination_node: destination,
                        kind: RoutingKind::SendToAux,
                        gain_db: Some(-6.0),
                        source_lane: None,
                        dest_lane: None,
                    };
                    // T-FIX-52：成环的 ConnectRouting 会被前置条件拒绝，本生成器
                    // 只吐**保证可应用**的操作 ⇒ 先在同一份图上试判环。
                    // T-FIX-2007609：总线源的 SendToAux 同样会被前置条件拒绝 ⇒
                    // 源轨不是 MIDI/音频轨时不吐这条边，落到兜底操作。
                    let source_is_track = doc.tracks.get(&source).is_some_and(|track| {
                        matches!(track.kind, TrackKind::Midi | TrackKind::Audio)
                    });
                    let mut probe = doc.routing_graph.clone();
                    probe.edges.insert(id, edge);
                    if source_is_track && probe.validate_acyclic().is_ok() {
                        return Op::ConnectRouting { edge };
                    }
                }
            }
            10 => {
                if let Some(edge_id) = rng.pick(&doc.routing_graph.edges, 8) {
                    let edge = doc.routing_graph.edges[&edge_id];
                    return Op::DisconnectRouting {
                        edge_id,
                        previous_edge: edge,
                    };
                }
            }
            11 => {
                if let Some(edge_id) = rng.pick(&doc.routing_graph.edges, 8) {
                    let gain = doc.routing_graph.edges[&edge_id].gain_db;
                    let new_gain = Some(f32::from(rng.byte()) - 12.0);
                    return Op::SetRoutingGain {
                        edge_id,
                        old_gain_db: gain,
                        new_gain_db: new_gain,
                    };
                }
            }
            12 => {
                if has_room(doc)
                    && let Some(track_id) = rng.pick(&doc.tracks, 8)
                {
                    let len = doc.tracks[&track_id].devices.len();
                    let slot_index = rng.below(len + 1);
                    return Op::InsertDevice {
                        track_id,
                        slot_index,
                        device: DeviceDefinition {
                            id: fresh(counter),
                            name: "Generated".to_owned(),
                            ..DeviceDefinition::default()
                        },
                    };
                }
            }
            13 => {
                let candidate = doc
                    .tracks
                    .values()
                    .find(|track| !track.devices.is_empty())
                    .and_then(|track| {
                        track
                            .devices
                            .first()
                            .map(|device| (track.id, device.clone()))
                    });
                if let Some((track_id, previous_device)) = candidate {
                    return Op::RemoveDevice {
                        track_id,
                        slot_index: 0,
                        previous_device,
                    };
                }
            }
            14 => {
                if let Some(track_id) = rng.pick(&doc.tracks, 8) {
                    let track = &doc.tracks[&track_id];
                    let target = match rng.below(3) {
                        0 if !track.devices.is_empty() && !track.devices[0].params.is_empty() => {
                            AutomationTarget::DeviceParam {
                                track_id,
                                slot_index: 0,
                                param_index: 0,
                            }
                        }
                        1 if !track.macros.is_empty() => AutomationTarget::Macro {
                            track_id,
                            macro_index: 0,
                        },
                        2 => AutomationTarget::TrackPan { track_id },
                        _ => AutomationTarget::TrackVolume { track_id },
                    };
                    if let Ok(old_val) = read_param(doc, target) {
                        let new_val = match target {
                            AutomationTarget::TrackPan { .. } => 0.5,
                            AutomationTarget::Macro { .. } => 0.25,
                            // T-FIX-712：生成器必须落在 [-60, 12] 标称域内。
                            _ => f32::from(rng.byte() % 73) - 60.0,
                        };
                        return Op::SetParam {
                            target,
                            old_val,
                            new_val,
                        };
                    }
                }
            }
            15 => {
                let candidate = doc
                    .tracks
                    .values()
                    .find(|track| !track.macros.is_empty())
                    .map(|track| (track.id, track.macros[0].value));
                if let Some((track_id, old_val)) = candidate {
                    return Op::SetMacro {
                        track_id,
                        macro_index: 0,
                        old_val,
                        new_val: 0.5,
                    };
                }
            }
            16 => {
                if let Some(track_id) = rng.pick(&doc.tracks, 8) {
                    let target = AutomationTarget::TrackVolume { track_id };
                    let existing = doc.tracks[&track_id]
                        .automation_lanes
                        .get(&target)
                        .and_then(|lane| lane.points.values().next().copied());
                    let (point_id, old_point) = match existing {
                        Some(point) => (point.id, Some(point)),
                        None => (fresh(counter), None),
                    };
                    return Op::SetAutomationPoint {
                        target,
                        point_id,
                        old_point,
                        new_point: AutomationPoint {
                            id: point_id,
                            tick: u64::from(rng.byte()) * 240,
                            value: 0.5,
                            curve: crate::music::CurveType::Linear,
                        },
                    };
                }
            }
            17 => {
                let candidate = doc.tracks.values().find_map(|track| {
                    track.automation_lanes.iter().find_map(|(target, lane)| {
                        lane.points.values().next().map(|point| (*target, *point))
                    })
                });
                if let Some((target, previous_point)) = candidate {
                    return Op::RemoveAutomationPoint {
                        target,
                        point_id: previous_point.id,
                        previous_point,
                    };
                }
            }
            18 => {
                if let Some(section_id) = rng.pick(&doc.sections, 8) {
                    let previous = doc.sections[&section_id].clone();
                    return Op::SetSection {
                        section_id,
                        old_section: Some(previous.clone()),
                        new_section: SectionV3 {
                            id: previous.id,
                            name: previous.name.clone(),
                            start_tick: previous.start_tick,
                            end_tick: previous.end_tick + 960,
                            color: previous.color.clone(),
                        },
                    };
                }
                if has_room(doc) {
                    let id = fresh(counter);
                    return Op::SetSection {
                        section_id: id,
                        old_section: None,
                        new_section: SectionV3 {
                            id,
                            name: "Generated".to_owned(),
                            start_tick: 0,
                            end_tick: 960,
                            color: None,
                        },
                    };
                }
            }
            19 => {
                if let Some(section_id) = rng.pick(&doc.sections, 8) {
                    let previous_section = doc.sections[&section_id].clone();
                    return Op::RemoveSection {
                        section_id,
                        previous_section,
                    };
                }
            }
            20 => {
                if let Some(scene_id) = rng.pick(&doc.scenes, 8) {
                    let previous = doc.scenes[&scene_id].clone();
                    return Op::SetScene {
                        scene_id,
                        old_scene: Some(previous.clone()),
                        new_scene: SceneV3 {
                            id: previous.id,
                            name: previous.name.clone(),
                            tempo: Some(120.0),
                            color: previous.color.clone(),
                            slots: Default::default(),
                        },
                    };
                }
                if has_room(doc) {
                    let id = fresh(counter);
                    return Op::SetScene {
                        scene_id: id,
                        old_scene: None,
                        new_scene: SceneV3 {
                            id,
                            name: "Generated".to_owned(),
                            tempo: None,
                            color: None,
                            slots: Default::default(),
                        },
                    };
                }
            }
            21 => {
                if let Some(scene_id) = rng.pick(&doc.scenes, 8) {
                    let previous_scene = doc.scenes[&scene_id].clone();
                    return Op::RemoveScene {
                        scene_id,
                        previous_scene,
                    };
                }
            }
            22 => {
                // 泳道增改：目标固定用 `TrackPan`（与 16/17 的 `TrackVolume` 分开，
                // 两条泳道的生成序列互不干扰）。写模式**恒定非 Off** ⇒ 新泳道绝不与
                // 隐式泳道逐位不可区分（否则前置条件会拒绝），且与任何旧状态都不同。
                if let Some(track_id) = rng.pick(&doc.tracks, 8) {
                    let target = AutomationTarget::TrackPan { track_id };
                    let existing = doc.tracks[&track_id].automation_lanes.get(&target).cloned();
                    let mut new_lane = existing
                        .clone()
                        .unwrap_or_else(|| AutomationLane::implicit(target));
                    new_lane.write_mode = match new_lane.write_mode {
                        crate::project::AutomationWriteMode::Touch => {
                            crate::project::AutomationWriteMode::Latch
                        }
                        _ => crate::project::AutomationWriteMode::Touch,
                    };
                    return Op::SetAutomationLane {
                        target,
                        old_lane: existing,
                        new_lane,
                    };
                }
            }
            23 => {
                let candidate = doc.tracks.values().find_map(|track| {
                    track.automation_lanes.iter().find_map(|(target, lane)| {
                        if lane.is_implicit() {
                            None
                        } else {
                            Some((*target, lane.clone()))
                        }
                    })
                });
                if let Some((target, previous_lane)) = candidate {
                    return Op::RemoveAutomationLane {
                        target,
                        previous_lane,
                    };
                }
            }
            _ => {
                if has_room(doc)
                    && rng.below(4) == 0
                    && let (Some(track_id), Some(clip_id)) = (rng.pick(&doc.tracks, 8), midi_clip())
                {
                    return Op::Batch {
                        ops: vec![Op::AddNote {
                            track_id,
                            clip_id,
                            note: MidiNote::new(fresh(counter), 0, 72, 120),
                        }],
                        description: "generated batch".to_owned(),
                    };
                }
            }
        }

        // 兜底：`SetRoutingGain`（只要有一条边就必然可应用），否则新增音轨。
        if let Some(edge_id) = rng.pick(&doc.routing_graph.edges, 8) {
            let gain = doc.routing_graph.edges[&edge_id].gain_db;
            return Op::SetRoutingGain {
                edge_id,
                old_gain_db: gain,
                new_gain_db: Some(-1.0),
            };
        }
        Op::AddTrack {
            track: TrackV3 {
                id: fresh(counter),
                name: "Fallback".to_owned(),
                ..TrackV3::default()
            },
            index: None,
        }
    }

    /// `routing_graph.nodes` 恒按字典序 [MODEL-AST-003]。
    ///
    /// 为什么需要：`commit` 用 `partition_point` 做二分插入（注释写明"按字典序插入 ⇒
    /// `nodes` 恒有序"），而 `RoutingGraph::validate()` **不**检查有序（只查端点与重复）。
    /// 实测（本次注入）：把 `nodes.insert(position, *node)` 换成 `nodes.push(*node)` 时，
    /// 全仓判据保持全绿 —— 既有夹具的 `nodes` 是 `[1, 2, 3]`，被判据加进去的新身份恰好
    /// 都大于它们，于是 push 与二分插入给出同一个列表。
    /// 本判据插入一个身份**小于**全部既有节点的节点，直接钉住列表顺序。
    #[test]
    fn routing_node_ops_keep_the_node_list_sorted() {
        let mut doc = fixture_document();
        let before = doc.routing_graph.nodes.clone();
        // R93：`windows(2).all(…)` 在**长度 < 2** 时恒真 ⇒ 先钉住夹具下界，
        // 否则"插入最小节点后仍有序"可以在退化夹具上空转。
        assert!(
            before.len() >= 2,
            "夹具必须至少两个节点, 否则下面的有序性断言是空转的: {before:?}"
        );
        assert!(
            before.windows(2).all(|pair| pair[0] < pair[1]),
            "夹具自身必须已经有序: {before:?}"
        );

        let smallest = fixture_id(0);
        Op::AddRoutingNode { node: smallest }
            .apply(&mut doc)
            .expect("新增路由节点");
        assert_eq!(
            doc.routing_graph.nodes.first(),
            Some(&smallest),
            "新节点必须排在最前（push 会把它放到末尾）"
        );
        assert!(
            doc.routing_graph.nodes.len() >= 3,
            "插入后必须至少三个节点, 否则有序性断言在退化输入上空转"
        );
        assert!(
            doc.routing_graph
                .nodes
                .windows(2)
                .all(|pair| pair[0] < pair[1]),
            "nodes 必须保持字典序: {:?}",
            doc.routing_graph.nodes
        );
        assert_eq!(doc.validate(), Ok(()));

        Op::RemoveRoutingNode { node: smallest }
            .apply(&mut doc)
            .expect("移除路由节点");
        assert_eq!(doc.routing_graph.nodes, before, "增删必须互为逆");
    }

    /// ⭐ 判据（[MODEL-AST-003] 装载强制的下游）：未排序工程经装载
    /// （serde 往返）后 `nodes` 有序；在此之上删节点再撤销（逆操作
    /// ＝ `AddRoutingNode` 再插入），`nodes` 必须与装载后逐字相同。
    ///
    /// 为什么需要：装载不强制时，撤销删节点走二分插入、落点由未排序
    /// 列表决定 ⇒ 整表被重排（`filled_project` 夹具注释里登记过同型
    /// 巧合还原）。本判据把「装载」这一步真走一遍，而不是手工把夹具
    /// 排好序再测增删。
    #[test]
    fn undoing_a_node_removal_on_a_loaded_document_does_not_reorder_nodes() {
        let f = fixture();
        let mut doc = fixture_document();
        doc.routing_graph.nodes.reverse();
        assert!(
            !doc.routing_graph.nodes.is_sorted(),
            "反转后必须未排序（否则判据无牙）"
        );
        let json = serde_json::to_string(&doc).expect("序列化夹具");
        let mut loaded: YebanProjectV1 = serde_json::from_str(&json).expect("装载夹具");
        let after_load = loaded.routing_graph.nodes.clone();
        assert!(
            after_load.len() >= 2,
            "装载后节点至少两个, 否则下面的有序性断言是空转的: {after_load:?}"
        );
        assert!(
            after_load.windows(2).all(|pair| pair[0] < pair[1]),
            "装载后 nodes 必须有序: {after_load:?}"
        );

        let remove = Op::RemoveRoutingNode { node: f.bass };
        remove.apply(&mut loaded).expect("删节点");
        let inverse = remove.structural_inverse().expect("删节点必须有结构逆");
        inverse.apply(&mut loaded).expect("撤销删节点");
        assert_eq!(
            loaded.routing_graph.nodes, after_load,
            "撤销删节点不得重排 nodes"
        );
    }

    /// `MoveNote` 的增量取反溢出（`i64::MIN`）必须被**拒绝**，不得 wrapping。
    ///
    /// 为什么需要：`structural_inverse` 用 `checked_neg` 防溢出，但它只有在"逆操作的
    /// 前置条件也恰好放行"时才可观测。实测（本次注入）：把 `delta_tick.checked_neg()…?`
    /// 换成 `delta_tick.wrapping_neg()` 时全仓判据保持全绿 —— 既有判据里音符的
    /// `start_tick` 都是 0，于是逆操作前置条件的 `shifted_tick` 负数守卫先报错，
    /// `checked_neg` 从未被单独观察到。
    /// 本判据把音符放到时钟顶端（`u64::MAX`）：`u64::MAX + i64::MIN` 仍是合法 tick，
    /// 逆操作的前置条件放行，唯一的守卫就是 `checked_neg`。
    #[test]
    fn inverting_a_min_delta_move_note_is_rejected_not_wrapped() {
        let f = fixture();
        let mut doc = fixture_document();
        doc.note_mut(&f.clip, &f.note).expect("音符存在").start_tick = u64::MAX;

        let op = Op::MoveNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            delta_tick: i64::MIN,
            delta_pitch: 0,
        };
        assert_eq!(
            op.invert(&doc),
            Err(ModelError::OpStateMismatch { op: "MoveNote" }),
            "i64::MIN 的取反溢出必须报 OpStateMismatch, 不得 wrapping 成一个错误的逆操作"
        );
    }

    /// `AddClipPlacement` 必须在落盘**之前**拒绝"片段池里没有这个片段"（类别 1：先污染、后报错）。
    ///
    /// 为什么需要：`commit` 会无条件把摆放插进 `track.clips`，入口唯一的悬空引用检查
    /// 是 `precondition` 里的 `doc.clip_pool.contains_key(&placement.clip_id)`。
    /// 实测（本次注入）：把那个 `if` 的条件改成恒假时全仓判据保持全绿 —— `apply` 返回
    /// `Ok(())`、文档里多出一条指向不存在片段的摆放，直到 `YebanProjectV1::validate()`
    /// 才报错（而撤销/保存路径未必每次都跑全量 `validate`）。本判据钉住 Op 入口的
    /// 具体错误码与"被拒之后文档逐字节不动"。
    #[test]
    fn add_clip_placement_rejects_a_placement_for_a_clip_outside_the_pool() {
        let f = fixture();
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let ghost = fixture_id(999);
        assert!(
            !doc.clip_pool.contains_key(&ghost),
            "探针片段必须不在池子里"
        );
        let error = Op::AddClipPlacement {
            track_id: f.bass,
            placement: ClipPlacement {
                id: fixture_id(998),
                clip_id: ghost,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        }
        .apply(&mut doc)
        .expect_err("指向池外片段的摆放必须被拒");
        assert_eq!(error, ModelError::ClipNotFound { id: ghost });
        assert_eq!(
            serde_json::to_vec(&doc).expect("序列化"),
            before,
            "被拒之后文档必须逐字节不动"
        );
        assert_eq!(doc.validate(), Ok(()));
    }

    /// `ConnectRouting` 必须在落盘**之前**拒绝"端点不在 `routing_graph.nodes` 里"。
    ///
    /// 为什么需要：同族的数值校验（`edge.validate()`）已有判据
    /// （`connect_routing_rejects_a_non_finite_gain_before_mutating`），但**端点存在性**
    /// 那一段 `for endpoint in [edge.source_node, edge.destination_node]` 没有判据。
    /// 实测（本次注入）：把那个 `if` 的条件改成恒假时全仓判据保持全绿 —— `apply` 返回
    /// `Ok(())`、悬空端点的边入图，直到 `RoutingGraph::validate()` 才报错。
    /// 本判据对源端点与目标端点**各**钉一次，并钉住"被拒之后文档逐字节不动"。
    #[test]
    fn connect_routing_rejects_an_endpoint_outside_the_node_list() {
        let f = fixture();
        let ghost = fixture_id(997);
        for (source, destination) in [(ghost, f.master), (f.bass, ghost)] {
            let mut doc = fixture_document();
            let before = serde_json::to_vec(&doc).expect("序列化");
            let edge_id = fixture_id(996);
            let error = Op::ConnectRouting {
                edge: RoutingEdge {
                    id: edge_id,
                    source_node: source,
                    destination_node: destination,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            }
            .apply(&mut doc)
            .expect_err("端点不在 nodes 里的路由边必须被拒");
            assert_eq!(error, ModelError::RoutingNodeNotFound { id: ghost });
            assert_eq!(
                serde_json::to_vec(&doc).expect("序列化"),
                before,
                "被拒之后文档必须逐字节不动"
            );
            assert!(!doc.routing_graph.edges.contains_key(&edge_id));
            assert_eq!(doc.validate(), Ok(()));
        }
    }

    /// `ConnectRouting` 必须先校验载荷的数值有限性（类别 1：先污染、后报错）。
    ///
    /// 为什么需要：`commit` 会无条件把边插进 `routing_graph.edges`，入口唯一的载荷校验
    /// 是 `precondition` 里的 `edge.validate()`。实测（本次注入）：删掉那一行时全仓判据
    /// 保持全绿 —— `apply` 返回 `Ok(())`、非有限增益入图，随后
    /// `YebanProjectV1::validate()` 才报错。本判据钉住 Op 入口的具体错误码与
    /// "被拒之后文档逐字节不动"。
    #[test]
    fn connect_routing_rejects_a_non_finite_gain_before_mutating() {
        let f = fixture();
        for gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut doc = fixture_document();
            let before = serde_json::to_vec(&doc).expect("序列化");
            let edge_id = fixture_id(31);
            let error = Op::ConnectRouting {
                edge: RoutingEdge {
                    id: edge_id,
                    source_node: f.bass,
                    destination_node: f.master,
                    kind: RoutingKind::TrackToBus,
                    gain_db: Some(gain),
                    source_lane: None,
                    dest_lane: None,
                },
            }
            .apply(&mut doc)
            .expect_err("非有限增益的路由边必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "routing.edge.gain_db"),
                "实际 {error:?}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("序列化"),
                before,
                "被拒之后文档必须逐字节不动"
            );
            assert!(!doc.routing_graph.edges.contains_key(&edge_id));
            assert_eq!(doc.validate(), Ok(()));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 32,
            max_shrink_iters: 64,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// [MUST-GATE-010, ROAD-M1-006, TEST-SPEC-001] 状态树逆向幂等性。
        ///
        /// 随机生成 `sequence_steps()` 步**保证可应用**的领域操作并逐步 apply，
        /// 然后按逆序逐步 undo，断言文档与初始状态**逐字节严格守恒**。
        /// 序列长度由 `YEBAN_PROPTEST_CASES` 控制（CI 上自动取 10,000）。
        #[test]
        fn state_tree_is_conserved_under_reverse_undo(seed in any::<u64>()) {
            let steps = sequence_steps();
            let initial = fixture_document();
            let mut doc = initial.clone();
            let mut rng = StableRng::new(seed);
            let mut counter: u128 = 0;
            let mut applied: Vec<Op> = Vec::with_capacity(steps);

            for step in 0..steps {
                let op = generate_op(&mut rng, &doc, &mut counter);
                op.apply(&mut doc).unwrap_or_else(|error| {
                    panic!("第 {step} 步生成的 {} 必须可应用: {error}", op.name())
                });
                if step % 64 == 0 {
                    doc.validate().unwrap_or_else(|error| {
                        panic!("第 {step} 步 ({}) 之后文档必须合法: {error}", op.name())
                    });
                }
                applied.push(op);
            }
            prop_assert_eq!(applied.len(), steps);

            for (index, op) in applied.iter().rev().enumerate() {
                let inverse = op.invert(&doc).unwrap_or_else(|error| {
                    panic!("撤销第 {index} 步 ({}) 时求逆失败: {error}", op.name())
                });
                inverse.apply(&mut doc).unwrap_or_else(|error| {
                    panic!("撤销第 {index} 步 ({}) 时逆操作失败: {error}", op.name())
                });
            }
            doc.validate().expect("撤销到底后文档必须仍然合法");
            prop_assert_eq!(&doc, &initial);
        }
    }

    /// `SetNoteTiming` 只改起点与时值，且旧值对不上时**逐字节不动**。
    ///
    /// 为什么需要：这条 op 的存在理由就是"不经过删 + 加" ⇒ 若它顺手丢掉别的字段，
    /// 或陈旧载荷被放行，它就比删 + 加更危险（调用方以为只是改时间）。这里把
    /// "表现力字段原样保留"与"两个旧值必须同时对上"都钉住。
    #[test]
    fn set_note_timing_moves_and_resizes_without_touching_other_fields() {
        let f = fixture();
        let mut doc = fixture_document();
        // 给音符塞满**非默认**表现力字段，任何一处被覆盖都会在下面被抓到。
        {
            let note = doc.note_mut(&f.clip, &f.note).expect("音符存在");
            note.velocity = 33;
            note.probability = Some(0.25);
            note.ratchet = Some(3);
            note.micro_timing_ticks = Some(-17);
            note.syllable = Some("la".to_owned());
            note.phonemes.push("L".to_owned());
        }
        let before = doc.note(&f.clip, &f.note).expect("音符存在").clone();
        assert_eq!((before.start_tick, before.duration_ticks), (0, 480));
        let before_doc = doc.clone();

        let timing = Op::SetNoteTiming {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            old_start_tick: 0,
            old_duration_ticks: 480,
            new_start_tick: 1920,
            new_duration_ticks: 240,
        };
        timing.apply(&mut doc).expect("合法的时间写入必须被接受");
        let after = doc.note(&f.clip, &f.note).expect("音符存在");
        assert_eq!((after.start_tick, after.duration_ticks), (1920, 240));
        assert_eq!(after.id, before.id, "身份不能变");
        assert_eq!(after.pitch, before.pitch, "音高不能变");
        assert_eq!(after.velocity, before.velocity, "力度不能变");
        assert_eq!(after.probability, before.probability, "概率不能变");
        assert_eq!(after.ratchet, before.ratchet, "连击不能变");
        assert_eq!(
            after.micro_timing_ticks, before.micro_timing_ticks,
            "微时序不能变"
        );
        assert_eq!(after.syllable, before.syllable, "歌词不能变");
        assert_eq!(after.phonemes, before.phonemes, "音素不能变");

        // 逆操作由自带旧值构造：必须逐字节还原（含上面塞满的表现力字段）。
        timing.apply_inverse(&mut doc).expect("逆操作可应用");
        assert_eq!(doc, before_doc, "撤销必须逐字节还原");

        // 两个旧值**各自**对不上都必须被拒，且文档逐字节不动。
        let mut fresh = fixture_document();
        for stale in [
            Op::SetNoteTiming {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_start_tick: 1,
                old_duration_ticks: 480,
                new_start_tick: 0,
                new_duration_ticks: 480,
            },
            Op::SetNoteTiming {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_start_tick: 0,
                old_duration_ticks: 479,
                new_start_tick: 0,
                new_duration_ticks: 480,
            },
        ] {
            assert_eq!(
                stale.apply(&mut fresh),
                Err(ModelError::OpStateMismatch {
                    op: "SetNoteTiming"
                })
            );
            assert_eq!(fresh, fixture_document(), "被拒的写入不得改文档");
        }

        // 零时值：复用 `MidiNote::validate` 的 `ZeroDuration`，⛔ 不新增错误变体。
        let zero = Op::SetNoteTiming {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            old_start_tick: 0,
            old_duration_ticks: 480,
            new_start_tick: 0,
            new_duration_ticks: 0,
        };
        assert_eq!(zero.apply(&mut fresh), Err(ModelError::ZeroDuration));
        assert_eq!(fresh, fixture_document(), "零时值不得改文档");
    }

    /// 时间轴平移的 **`u64` 上界**：越过 `u64::MAX` 必须被拒。
    ///
    /// 为什么需要（第五轮注入实测）：上界由**两道**防线共同承担 —— `shifted_tick` 里的
    /// `shifted > i128::from(u64::MAX)` 判定，与 `u64::try_from(shifted).ok()` 的兜底。
    /// 单独关掉任一条时全仓判据保持全绿（另一条兜住）；把**两条同时**关掉（上界判定
    /// 删掉 + 兜底改成 `unwrap_or(0)`）时全仓判据**仍然全绿** ⇒ "越过 `u64::MAX` 非法"
    /// 这条契约此前没有任何判据。
    #[test]
    fn shifting_a_note_past_the_u64_tick_ceiling_is_rejected() {
        assert_eq!(shifted_tick(0, 0), Some(0));
        assert_eq!(shifted_tick(u64::MAX, 0), Some(u64::MAX));
        assert_eq!(
            shifted_tick(u64::MAX - 1, 1),
            Some(u64::MAX),
            "上界本身必须可达"
        );
        assert_eq!(shifted_tick(u64::MAX, 1), None, "越过 u64::MAX 必须非法");
        assert_eq!(shifted_tick(u64::MAX, i64::MAX), None);
        assert_eq!(shifted_tick(0, -1), None, "越过 0 必须非法");

        // 端到端：负向越界必须被拒，且不改文档。
        let f = fixture();
        let mut doc = fixture_document();
        let before = doc.clone();
        let backwards = Op::MoveNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id: f.note,
            delta_tick: i64::MIN,
            delta_pitch: 0,
        };
        assert_eq!(
            backwards.apply(&mut doc),
            Err(ModelError::OpStateMismatch { op: "MoveNote" })
        );
        assert_eq!(doc, before, "越界的平移绝不能改文档");
    }

    /// `Op` 的**顺序独立性只在明确的子集上成立**：目标不相交的操作可交换；
    /// 目标相交的操作**不可交换**（后一条载荷里的旧值会被前一条改写）。
    ///
    /// 为什么需要（第五轮普查）：全仓 `grep -rn commut` **零命中** —— "哪些子集可交换"
    /// 这条契约此前没有任何判据；顺序敏感性只由各变体自己的 `old_*` 守卫间接表达，
    /// 而"顺序**有**意义"这一半从没被正面写下来过。
    #[test]
    fn disjoint_target_ops_commute_while_same_target_ops_do_not() {
        let f = fixture();
        let mute_lead = Op::SetTrackMute {
            track_id: f.lead,
            old_mute: false,
            new_mute: true,
        };
        let mute_bass = Op::SetTrackMute {
            track_id: f.bass,
            old_mute: false,
            new_mute: true,
        };

        // 可交换：两条操作作用在**不同**音轨上 ⇒ 两种顺序必须得到同一份文档。
        let mut forward = fixture_document();
        mute_lead.apply(&mut forward).expect("静音 lead");
        mute_bass.apply(&mut forward).expect("静音 bass");
        let mut backward = fixture_document();
        mute_bass.apply(&mut backward).expect("静音 bass");
        mute_lead.apply(&mut backward).expect("静音 lead");
        assert_eq!(forward, backward, "目标不相交的操作必须可交换");
        assert_ne!(forward, fixture_document(), "两种顺序都必须真的改动了文档");
        assert!(forward.track(&f.lead).expect("lead").mute);
        assert!(forward.track(&f.bass).expect("bass").mute);

        // 不可交换：两条操作改**同一**音轨的同一个字段 ⇒ 倒序时旧值是陈旧的。
        let on = Op::SetTrackMute {
            track_id: f.lead,
            old_mute: false,
            new_mute: true,
        };
        let off = Op::SetTrackMute {
            track_id: f.lead,
            old_mute: true,
            new_mute: false,
        };
        let mut in_order = fixture_document();
        on.apply(&mut in_order).expect("开");
        off.apply(&mut in_order).expect("关");
        assert!(
            !in_order.track(&f.lead).expect("lead").mute,
            "正序必须回到未静音"
        );

        let mut reversed = fixture_document();
        assert_eq!(
            off.apply(&mut reversed),
            Err(ModelError::OpStateMismatch { op: "SetTrackMute" }),
            "同目标操作的顺序**有意义**：倒序时载荷旧值与文档现值不符"
        );
        assert_eq!(reversed, fixture_document(), "被拒的操作不得改文档");
    }

    /// `StampedOp::user_ui` 必须**原样**保留来源与时间戳。
    ///
    /// 为什么需要（第六轮注入实测）：把时间戳换成 `timestamp.saturating_add(1)` 时全仓
    /// 判据保持全绿 —— 本构造器零产线调用点，且没有任何判据断言过它写进去的两个字段。
    #[test]
    fn user_ui_stamps_the_ui_origin_and_the_given_timestamp() {
        let stamped = StampedOp::user_ui(
            1_760_000_000_123,
            Op::SetTrackMute {
                track_id: fixture_id(2),
                old_mute: false,
                new_mute: true,
            },
        );
        assert_eq!(stamped.origin, OpOrigin::UserUi);
        assert_eq!(stamped.timestamp, 1_760_000_000_123);
        // 与通用入口同源：`new(UserUi, t, op)` 必须逐字段相同。
        assert_eq!(
            stamped,
            StampedOp::new(
                OpOrigin::UserUi,
                1_760_000_000_123,
                Op::SetTrackMute {
                    track_id: fixture_id(2),
                    old_mute: false,
                    new_mute: true,
                }
            )
        );
    }

    /// 空 `Batch` 与**嵌套** `Batch` 的行为逐条钉住（顺序独立性的其余形态）。
    ///
    /// 为什么需要（第八轮面 5）：第六轮只打了"`Batch` 子操作倒序"（由既有的
    /// `inverted_batch_is_applied_in_reverse_order` 判红），**空批次**与**嵌套批次**
    /// 这两格没有判据：空批次必须是恒等（应用与求逆都不改文档、逆还是空批次），
    /// 嵌套批次的内层顺序必须与外层一致。
    #[test]
    fn empty_and_nested_batches_are_identity_and_ordered() {
        let f = fixture();
        let mut doc = fixture_document();
        let before = doc.clone();

        // ---- 空批次：应用是恒等，逆操作还是空批次 ----
        let empty = Op::Batch {
            ops: Vec::new(),
            description: String::new(),
        };
        empty.apply(&mut doc).expect("空批次必须通过");
        assert_eq!(doc, before, "空批次不得改文档");
        assert_eq!(
            empty.invert(&doc).expect("空批次的逆操作"),
            Op::Batch {
                ops: Vec::new(),
                description: String::new(),
            }
        );

        // ---- 嵌套批次：内层顺序与外层一致（先 AddNote 再 DeleteNote ⇒ 回到原状）----
        let note_id = fixture_id(90);
        let note = MidiNote::new(note_id, 960, 64, 480);
        let add = Op::AddNote {
            track_id: f.lead,
            clip_id: f.clip,
            note: note.clone(),
        };
        let remove = Op::DeleteNote {
            track_id: f.lead,
            clip_id: f.clip,
            note_id,
            previous_note: note.clone(),
        };
        let nested = Op::Batch {
            ops: vec![
                Op::Batch {
                    ops: vec![add.clone()],
                    description: "inner".to_owned(),
                },
                remove.clone(),
            ],
            description: "outer".to_owned(),
        };
        nested.apply(&mut doc).expect("嵌套批次必须通过");
        assert_eq!(doc, before, "先加后删必须回到原状");
        assert_eq!(doc.validate(), Ok(()), "批次结束后文档必须自洽");

        // R58：上面两条 `assert_eq!` 依赖 `YebanProjectV1::PartialEq` —— 同一个 `==` 上
        // 必须有一条 `assert_ne!`，否则 `derive PartialEq` 被削弱成"恒等"时它们全部变成
        // 空判据而**没有一条变红**。
        {
            let mut only_added = fixture_document();
            Op::AddNote {
                track_id: f.lead,
                clip_id: f.clip,
                note: note.clone(),
            }
            .apply(&mut only_added)
            .expect("只加音符必须通过");
            assert_ne!(only_added, before, "只加音符的文档必须与原件不同");
            assert_eq!(only_added, only_added.clone());
        }

        // 顺序**有**意义：倒过来（先删后加）时内层的前置条件不成立。
        let reversed = Op::Batch {
            ops: vec![
                remove,
                Op::Batch {
                    ops: vec![add],
                    description: "inner".to_owned(),
                },
            ],
            description: "outer".to_owned(),
        };
        let mut other = fixture_document();
        assert!(
            reversed.apply(&mut other).is_err(),
            "顺序有意义：先删一个不存在的音符必须被拒"
        );
        assert_eq!(other, fixture_document(), "失败的批次不得改文档");
    }

    /// `Op` 的 `==` 必须**区分载荷与变体**（R58 的探针）。
    ///
    /// 为什么需要（第八轮 R58 对照实验）：把 `Op` 的 `derive PartialEq` 删掉、换成"恒真"
    /// 手写 impl 后，全仓判据**一条都不红** —— 而本 crate 有**成批**依赖
    /// `assert_eq!(back, op)` 的往返判据（`op_variants_match_ops_schema_exactly`、
    /// 历史 DAG 编解码、样本往返……）。那批判据在 `PartialEq` 被削弱后会**同时变成空判据**。
    /// 本判据落在**同一个** `==` 上：同一变体不同载荷、同一变体不同目标、不同变体，
    /// 三者都必须判为不同。
    #[test]
    fn op_equality_separates_payloads_targets_and_variants() {
        let a = Op::SetTrackMute {
            track_id: fixture_id(2),
            old_mute: false,
            new_mute: true,
        };
        assert_eq!(a, a.clone(), "同一值必须与自己相等（成对的正侧）");
        assert_ne!(
            a,
            Op::SetTrackMute {
                track_id: fixture_id(2),
                old_mute: false,
                new_mute: false,
            },
            "同一变体、不同载荷必须判为不同"
        );
        assert_ne!(
            a,
            Op::SetTrackMute {
                track_id: fixture_id(3),
                old_mute: false,
                new_mute: true,
            },
            "同一变体、不同目标必须判为不同"
        );
        assert_ne!(
            a,
            Op::SetTrackSolo {
                track_id: fixture_id(2),
                old_solo: false,
                new_solo: true,
            },
            "不同变体必须判为不同"
        );
    }
    /// **R48 两半 ＋ R51**：`AutomationTarget` 的 `validate_param_value` 分支必须**逐臂点名**。
    ///
    /// 为什么需要（第九轮 · 生产代码通配臂普查）：`ops.rs:1688` 的
    /// `match target { … TrackPan … Macro … _ => Ok(()) }` 是**生产代码里唯一**一处覆盖
    /// 公开枚举的通配兜底 —— 给 `AutomationTarget` 加第 6 个**有界**变体时，它会**默认通过**
    /// （R48 的 fail-open 形态）。本判据给每个臂编号（无通配符 `match` 探针 ⇒ 加变体即编译错），
    /// 并逐臂钉住 `validate_param_value` 在该臂上的判决。
    /// ⭐ T-FIX-712 判据：`SetParam(TrackVolume)` 拒绝标称域外值且文档不变，
    /// 接受 `-60 / 0 / 12`；pan 既有越界判据回归。
    #[test]
    fn set_param_checks_nominal_gain_domain_and_keeps_pan_regression() {
        let f = fixture();
        let volume = AutomationTarget::TrackVolume { track_id: f.master };
        for value in [-100.0, 100.0] {
            let mut doc = fixture_document();
            let before = serde_json::to_vec(&doc).expect("序列化");
            let old = read_param(&doc, volume).expect("读取当前音量");
            let op = Op::SetParam {
                target: volume,
                old_val: old,
                new_val: value,
            };
            let error = op.apply(&mut doc).expect_err("越界必须拒绝");
            assert!(
                matches!(error, ModelError::GainOutOfRange { .. }),
                "音量 {value} 必须报 GainOutOfRange, 实际 {error:?}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("序列化"),
                before,
                "越界拒绝后文档必须逐字节不变"
            );
        }
        for value in [-60.0, 0.0, 12.0] {
            let mut doc = fixture_document();
            let old = read_param(&doc, volume).expect("读取当前音量");
            Op::SetParam {
                target: volume,
                old_val: old,
                new_val: value,
            }
            .apply(&mut doc)
            .expect("标称域端点必须合法");
            assert_eq!(doc.track(&f.master).expect("主总线").volume_db, value);
        }
        let mut doc = fixture_document();
        let pan = AutomationTarget::TrackPan { track_id: f.master };
        let error = Op::SetParam {
            target: pan,
            old_val: 0.0,
            new_val: 1.5,
        }
        .apply(&mut doc)
        .expect_err("pan 越界仍须拒绝");
        assert!(matches!(error, ModelError::PanOutOfRange { .. }));
    }

    #[test]
    fn every_automation_target_arm_is_numbered_and_its_verdict_is_pinned() {
        let track = fixture_id(2);
        let edge = fixture_id(30);
        let volume = AutomationTarget::TrackVolume { track_id: track };
        let pan = AutomationTarget::TrackPan { track_id: track };
        let send = AutomationTarget::SendGain {
            track_id: track,
            edge_id: edge,
        };
        let device = AutomationTarget::DeviceParam {
            track_id: track,
            slot_index: 0,
            param_index: 0,
        };
        let mac = AutomationTarget::Macro {
            track_id: track,
            macro_index: 0,
        };
        let cc = AutomationTarget::MidiCc {
            track_id: track,
            controller: 11,
            channel: None,
        };

        /// R48 探针：**无通配符** `match`。加变体而不更新本函数 ⇒ 编译错。
        const fn arm(target: AutomationTarget) -> usize {
            match target {
                AutomationTarget::TrackVolume { .. } => 0,
                AutomationTarget::TrackPan { .. } => 1,
                AutomationTarget::SendGain { .. } => 2,
                AutomationTarget::DeviceParam { .. } => 3,
                AutomationTarget::Macro { .. } => 4,
                AutomationTarget::MidiCc { .. } => 5,
            }
        }

        const ARM_COUNT: usize = 6;
        // (编号, 目标, 该臂的判决：`true` = 取值域由本函数判, `false` = 本函数放行)
        let table: [(usize, AutomationTarget, bool); ARM_COUNT] = [
            (0, volume, true),
            (1, pan, true),
            (2, send, true),
            (3, device, false),
            (4, mac, true),
            // `MidiCc`：取值是控制器原始 7 位值，模型层**不**判界（越界值由渲染层
            // 钳到 `0..=127`，裁定见 `AutomationTarget::MidiCc` 的文档）⇒ 无界臂。
            (5, cc, false),
        ];
        let mut numbered: Vec<usize> = Vec::new();
        for (index, target, bounded) in table {
            assert_eq!(arm(target), index, "臂编号必须与表行一致");
            // 无界臂：任意有限值都必须放行（它们的取值域由别处/界面负责）。
            if !bounded {
                assert_eq!(
                    validate_param_value(target, 4_000.0),
                    Ok(()),
                    "臂 {index} 在模型层无固有界 ⇒ 有限值必须放行"
                );
            }
            numbered.push(index);
        }
        assert_eq!(
            numbered,
            (0..ARM_COUNT).collect::<Vec<_>>(),
            "臂编号必须恰好是 0..N（R48 的臂编号断言）"
        );

        // 有界四臂：两侧边界都要点名（拒绝侧 + 恰好到界）。
        assert_eq!(
            validate_param_value(pan, 1.0),
            Ok(()),
            "声相上界本身必须放行"
        );
        assert_eq!(
            validate_param_value(pan, 2.0),
            Err(ModelError::PanOutOfRange { value: 2.0 })
        );
        // T-FIX-712：推子标称域 [-60, 12]，边界合法、越界拒绝。
        for target in [volume, send] {
            assert_eq!(validate_param_value(target, -60.0), Ok(()));
            assert_eq!(validate_param_value(target, 0.0), Ok(()));
            assert_eq!(validate_param_value(target, 12.0), Ok(()));
            assert_eq!(
                validate_param_value(target, 100.0),
                Err(ModelError::GainOutOfRange { value: 100.0 })
            );
            assert_eq!(
                validate_param_value(target, -100.0),
                Err(ModelError::GainOutOfRange { value: -100.0 })
            );
        }
        assert_eq!(validate_param_value(mac, 1.0), Ok(()), "宏上界本身必须放行");
        assert_eq!(
            validate_param_value(mac, 1.5),
            Err(ModelError::MacroValueOutOfRange { value: 1.5 })
        );
        // 非有限值先于臂判定被拒（与臂无关的那条前置条件）。
        assert_eq!(
            validate_param_value(volume, f32::INFINITY),
            Err(ModelError::NonFiniteValue {
                field: "param.value",
                value: f64::INFINITY,
            })
        );
    }

    /// `[MODEL-AST-002]` / `[ARCH-OPS-001]`：**速度可改且可逆**。
    ///
    /// 三条读数：
    /// ① 改速度 ⇒ `doc.bpm` 变成新值，且**只有它**变（⛔ 不碰 `time_signature`、
    ///    ⛔ 不碰 `transport`）；
    /// ② `inverse` 应用之后**逐字节**回到原状（`f64` 走逐位比较 ⇒ 连位型都不变）；
    /// ③ 陈旧的 `old_bpm`（不等于文档现值）必须报 `OpStateMismatch`，且**文档逐字节不动**。
    #[test]
    fn set_tempo_is_reversible_and_rejects_a_stale_old_bpm() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let old_bpm = doc.bpm;
        assert_eq!(old_bpm, crate::project::DEFAULT_BPM, "夹具口径");

        // ① 改动只落在 bpm 上。
        let op = Op::SetTempo {
            old_bpm,
            new_bpm: 140.0,
        };
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        assert_eq!(doc.bpm, 140.0, "bpm 必须变成新值");
        let mut expected = fixture_document();
        expected.bpm = 140.0;
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在 bpm 上（⛔ 不碰 time_signature / transport）"
        );

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 陈旧的 old_bpm 被拒，且文档逐字节不动。
        let stale = Op::SetTempo {
            old_bpm: old_bpm + 1.0,
            new_bpm: 140.0,
        };
        let stale_before = serde_json::to_vec(&doc).expect("s");
        let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch, 实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            stale_before,
            "被拒之后文档必须逐字节不动"
        );

        // ④ 非有限与越界的新值都必须被**前置条件**拒绝（⛔ 不靠 apply 之后的
        //    `YebanProjectV1::validate` 兜底）。
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0] {
            let op = Op::SetTempo {
                old_bpm,
                new_bpm: bad,
            };
            let error = op
                .precondition(&doc)
                .expect_err("非法新值必须被前置条件拒绝");
            assert!(
                matches!(error, ModelError::BpmOutOfRange { .. }),
                "new_bpm={bad} 必须报 BpmOutOfRange, 实际 {error:?}"
            );
        }
    }

    #[test]
    fn set_tempo_point_is_reversible_and_rejects_stale_or_invalid() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");

        // 1. tick 0 必须被拒
        let bad_tick = Op::SetTempoPoint {
            tick: 0,
            old_bpm: None,
            new_bpm: Some(135.0),
        };
        assert_eq!(
            bad_tick.apply(&mut doc),
            Err(ModelError::TempoMapZeroTick { tick: 0 })
        );

        // 2. 插入新速度点 (tick = 960)
        let insert_op = Op::SetTempoPoint {
            tick: 960,
            old_bpm: None,
            new_bpm: Some(135.0),
        };
        insert_op.apply(&mut doc).expect("插入速度点必须成功");
        assert_eq!(doc.tempo_map.get(&960), Some(&135.0));

        // 3. 逆操作使文档还原
        insert_op.apply_inverse(&mut doc).expect("逆操作还原插入");
        assert_eq!(doc.tempo_map.get(&960), None);
        assert_eq!(serde_json::to_vec(&doc).expect("s"), before);

        // 重新应用插入
        insert_op.apply(&mut doc).expect("重做");

        // 4. 更新速度点
        let update_op = Op::SetTempoPoint {
            tick: 960,
            old_bpm: Some(135.0),
            new_bpm: Some(150.0),
        };
        update_op.apply(&mut doc).expect("更新必须成功");
        assert_eq!(doc.tempo_map.get(&960), Some(&150.0));

        // 逆操作还原到 135.0
        update_op.apply_inverse(&mut doc).expect("逆更新");
        assert_eq!(doc.tempo_map.get(&960), Some(&135.0));

        // 5. 陈旧 old_bpm 被拒
        let stale_update = Op::SetTempoPoint {
            tick: 960,
            old_bpm: Some(140.0),
            new_bpm: Some(160.0),
        };
        assert!(matches!(
            stale_update.apply(&mut doc),
            Err(ModelError::OpStateMismatch { .. })
        ));

        // 6. 删除速度点
        let delete_op = Op::SetTempoPoint {
            tick: 960,
            old_bpm: Some(135.0),
            new_bpm: None,
        };
        delete_op.apply(&mut doc).expect("删除必须成功");
        assert_eq!(doc.tempo_map.get(&960), None);

        // 逆操作还原删除
        delete_op.apply_inverse(&mut doc).expect("逆删除");
        assert_eq!(doc.tempo_map.get(&960), Some(&135.0));

        // 7. old 和 new 均为 None 被拒
        let noop = Op::SetTempoPoint {
            tick: 960,
            old_bpm: None,
            new_bpm: None,
        };
        assert!(matches!(
            noop.apply(&mut doc),
            Err(ModelError::OpStateMismatch { .. })
        ));
    }

    #[test]
    fn set_time_signature_point_is_reversible_and_rejects_stale_or_invalid() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");

        // 1. tick 0 必须被拒
        let bad_tick = Op::SetTimeSignaturePoint {
            tick: 0,
            old_time_signature: None,
            new_time_signature: Some(TimeSignature {
                numerator: 3,
                denominator: 4,
            }),
        };
        assert_eq!(
            bad_tick.apply(&mut doc),
            Err(ModelError::TempoMapZeroTick { tick: 0 })
        );

        // 2. 插入新拍号点 (tick = 960)
        let insert_op = Op::SetTimeSignaturePoint {
            tick: 960,
            old_time_signature: None,
            new_time_signature: Some(TimeSignature {
                numerator: 3,
                denominator: 4,
            }),
        };
        insert_op.apply(&mut doc).expect("插入拍号点必须成功");
        assert_eq!(
            doc.time_signature_map.get(&960),
            Some(&TimeSignature {
                numerator: 3,
                denominator: 4,
            })
        );

        // 3. 逆操作使文档还原
        insert_op.apply_inverse(&mut doc).expect("逆操作还原插入");
        assert_eq!(doc.time_signature_map.get(&960), None);
        assert_eq!(serde_json::to_vec(&doc).expect("s"), before);

        // 重新应用插入
        insert_op.apply(&mut doc).expect("重做");

        // 4. 更新拍号点
        let update_op = Op::SetTimeSignaturePoint {
            tick: 960,
            old_time_signature: Some(TimeSignature {
                numerator: 3,
                denominator: 4,
            }),
            new_time_signature: Some(TimeSignature {
                numerator: 6,
                denominator: 8,
            }),
        };
        update_op.apply(&mut doc).expect("更新拍号点必须成功");
        assert_eq!(
            doc.time_signature_map.get(&960),
            Some(&TimeSignature {
                numerator: 6,
                denominator: 8,
            })
        );

        // 逆操作还原
        update_op.apply_inverse(&mut doc).expect("逆更新");
        assert_eq!(
            doc.time_signature_map.get(&960),
            Some(&TimeSignature {
                numerator: 3,
                denominator: 4,
            })
        );

        // 5. 陈旧 old 被拒
        let stale_update = Op::SetTimeSignaturePoint {
            tick: 960,
            old_time_signature: Some(TimeSignature {
                numerator: 4,
                denominator: 4,
            }),
            new_time_signature: Some(TimeSignature {
                numerator: 7,
                denominator: 8,
            }),
        };
        assert!(matches!(
            stale_update.apply(&mut doc),
            Err(ModelError::OpStateMismatch { .. })
        ));

        // 6. 删除拍号点
        let delete_op = Op::SetTimeSignaturePoint {
            tick: 960,
            old_time_signature: Some(TimeSignature {
                numerator: 3,
                denominator: 4,
            }),
            new_time_signature: None,
        };
        delete_op.apply(&mut doc).expect("删除拍号点必须成功");
        assert_eq!(doc.time_signature_map.get(&960), None);

        // 逆删除还原
        delete_op.apply_inverse(&mut doc).expect("逆删除");
        assert_eq!(
            doc.time_signature_map.get(&960),
            Some(&TimeSignature {
                numerator: 3,
                denominator: 4,
            })
        );

        // 7. 非法新拍号被拒
        let invalid_ts = Op::SetTimeSignaturePoint {
            tick: 1920,
            old_time_signature: None,
            new_time_signature: Some(TimeSignature {
                numerator: 0,
                denominator: 4,
            }),
        };
        assert_eq!(
            invalid_ts.apply(&mut doc),
            Err(ModelError::TimeSignatureNumeratorOutOfRange { value: 0 })
        );
    }

    /// `[MODEL-AST-002]` / `[ARCH-OPS-001]`：**署名可改且可逆**。
    ///
    /// 四条读数：
    /// ① 改动**只**落在 `author`（与"同工程只换 author"的克隆**逐字节**比较）；
    /// ② `inverse` 应用之后**逐字节**回到原状（`String` 克隆往返不丢字节）；
    /// ③ 陈旧的 `old_author`（不等于文档现值）必须报 `OpStateMismatch`，且文档逐字节不动；
    /// ④ ⚠ **多字节 UTF-8** 也要逐字节往返（`String` 的相等是字节序比较，
    ///    但这里仍显式用非 ASCII 证明"不是按字符数比较"）。
    #[test]
    fn set_author_is_reversible_and_rejects_a_stale_old_author() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let old_author = doc.author.clone();

        // ① 改动只落在 author 上（用非 ASCII，证明逐字节而非逐字符）。
        let new_author = "夜半 · Yeban".to_owned();
        let op = Op::SetAuthor {
            old_author: old_author.clone(),
            new_author: new_author.clone(),
        };
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        assert_eq!(doc.author, new_author, "author 必须变成新值");
        let mut expected = fixture_document();
        expected.author = new_author.clone();
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在 author 上"
        );

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 陈旧的 old_author 被拒，且文档逐字节不动。
        let stale = Op::SetAuthor {
            old_author: "别的人".to_owned(),
            new_author: new_author.clone(),
        };
        let stale_before = serde_json::to_vec(&doc).expect("s");
        let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch, 实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            stale_before,
            "被拒之后文档必须逐字节不动"
        );

        // ④ 长度相同但内容不同的旧值也必须被拒（逐字节，不是"长度相同就算相等"）。
        let same_len: String = "x".repeat(old_author.len().max(1));
        if same_len != old_author {
            let same_len_stale = Op::SetAuthor {
                old_author: same_len,
                new_author: new_author.clone(),
            };
            assert!(
                same_len_stale.precondition(&doc).is_err(),
                "等长但内容不同的旧值必须被拒"
            );
        }
    }

    /// `[ARCH-OPS-001]` / `[MODEL-AST-002]`：**音频片段增益可改且可逆**。
    ///
    /// 为什么必须有它：`ClipContent::Audio::gain_db` 在创建时由 `yeban_import_audio`
    /// 的 `gainDb` 写一次（`crates/yeban-mcp/src/domain/import_audio.rs:396` / `:501`），
    /// 而 `Op` 全集此前**没有**写它的变体 ⇒ ⭐ **音频片段建得出、增益改不了**。
    ///
    /// 七条读数：
    /// ① 改动**只**落在 `gain_db`（与"同工程只换 gain"的克隆**逐字节**比较）；
    /// ② `inverse` 应用之后**逐字节**回到原状；
    /// ③ 陈旧的 `old_gain_db` 必须报 `OpStateMismatch`，且文档逐字节不动；
    /// ④ **位不同**的旧值（`-0.0` vs `+0.0`）也被拒（逐位，⛔ 不是 `==`）；
    /// ⑤ 目标是 **MIDI 片段** ⇒ `ClipContentKindMismatch`（⛔ panic、⛔ 静默），文档不动；
    /// ⑥ 新值非有限 ⇒ `NonFiniteValue { field: "clip.audio.gain_db" }`，文档不动；
    /// ⑦ **值域敞开**：有限极值照收（现状只有有限性检查，**没有** dB 上下限）。
    #[test]
    fn set_clip_gain_is_reversible_and_rejects_a_stale_old_gain_and_a_midi_clip() {
        let f = fixture();
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let old_gain_db = match &doc.clip_pool[&f.audio_clip].content {
            ClipContent::Audio { gain_db, .. } => *gain_db,
            ClipContent::Midi { .. } => panic!("夹具的 audio_clip 必须是音频片段"),
        };
        assert_eq!(old_gain_db, 0.0, "夹具口径");

        // ① 改动只落在 gain_db 上。
        let op = Op::SetClipGain {
            clip_id: f.audio_clip,
            old_gain_db,
            new_gain_db: -6.0,
        };
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        let mut expected = fixture_document();
        let ClipContent::Audio { gain_db, .. } = &mut expected
            .clip_pool
            .get_mut(&f.audio_clip)
            .expect("条目")
            .content
        else {
            panic!("夹具的 audio_clip 必须是音频片段");
        };
        *gain_db = -6.0;
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在 gain_db 上（⛔ 不碰 name / asset / 摆放）"
        );

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 陈旧的 old_gain_db 被拒，且文档逐字节不动。
        let stale = Op::SetClipGain {
            clip_id: f.audio_clip,
            old_gain_db: 1.5,
            new_gain_db: -3.0,
        };
        let stale_before = serde_json::to_vec(&doc).expect("s");
        let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch, 实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            stale_before,
            "被拒之后文档必须逐字节不动"
        );

        // ④ `-0.0` 与 `+0.0` 数值相等但**位不同** ⇒ 逐位比较必须拒。
        assert!(!same_f32(-0.0, 0.0));
        let signed_zero_stale = Op::SetClipGain {
            clip_id: f.audio_clip,
            old_gain_db: -0.0,
            new_gain_db: -3.0,
        };
        assert!(
            signed_zero_stale.precondition(&doc).is_err(),
            "-0.0 与 +0.0 位不同, 必须判为陈旧载荷"
        );

        // ⑤ 目标是 MIDI 片段 ⇒ 内容类型门（⛔ panic ⛔ 静默）。
        let midi_target = Op::SetClipGain {
            clip_id: f.clip,
            old_gain_db: 0.0,
            new_gain_db: -3.0,
        };
        let midi_before = serde_json::to_vec(&doc).expect("s");
        let error = midi_target.apply(&mut doc).expect_err("MIDI 片段必须被拒");
        assert_eq!(
            error,
            ModelError::ClipContentKindMismatch { id: f.clip },
            "必须报既有的 ClipContentKindMismatch（⛔ 新变体）"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            midi_before,
            "被拒之后文档必须逐字节不动"
        );

        // ⑥ 非有限新值 ⇒ NonFiniteValue("clip.audio.gain_db")。
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let non_finite = Op::SetClipGain {
                clip_id: f.audio_clip,
                old_gain_db,
                new_gain_db: bad,
            };
            let error = non_finite
                .precondition(&doc)
                .expect_err("非有限新增益必须被拒");
            assert!(
                matches!(
                    error,
                    ModelError::NonFiniteValue {
                        field: "clip.audio.gain_db",
                        ..
                    }
                ),
                "必须报 NonFiniteValue(\"clip.audio.gain_db\"), 实际 {error:?}"
            );
        }

        // ⑦ 值域敞开：有限极值照收，且读回**逐位**相同（⛔ 不发明 dB 范围）。
        for extreme in [f32::MIN, f32::MAX, f32::MIN_POSITIVE, -0.0] {
            let op = Op::SetClipGain {
                clip_id: f.audio_clip,
                old_gain_db,
                new_gain_db: extreme,
            };
            op.precondition(&doc)
                .expect("有限极值必须被接受（dB 无模型级范围）");
            let mut landed = fixture_document();
            op.apply(&mut landed).expect("必须能应用");
            let ClipContent::Audio { gain_db, .. } = &landed.clip_pool[&f.audio_clip].content
            else {
                panic!("夹具的 audio_clip 必须是音频片段");
            };
            assert_eq!(
                gain_db.to_bits(),
                extreme.to_bits(),
                "读回必须逐位等于写入的有限极值（实测值 {extreme}）"
            );
        }
    }

    /// `SetPluginBinding` 只换设备的 `plugin` 绑定，且"陈旧载荷必被拒"、"非外部设备必被拒"。
    ///
    /// 四条读数：① 绑定：`old=None → new=Some`，写后设备 `plugin` 等于新绑定，
    /// 其余字段（id/name/kind）逐字不动；② 解绑：`old=Some → new=None`，
    /// 写后 `plugin` 为 `None`；③ 陈旧的 `old_binding` ⇒ `OpStateMismatch`，
    /// 文档逐字节不动；④ 非外部设备（`InternalInstrument`）带绑定 ⇒
    /// `PluginBindingKindMismatch`，文档不动。
    /// （T-FIX-2006413；2006412 的 MCP 层测试未合入 pack67，本测试走模型层直接构造 `Op`，
    /// 不依赖 MCP 写入口；GUI 接线缺口见 REPORT §4。）
    #[test]
    fn set_plugin_binding_binds_unbinds_and_rejects_stale_or_wrong_kind() {
        let f = fixture();
        let mut doc = fixture_document();
        let binding = PluginBinding {
            path: "stub:test-plugin.vst3".to_owned(),
            class: Some("TestPlugin".to_owned()),
            state: vec![1, 2, 3],
        };
        // 夹具口径：master 轨的 ext_device 是 ExternalEffect，初始无绑定。
        let device_before = doc.tracks[&f.master]
            .devices
            .iter()
            .find(|device| device.id == f.ext_device)
            .expect("夹具的 ext_device 必须在 master 轨");
        assert_eq!(device_before.plugin, None, "夹具口径：初始无绑定");
        assert_eq!(
            device_before.kind,
            crate::project::DeviceKind::ExternalEffect,
            "夹具口径"
        );

        // ① 绑定。
        let bind = Op::SetPluginBinding {
            track_id: f.master,
            device_id: f.ext_device,
            old_binding: None,
            new_binding: Some(binding.clone()),
        };
        bind.precondition(&doc).expect("绑定前置条件必须成立");
        bind.apply(&mut doc).expect("绑定必须能应用");
        let device_after = doc.tracks[&f.master]
            .devices
            .iter()
            .find(|device| device.id == f.ext_device)
            .expect("设备仍在");
        assert_eq!(
            device_after.plugin,
            Some(binding.clone()),
            "绑定后 plugin 必须等于新绑定"
        );
        assert_eq!(device_after.id, f.ext_device, "id 不动");
        assert_eq!(device_after.name, "External FX", "name 不动");
        assert_eq!(
            device_after.kind,
            crate::project::DeviceKind::ExternalEffect,
            "kind 不动"
        );

        // ② 解绑。
        let unbind = Op::SetPluginBinding {
            track_id: f.master,
            device_id: f.ext_device,
            old_binding: Some(binding.clone()),
            new_binding: None,
        };
        unbind.precondition(&doc).expect("解绑前置条件必须成立");
        unbind.apply(&mut doc).expect("解绑必须能应用");
        let device_unbound = doc.tracks[&f.master]
            .devices
            .iter()
            .find(|device| device.id == f.ext_device)
            .expect("设备仍在");
        assert_eq!(device_unbound.plugin, None, "解绑后 plugin 必须为 None");

        // ③ 陈旧的 old_binding ⇒ OpStateMismatch，文档不动。
        let before_stale = serde_json::to_vec(&doc).expect("序列化");
        let stale = Op::SetPluginBinding {
            track_id: f.master,
            device_id: f.ext_device,
            old_binding: Some(binding.clone()),
            new_binding: None,
        };
        let error = stale.precondition(&doc).expect_err("陈旧载荷必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch，实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("序列化"),
            before_stale,
            "陈旧拒绝后文档必须逐字节不动"
        );

        // ④ 非外部设备带绑定 ⇒ PluginBindingKindMismatch，文档不动。
        let before_kind = serde_json::to_vec(&doc).expect("序列化");
        let wrong_kind = Op::SetPluginBinding {
            track_id: f.lead,
            device_id: f.device,
            old_binding: None,
            new_binding: Some(binding.clone()),
        };
        let error = wrong_kind
            .precondition(&doc)
            .expect_err("非外部设备带绑定必须被拒");
        assert!(
            matches!(
                error,
                ModelError::PluginBindingKindMismatch {
                    kind: crate::project::DeviceKind::InternalInstrument
                }
            ),
            "必须报 PluginBindingKindMismatch(InternalInstrument)，实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("序列化"),
            before_kind,
            "kind 拒绝后文档必须逐字节不动"
        );
    }

    /// `SetClipAsset` 只换音频片段的资产引用，且"陈旧载荷必被拒"。
    ///
    /// 六条读数：① 改动**只**落在 `asset` 上（与"同工程只换这一个字段"的克隆
    /// **逐字节**比较）；② 逆操作**逐字节**回到原状；③ 陈旧的 `old_asset` ⇒
    /// `OpStateMismatch`，文档逐字节不动；④ 目标是 **MIDI 片段** ⇒
    /// `ClipContentKindMismatch`（⛔ panic、⛔ 静默），文档不动；
    /// ⑤ 新资产**未注册** ⇒ `OpStateMismatch`（⛔ 不留悬空引用），文档不动；
    /// ⑥ 与 `SetAsset` 同提交按序施加时成立（先注册、后换引用），且旧资产
    /// 索引项仍在（历史提交仍引用它）。
    #[test]
    fn set_clip_asset_swaps_only_the_asset_and_rejects_stale_or_unregistered() {
        let f = fixture();
        let mut doc = fixture_document();
        let old_asset = match &doc.clip_pool[&f.audio_clip].content {
            ClipContent::Audio { asset, .. } => asset.clone(),
            ClipContent::Midi { .. } => panic!("夹具的 audio_clip 必须是音频片段"),
        };
        assert_eq!(old_asset, kick_asset(), "夹具口径");
        let new_asset = crate::ids::AssetHash::of_bytes(b"kick-corrected");
        let corrected = AssetMetadata {
            hash: new_asset.clone(),
            original_path: "samples/kick-corrected.wav".to_owned(),
            byte_len: 2_048,
            media_kind: MediaKind::Audio,
            license: "CC0-1.0".to_owned(),

            frames: None,
            sample_rate: None,
        };

        // ⑤ 新资产未注册时先拒（顺序在 ① 之前：`kick-unregistered` 不在夹具里；
        // `kick-corrected` 已在夹具里注册，⛔ 不能拿它当"未注册"的例子）。
        let unregistered = Op::SetClipAsset {
            clip_id: f.audio_clip,
            old_asset: old_asset.clone(),
            new_asset: crate::ids::AssetHash::of_bytes(b"kick-unregistered"),
        };
        let error = unregistered
            .precondition(&doc)
            .expect_err("未注册的新资产必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch, 实际 {error:?}"
        );

        doc.assets.insert(new_asset.clone(), corrected);
        // ⚠ `before` 在注册新资产之后取：逆操作只还原因引用，⛔ 不动 assets 表。
        let before = serde_json::to_vec(&doc).expect("序列化");

        // ① 改动只落在 asset 上。
        let op = Op::SetClipAsset {
            clip_id: f.audio_clip,
            old_asset: old_asset.clone(),
            new_asset: new_asset.clone(),
        };
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        let mut expected = fixture_document();
        expected.assets.insert(
            new_asset.clone(),
            AssetMetadata {
                hash: new_asset.clone(),
                original_path: "samples/kick-corrected.wav".to_owned(),
                byte_len: 2_048,
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),

                frames: None,
                sample_rate: None,
            },
        );
        let ClipContent::Audio { asset, .. } = &mut expected
            .clip_pool
            .get_mut(&f.audio_clip)
            .expect("条目")
            .content
        else {
            panic!("夹具的 audio_clip 必须是音频片段");
        };
        *asset = new_asset.clone();
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在 asset 上（⛔ 不碰 name / gain_db / 摆放）"
        );

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 陈旧的 old_asset 被拒，且文档逐字节不动。
        let stale = Op::SetClipAsset {
            clip_id: f.audio_clip,
            old_asset: crate::ids::AssetHash::of_bytes(b"other"),
            new_asset: new_asset.clone(),
        };
        let stale_before = serde_json::to_vec(&doc).expect("s");
        let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch, 实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            stale_before,
            "被拒之后文档必须逐字节不动"
        );

        // ④ 目标是 MIDI 片段 ⇒ 内容类型门（⛔ panic ⛔ 静默）。
        let midi_target = Op::SetClipAsset {
            clip_id: f.clip,
            old_asset: old_asset.clone(),
            new_asset: new_asset.clone(),
        };
        let midi_before = serde_json::to_vec(&doc).expect("s");
        let error = midi_target.apply(&mut doc).expect_err("MIDI 片段必须被拒");
        assert_eq!(
            error,
            ModelError::ClipContentKindMismatch { id: f.clip },
            "必须报既有的 ClipContentKindMismatch（⛔ 新变体）"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            midi_before,
            "被拒之后文档必须逐字节不动"
        );

        // ⑥ 与 SetAsset 同提交按序施加：先注册、后换引用，旧资产仍在。
        // ⚠ 用第三份资产（`kick-batch`）：`kick-corrected` 已在夹具里注册，
        // 拿它当"先注册"的例子会撞"已存在"的前置条件。
        let batch_asset = crate::ids::AssetHash::of_bytes(b"kick-batch");
        let mut staged = fixture_document();
        let batch = Op::Batch {
            ops: vec![
                Op::SetAsset {
                    asset_hash: batch_asset.clone(),
                    old_asset: None,
                    new_asset: AssetMetadata {
                        hash: batch_asset.clone(),
                        original_path: "samples/kick-batch.wav".to_owned(),
                        byte_len: 2_048,
                        media_kind: MediaKind::Audio,
                        license: "CC0-1.0".to_owned(),

                        frames: None,
                        sample_rate: None,
                    },
                },
                Op::SetClipAsset {
                    clip_id: f.audio_clip,
                    old_asset: old_asset.clone(),
                    new_asset: batch_asset.clone(),
                },
            ],
            description: "otcp deliver".to_owned(),
        };
        batch
            .apply(&mut staged)
            .expect("同提交先注册后换引用必须成立");
        let ClipContent::Audio { asset, .. } = &staged.clip_pool[&f.audio_clip].content else {
            panic!("夹具的 audio_clip 必须是音频片段");
        };
        assert_eq!(asset, &batch_asset);
        assert!(
            staged.assets.contains_key(&old_asset),
            "旧资产索引项必须仍在（历史提交仍引用它）"
        );
    }

    /// `SetNoteExpression` 只写三个表现力字段，且"陈旧载荷必被拒"（`#329`）。
    ///
    /// 七条读数：① 改动**只**落在这三个字段上（与"同工程只换这三个字段"的克隆
    /// **逐字节**比较）；② 逆操作**逐字节**回到原状；③ 三个旧值**任一**对不上 ⇒
    /// `OpStateMismatch`，文档逐字节不动；④ `probability` 是**逐位**比较
    /// （`-0.0` 与 `+0.0` 位不同 ⇒ 陈旧）；⑤ `None` 是**一等状态**（改回 `None` 合法，
    /// 逆操作把 `Some` 还原）；⑥ 值域**照抄** [`MidiNote::validate`] 三条（越界报
    /// **既有**错误变体，⛔ 不自造）；⑦ 音符/片段不存在、片段不是 MIDI ⇒ 既有错误。
    #[test]
    fn set_note_expression_writes_three_fields_and_rejects_stale_or_out_of_range() {
        fn write(
            doc: &mut YebanProjectV1,
            f: &Fixture,
            probability: Option<f32>,
            ratchet: Option<u8>,
            micro: Option<i16>,
        ) {
            let note = doc
                .clip_pool
                .get_mut(&f.clip)
                .expect("夹具片段")
                .content
                .notes_mut()
                .expect("MIDI 片段")
                .get_mut(&f.note)
                .expect("夹具音符");
            note.probability = probability;
            note.ratchet = ratchet;
            note.micro_timing_ticks = micro;
        }

        let f = fixture();
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let original = doc.note(&f.clip, &f.note).expect("音符").clone();
        assert_eq!(original.probability, None, "夹具口径");
        assert_eq!(original.ratchet, None, "夹具口径");
        assert_eq!(original.micro_timing_ticks, None, "夹具口径");

        // 枚举变体不支持结构体更新语法（E0436）⇒ 用闭包把三个身份固定住，
        // 六个"前 / 后"值作为参数。
        let mk = |old_p: Option<f32>,
                  old_r: Option<u8>,
                  old_m: Option<i16>,
                  new_p: Option<f32>,
                  new_r: Option<u8>,
                  new_m: Option<i16>| {
            Op::SetNoteExpression {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_probability: old_p,
                old_ratchet: old_r,
                old_micro_timing_ticks: old_m,
                new_probability: new_p,
                new_ratchet: new_r,
                new_micro_timing_ticks: new_m,
            }
        };

        let op = mk(None, None, None, Some(0.75), Some(3), Some(-17));
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");

        // ① 改动只落在这三个字段上。
        let mut expected = fixture_document();
        write(&mut expected, &f, Some(0.75), Some(3), Some(-17));
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在这三个表现力字段上（⛔ 不碰 id / 时间 / 音高 / 力度 / 滑音）"
        );

        // 读回**逐位**（`f32` 不用 `==`）。
        let landed = doc.note(&f.clip, &f.note).expect("音符");
        assert_eq!(
            landed.probability.map(f32::to_bits),
            Some(0.75_f32.to_bits()),
            "probability 读回必须逐位相同"
        );
        assert_eq!(landed.ratchet, Some(3));
        assert_eq!(landed.micro_timing_ticks, Some(-17));

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 三个旧值**任一**对不上 ⇒ OpStateMismatch，且文档不动。
        for (label, stale) in [
            (
                "概率",
                mk(Some(0.5), None, None, Some(0.75), Some(3), Some(-17)),
            ),
            (
                "连击",
                mk(None, Some(1), None, Some(0.75), Some(3), Some(-17)),
            ),
            (
                "微时序",
                mk(None, None, Some(0), Some(0.75), Some(3), Some(-17)),
            ),
        ] {
            let snapshot = serde_json::to_vec(&doc).expect("s");
            let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
            assert!(
                matches!(error, ModelError::OpStateMismatch { .. }),
                "{label}: 必须报 OpStateMismatch, 实际 {error:?}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("s"),
                snapshot,
                "{label}: 被拒之后文档必须逐字节不动"
            );
        }

        // ④ `-0.0` 与 `+0.0` 数值相等但**位不同** ⇒ 逐位比较必须拒。
        let mut signed_zero_doc = fixture_document();
        let set_zero = mk(None, None, None, Some(0.0), None, None);
        set_zero.apply(&mut signed_zero_doc).expect("写 +0.0");
        let signed_zero_stale = mk(Some(-0.0), None, None, Some(0.5), None, None);
        assert!(
            signed_zero_stale.precondition(&signed_zero_doc).is_err(),
            "-0.0 与 +0.0 位不同, 必须判为陈旧载荷"
        );

        // ⑤ `None` 是一等状态：写回 None 合法，逆操作把 Some 还原。
        let mut clear_doc = fixture_document();
        set_zero.apply(&mut clear_doc).expect("先写 Some(0.0)");
        let clear = mk(Some(0.0), None, None, None, None, None);
        clear.apply(&mut clear_doc).expect("清空必须合法");
        assert_eq!(
            clear_doc.note(&f.clip, &f.note).expect("音符").probability,
            None,
            "None 是明确的一等状态"
        );
        clear.apply_inverse(&mut clear_doc).expect("逆必须能应用");
        assert_eq!(
            clear_doc
                .note(&f.clip, &f.note)
                .expect("音符")
                .probability
                .map(f32::to_bits),
            Some(0.0_f32.to_bits()),
            "逆操作必须把 Some(0.0) 还原"
        );

        // ⑥ 值域照抄 `MidiNote::validate` 三条：越界报**既有**变体。
        // ⚠ 三元组直接写在 `Vec` 上会撞 `clippy::type_complexity` ⇒ 按 clippy 的建议
        // 提取别名（与 `notes.rs` 的 `type Row<'a>` 同一做法，⛔ 不用 `#[allow]` 掩盖）。
        type OutOfRange = (Op, fn(&ModelError) -> bool, &'static str);
        let out_of_range: Vec<OutOfRange> = vec![
            (
                mk(None, None, None, Some(1.5), None, None),
                |error| matches!(error, ModelError::ProbabilityOutOfRange { .. }),
                "0..=1 上界",
            ),
            (
                mk(None, None, None, Some(f32::NAN), None, None),
                |error| matches!(error, ModelError::ProbabilityOutOfRange { .. }),
                "NaN",
            ),
            (
                mk(None, None, None, Some(f32::INFINITY), None, None),
                |error| matches!(error, ModelError::ProbabilityOutOfRange { .. }),
                "∞",
            ),
            (
                mk(None, None, None, None, Some(0), None),
                |error| matches!(error, ModelError::RatchetOutOfRange { .. }),
                "连击下界 0",
            ),
            (
                mk(None, None, None, None, Some(17), None),
                |error| matches!(error, ModelError::RatchetOutOfRange { .. }),
                "连击上界 17",
            ),
            (
                mk(None, None, None, None, None, Some(-241)),
                |error| matches!(error, ModelError::MicroTimingOutOfRange { .. }),
                "微时序下界 -241",
            ),
            (
                mk(None, None, None, None, None, Some(241)),
                |error| matches!(error, ModelError::MicroTimingOutOfRange { .. }),
                "微时序上界 241",
            ),
        ];
        for (candidate, matches_error, label) in out_of_range {
            let snapshot = serde_json::to_vec(&doc).expect("s");
            let error = candidate.precondition(&doc).expect_err("越界值必须被拒");
            assert!(
                matches_error(&error),
                "{label}: 必须报既有变体, 实际 {error:?}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("s"),
                snapshot,
                "{label}: 被拒之后文档必须逐字节不动"
            );
        }
        // 区间端点照收，读回逐位相同。
        for (probability, ratchet, micro) in [
            (Some(0.0), Some(1), Some(-240)),
            (Some(1.0), Some(16), Some(240)),
        ] {
            let mut landed_doc = fixture_document();
            mk(None, None, None, probability, ratchet, micro)
                .apply(&mut landed_doc)
                .expect("端点必须被接受");
            let landed = landed_doc.note(&f.clip, &f.note).expect("音符");
            assert_eq!(
                landed.probability.map(f32::to_bits),
                probability.map(f32::to_bits)
            );
            assert_eq!(landed.ratchet, ratchet);
            assert_eq!(landed.micro_timing_ticks, micro);
        }

        // ⑦ 音符/片段不存在、片段不是 MIDI ⇒ 既有错误（⛔ 新变体）。
        let ghost = EntityId::from_str("01J8ZQ00000000000000000999").expect("ULID");
        let cases: Vec<(Op, ModelError)> = vec![
            (
                Op::SetNoteExpression {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note_id: ghost,
                    old_probability: None,
                    old_ratchet: None,
                    old_micro_timing_ticks: None,
                    new_probability: Some(0.5),
                    new_ratchet: None,
                    new_micro_timing_ticks: None,
                },
                ModelError::NoteNotFound { id: ghost },
            ),
            (
                Op::SetNoteExpression {
                    track_id: f.lead,
                    clip_id: ghost,
                    note_id: f.note,
                    old_probability: None,
                    old_ratchet: None,
                    old_micro_timing_ticks: None,
                    new_probability: Some(0.5),
                    new_ratchet: None,
                    new_micro_timing_ticks: None,
                },
                ModelError::ClipNotFound { id: ghost },
            ),
            (
                Op::SetNoteExpression {
                    track_id: f.lead,
                    clip_id: f.audio_clip,
                    note_id: f.note,
                    old_probability: None,
                    old_ratchet: None,
                    old_micro_timing_ticks: None,
                    new_probability: Some(0.5),
                    new_ratchet: None,
                    new_micro_timing_ticks: None,
                },
                ModelError::ClipContentKindMismatch { id: f.audio_clip },
            ),
            (
                Op::SetNoteExpression {
                    track_id: ghost,
                    clip_id: f.clip,
                    note_id: f.note,
                    old_probability: None,
                    old_ratchet: None,
                    old_micro_timing_ticks: None,
                    new_probability: Some(0.5),
                    new_ratchet: None,
                    new_micro_timing_ticks: None,
                },
                ModelError::TrackNotFound { id: ghost },
            ),
        ];
        for (candidate, expected) in cases {
            let error = candidate.apply(&mut doc).expect_err("目标缺失必须被拒");
            assert_eq!(error, expected, "必须复用既有错误变体（⛔ 造新变体）");
        }
    }

    /// `SetNotePitchShape`：只写弯音/滑音两个字段、身份不变、陈旧载荷必被拒、
    /// 值域错误**复用模型既有变体**、清空与"不变"可区分（`#334`）。
    ///
    /// 八条读数：
    /// ① 改动**只**落在这两个字段上（与"同工程只换这两个字段"的克隆**逐字节**比较），
    ///    且 `EntityId` **不变** —— 这正是本变体存在的理由（删 + 加会换身份，而那会
    ///    改变 `MidiNote::triggers` 的确定性哈希结果）；
    /// ② 逆操作**逐字节**回到原状；
    /// ③ 两个旧值**任一**对不上 ⇒ `OpStateMismatch`，文档逐字节不动；
    /// ④ 弯音边界：±1200 收、±1201 拒（`PitchBendCentsOutOfRange`），tick `[0,480]`
    ///    收、`[480,480]`/`[480,240]` 拒（`PitchBendTicksNotAscending`），首点 240 收
    ///    （D4），末点超过时值也收（D6）；
    /// ⑤ 错误顺序照抄模型：升序**先于** `cents`（`[(0,1201),(0,0)]` 报升序，D7）；
    /// ⑥ 滑音边界：`target_pitch` 127 收 / 128 拒（`PitchOutOfRange`），
    ///    `duration_ticks` 0 拒（`ZeroDuration`）；
    /// ⑦ 清空：弯音 `[]`、滑音 `None` 都合法，且与"值不变"可区分；
    /// ⑧ 目标缺失/片段类型不符 ⇒ 既有错误（⛔ 新变体）。
    #[test]
    fn set_note_pitch_shape_writes_two_fields_and_rejects_stale_and_out_of_range() {
        let f = fixture();
        let slide = SlideConfig {
            duration_ticks: 240,
            target_pitch: 72,
            curve: crate::music::CurveType::SCurve,
        };
        let bend = vec![(0u64, 0i16), (240, 200)];

        // 枚举变体不支持结构体更新语法 ⇒ 用闭包固定三个身份，四个"前/后"值作参数。
        let mk = |old_bend: &[(u64, i16)],
                  old_slide: Option<SlideConfig>,
                  new_bend: &[(u64, i16)],
                  new_slide: Option<SlideConfig>| {
            Op::SetNotePitchShape {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                old_bend: old_bend.to_vec(),
                old_slide,
                new_bend: new_bend.to_vec(),
                new_slide,
            }
        };

        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let original = doc.note(&f.clip, &f.note).expect("音符").clone();
        assert!(original.pitch_bend_curve.is_empty(), "夹具口径：无弯音");
        assert_eq!(original.slide, None, "夹具口径：无滑音");

        // ① 只改两个字段 + 身份不变 + 结果过 `validate()`。
        let op = mk(&[], None, &bend, Some(slide));
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        let landed = doc.note(&f.clip, &f.note).expect("音符");
        assert_eq!(landed.id, f.note, "身份必须不变（这是本变体的全部意义）");
        assert_eq!(landed.pitch_bend_curve, bend, "弯音必须逐点读回");
        assert_eq!(landed.slide, Some(slide), "滑音必须逐字段读回");
        landed
            .validate()
            .expect("写出来的音符必须过模型自己的 `validate()`");
        let mut expected = fixture_document();
        let target = expected.note_mut(&f.clip, &f.note).expect("音符");
        target.pitch_bend_curve = bend.clone();
        target.slide = Some(slide);
        assert_eq!(
            serde_json::to_vec(&doc).expect("序列化"),
            serde_json::to_vec(&expected).expect("序列化"),
            "改动必须**只**落在这两个音高形状字段上（⛔ 不碰 id / 时间 / 音高 / 力度 / 表情 / 歌词）"
        );

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("序列化"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 两个旧值任一不符 ⇒ OpStateMismatch，且文档不动。
        for (label, stale) in [
            ("弯音", mk(&[(0, 1)], None, &bend, Some(slide))),
            (
                "滑音",
                mk(
                    &[],
                    Some(SlideConfig {
                        duration_ticks: 480,
                        target_pitch: 60,
                        curve: crate::music::CurveType::Linear,
                    }),
                    &bend,
                    None,
                ),
            ),
        ] {
            let snapshot = serde_json::to_vec(&doc).expect("序列化");
            assert_eq!(
                stale.precondition(&doc).expect_err("陈旧载荷必须被拒"),
                ModelError::OpStateMismatch {
                    op: "SetNotePitchShape"
                },
                "{label}: 陈旧载荷必须报 OpStateMismatch"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("序列化"),
                snapshot,
                "{label}: 被拒之后文档必须逐字节不动"
            );
        }

        // ④⑤ 弯音形状与值域：接受的正对照 + 拒绝的**精确**模型变体。
        // 三元组直接写会撞 `clippy::type_complexity` ⇒ 按 clippy 建议提取别名
        // （与同文件 `set_note_expression...` 的 `type OutOfRange` 同一做法）。
        type BendReject = (Vec<(u64, i16)>, ModelError, &'static str);
        let rejected: Vec<BendReject> = vec![
            (
                vec![(0, 1_201)],
                ModelError::PitchBendCentsOutOfRange {
                    value: 1_201,
                    tick: 0,
                },
                "cents 上界 1201",
            ),
            (
                vec![(0, -1_201)],
                ModelError::PitchBendCentsOutOfRange {
                    value: -1_201,
                    tick: 0,
                },
                "cents 下界 -1201",
            ),
            (
                vec![(0, 1_201), (0, 0)],
                ModelError::PitchBendTicksNotAscending {
                    previous: 0,
                    tick: 0,
                },
                "升序先于 cents（ADR-0012 D7）",
            ),
        ];
        for (curve, expected_error, label) in rejected {
            let fresh = fixture_document();
            assert_eq!(
                mk(&[], None, &curve, None)
                    .precondition(&fresh)
                    .expect_err("必须被拒"),
                expected_error,
                "{label}: 必须复用模型既有变体"
            );
        }
        // 接受的正对照：`[0,480]`（含 cents 端点 ±1200）、首点 240（D4）、
        // 末点超过时值（D6）都必须合法。
        for curve in [
            vec![(0u64, 0i16), (480, 480)],
            vec![(0, -1_200), (480, 1_200)],
            vec![(240, 200)],
            vec![(0, 0), (960, 200)],
        ] {
            let mut fresh = fixture_document();
            mk(&[], None, &curve, None)
                .apply(&mut fresh)
                .unwrap_or_else(|error| panic!("曲线 {curve:?} 必须被接受, 实际 {error:?}"));
            fresh
                .note(&f.clip, &f.note)
                .expect("音符")
                .validate()
                .expect("合法");
        }
        for (curve, label) in [
            (vec![(480u64, 0i16), (480, 0)], "重复 tick"),
            (vec![(480u64, 0i16), (240, 0)], "倒退 tick"),
        ] {
            let fresh = fixture_document();
            assert_eq!(
                mk(&[], None, &curve, None)
                    .precondition(&fresh)
                    .expect_err("必须被拒"),
                ModelError::PitchBendTicksNotAscending {
                    previous: curve[0].0,
                    tick: curve[1].0,
                },
                "{label}: 必须复用模型既有变体"
            );
        }

        // ⑥ 滑音边界：target 127 收 / 128 拒；duration 0 拒。
        for target in [0u8, 127] {
            let mut fresh = fixture_document();
            mk(
                &[],
                None,
                &[],
                Some(SlideConfig {
                    duration_ticks: 480,
                    target_pitch: target,
                    curve: crate::music::CurveType::Linear,
                }),
            )
            .apply(&mut fresh)
            .unwrap_or_else(|error| panic!("target_pitch {target} 必须被接受, 实际 {error:?}"));
        }
        for (slide, expected_error) in [
            (
                SlideConfig {
                    duration_ticks: 480,
                    target_pitch: 128,
                    curve: crate::music::CurveType::Linear,
                },
                ModelError::PitchOutOfRange { value: 128 },
            ),
            (
                SlideConfig {
                    duration_ticks: 0,
                    target_pitch: 60,
                    curve: crate::music::CurveType::Linear,
                },
                ModelError::ZeroDuration,
            ),
        ] {
            let fresh = fixture_document();
            assert_eq!(
                mk(&[], None, &[], Some(slide))
                    .precondition(&fresh)
                    .expect_err("必须被拒"),
                expected_error,
                "滑音值域必须复用模型既有变体"
            );
        }

        // ⑦ 清空 vs 不变：两者都合法，但结果可区分。
        let mut clear_doc = fixture_document();
        mk(&[], None, &bend, Some(slide))
            .apply(&mut clear_doc)
            .expect("先写入形状");
        let unchanged = mk(&bend, Some(slide), &bend, Some(slide));
        let changed_before = serde_json::to_vec(&clear_doc).expect("序列化");
        unchanged.apply(&mut clear_doc).expect("原值写回必须合法");
        assert_eq!(
            serde_json::to_vec(&clear_doc).expect("序列化"),
            changed_before,
            "\"不变\"必须真的什么都不改"
        );
        let clear = mk(&bend, Some(slide), &[], None);
        clear.apply(&mut clear_doc).expect("清空必须合法");
        let cleared = clear_doc.note(&f.clip, &f.note).expect("音符");
        assert!(
            cleared.pitch_bend_curve.is_empty(),
            "弯音清空的唯一拼法是空 Vec"
        );
        assert_eq!(cleared.slide, None, "滑音清空是 None");
        cleared.validate().expect("清空后的音符仍然合法");
        assert_ne!(
            serde_json::to_vec(&clear_doc).expect("序列化"),
            changed_before,
            "清空必须与\"不变\"可区分"
        );

        // ⑧ 目标缺失 / 片段类型不符 ⇒ 既有错误。
        let ghost = EntityId::from_str("01J8ZQ00000000000000000999").expect("ULID");
        let cases: Vec<(Op, ModelError)> = vec![
            (
                Op::SetNotePitchShape {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note_id: ghost,
                    old_bend: Vec::new(),
                    old_slide: None,
                    new_bend: Vec::new(),
                    new_slide: None,
                },
                ModelError::NoteNotFound { id: ghost },
            ),
            (
                Op::SetNotePitchShape {
                    track_id: f.lead,
                    clip_id: ghost,
                    note_id: f.note,
                    old_bend: Vec::new(),
                    old_slide: None,
                    new_bend: Vec::new(),
                    new_slide: None,
                },
                ModelError::ClipNotFound { id: ghost },
            ),
            (
                Op::SetNotePitchShape {
                    track_id: f.lead,
                    clip_id: f.audio_clip,
                    note_id: f.note,
                    old_bend: Vec::new(),
                    old_slide: None,
                    new_bend: Vec::new(),
                    new_slide: None,
                },
                ModelError::ClipContentKindMismatch { id: f.audio_clip },
            ),
            (
                Op::SetNotePitchShape {
                    track_id: ghost,
                    clip_id: f.clip,
                    note_id: f.note,
                    old_bend: Vec::new(),
                    old_slide: None,
                    new_bend: Vec::new(),
                    new_slide: None,
                },
                ModelError::TrackNotFound { id: ghost },
            ),
        ];
        for (candidate, expected) in cases {
            let mut fresh = fixture_document();
            assert_eq!(
                candidate.apply(&mut fresh).expect_err("目标缺失必须被拒"),
                expected,
                "必须复用既有错误变体（⛔ 造新变体）"
            );
        }
    }

    /// `SetNotePitchBendPoint`（ADR-0019）：**逐点**插入 / 改值 / 删除弯音点。
    ///
    /// 七条读数：
    /// ① 插入按 tick **升序**落位（前面 / 中间 / 末尾三个位置），⛔ 不重排邻居；
    /// ② 改值只换**那一个** tick 的 cents；③ 删点只让**那一个** tick 消失；
    /// ④ 三种形态的逆操作都**逐字节**回到原状；
    /// ⑤ 陈旧载荷（旧值与现值不符）⇒ `OpStateMismatch`，文档不动；
    /// ⑥ `cents` 越界 ⇒ `PitchBendCentsOutOfRange`（`tick` 是**这一个**点）；
    /// ⑦ 两边都 `None` ⇒ `OpStateMismatch`；目标缺失 ⇒ 既有错误变体。
    #[test]
    fn set_note_pitch_bend_point_inserts_updates_and_deletes_one_point() {
        let f = fixture();
        let seeded = vec![(0u64, 0i16), (240, 100), (480, 200)];

        let mk =
            |tick: u64, old_cents: Option<i16>, new_cents: Option<i16>| Op::SetNotePitchBendPoint {
                track_id: f.lead,
                clip_id: f.clip,
                note_id: f.note,
                tick,
                old_cents,
                new_cents,
            };

        let mut doc = fixture_document();
        doc.note_mut(&f.clip, &f.note)
            .expect("音符")
            .pitch_bend_curve = seeded.clone();
        let before = serde_json::to_vec(&doc).expect("序列化");

        // ① 插入：前面 / 中间 / 末尾。
        for (tick, cents, expected) in [
            (60u64, 40i16, vec![(0, 0), (60, 40), (240, 100), (480, 200)]),
            (120, -50, vec![(0, 0), (120, -50), (240, 100), (480, 200)]),
            (960, 300, vec![(0, 0), (240, 100), (480, 200), (960, 300)]),
        ] {
            let mut fresh = fixture_document();
            fresh
                .note_mut(&f.clip, &f.note)
                .expect("音符")
                .pitch_bend_curve = seeded.clone();
            let snapshot = serde_json::to_vec(&fresh).expect("序列化");
            let op = mk(tick, None, Some(cents));
            op.apply(&mut fresh)
                .unwrap_or_else(|error| panic!("tick {tick} 插入必须合法, 实际 {error:?}"));
            let note = fresh.note(&f.clip, &f.note).expect("音符");
            assert_eq!(note.id, f.note, "身份必须不变");
            assert_eq!(
                note.pitch_bend_curve, expected,
                "tick {tick}: 必须按升序落位, ⛔ 不重排邻居"
            );
            note.validate()
                .expect("写出来的音符必须过模型自己的 `validate()`");
            op.apply_inverse(&mut fresh).expect("逆必须能应用");
            assert_eq!(
                serde_json::to_vec(&fresh).expect("序列化"),
                snapshot,
                "tick {tick}: 插入的逆必须逐字节回到原状"
            );
        }

        // ② 改值：只动这一个 tick 的 cents。
        let mut updated = fixture_document();
        updated
            .note_mut(&f.clip, &f.note)
            .expect("音符")
            .pitch_bend_curve = seeded.clone();
        let op = mk(240, Some(100), Some(-300));
        op.apply(&mut updated).expect("改值必须合法");
        assert_eq!(
            updated
                .note(&f.clip, &f.note)
                .expect("音符")
                .pitch_bend_curve,
            vec![(0, 0), (240, -300), (480, 200)],
            "改值必须只动这一个 tick"
        );
        op.apply_inverse(&mut updated).expect("逆必须能应用");
        assert_eq!(
            updated
                .note(&f.clip, &f.note)
                .expect("音符")
                .pitch_bend_curve,
            seeded,
            "改值的逆必须逐字节回到原状"
        );

        // ③ 删点：只让这一个 tick 消失。
        let mut deleted = fixture_document();
        deleted
            .note_mut(&f.clip, &f.note)
            .expect("音符")
            .pitch_bend_curve = seeded.clone();
        let op = mk(240, Some(100), None);
        op.apply(&mut deleted).expect("删点必须合法");
        assert_eq!(
            deleted
                .note(&f.clip, &f.note)
                .expect("音符")
                .pitch_bend_curve,
            vec![(0, 0), (480, 200)],
            "删点必须只让这一个 tick 消失"
        );
        op.apply_inverse(&mut deleted).expect("逆必须能应用");
        assert_eq!(
            deleted
                .note(&f.clip, &f.note)
                .expect("音符")
                .pitch_bend_curve,
            seeded,
            "删点的逆必须逐字节回到原状"
        );

        // ⑤ 陈旧载荷：旧值与现值不符（含"有→无"与"无→有"两个方向）。
        for (label, stale) in [
            ("已有点的旧值不符", mk(240, Some(101), Some(0))),
            ("把不存在的点当已存在", mk(120, Some(0), Some(0))),
            ("把已有点当不存在", mk(240, None, Some(0))),
        ] {
            assert_eq!(
                stale.precondition(&doc).expect_err("陈旧载荷必须被拒"),
                ModelError::OpStateMismatch {
                    op: "SetNotePitchBendPoint"
                },
                "{label}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("序列化"),
                before,
                "{label}: 被拒之后文档必须逐字节不动"
            );
        }

        // ⑥ 值域：边界 ±1200 收，±1201 拒；`tick` 必须是**这一个**点的 tick。
        for (cents, expected_error) in [
            (
                1_201i16,
                ModelError::PitchBendCentsOutOfRange {
                    value: 1_201,
                    tick: 120,
                },
            ),
            (
                -1_201,
                ModelError::PitchBendCentsOutOfRange {
                    value: -1_201,
                    tick: 120,
                },
            ),
        ] {
            let fresh = fixture_document();
            assert_eq!(
                mk(120, None, Some(cents))
                    .precondition(&fresh)
                    .expect_err("越界必须被拒"),
                expected_error
            );
        }
        for cents in [-1_200i16, 0, 1_200] {
            let mut fresh = fixture_document();
            mk(120, None, Some(cents))
                .apply(&mut fresh)
                .unwrap_or_else(|error| panic!("cents {cents} 必须被接受, 实际 {error:?}"));
        }

        // ⑦ 两边都 `None` ⇒ 无意义。
        let fresh = fixture_document();
        assert_eq!(
            mk(120, None, None)
                .precondition(&fresh)
                .expect_err("两边都 None 必须被拒"),
            ModelError::OpStateMismatch {
                op: "SetNotePitchBendPoint"
            }
        );

        // ⑧ 目标缺失 / 片段类型不符 ⇒ 既有错误变体。
        let ghost = EntityId::from_str("01J8ZQ00000000000000000999").expect("ULID");
        for (candidate, expected) in [
            (
                Op::SetNotePitchBendPoint {
                    track_id: f.lead,
                    clip_id: f.clip,
                    note_id: ghost,
                    tick: 120,
                    old_cents: None,
                    new_cents: Some(0),
                },
                ModelError::NoteNotFound { id: ghost },
            ),
            (
                Op::SetNotePitchBendPoint {
                    track_id: f.lead,
                    clip_id: ghost,
                    note_id: f.note,
                    tick: 120,
                    old_cents: None,
                    new_cents: Some(0),
                },
                ModelError::ClipNotFound { id: ghost },
            ),
            (
                Op::SetNotePitchBendPoint {
                    track_id: f.lead,
                    clip_id: f.audio_clip,
                    note_id: f.note,
                    tick: 120,
                    old_cents: None,
                    new_cents: Some(0),
                },
                ModelError::ClipContentKindMismatch { id: f.audio_clip },
            ),
            (
                Op::SetNotePitchBendPoint {
                    track_id: ghost,
                    clip_id: f.clip,
                    note_id: f.note,
                    tick: 120,
                    old_cents: None,
                    new_cents: Some(0),
                },
                ModelError::TrackNotFound { id: ghost },
            ),
        ] {
            let mut fresh = fixture_document();
            assert_eq!(
                candidate.apply(&mut fresh).expect_err("目标缺失必须被拒"),
                expected,
                "必须复用既有错误变体（⛔ 造新变体）"
            );
        }
    }

    /// `[MODEL-AST-002]` / `[ARCH-OPS-001]`：**标题可改且可逆**。
    ///
    /// 为什么必须有它：`title` 是**必需**的顶层字段，而 `Op` 全集此前没有写它的变体
    /// ⇒ 唯一的结构写点是创建工程时的 `domain/project_create.rs:370`
    /// ⇒ ⭐ **工程建得出、标题改不了**。本判据钉住改的那一半。
    ///
    /// 五条读数：
    /// ① 改动**只**落在 `title`（与"同工程只换 title"的克隆**逐字节**比较）；
    /// ② `inverse` 应用之后**逐字节**回到原状（`String` 克隆往返不丢字节）；
    /// ③ 陈旧的 `old_title` 必须报 `OpStateMismatch`，且文档逐字节不动；
    /// ④ **等长但内容不同**的旧标题也被拒（证明是逐字节，不是"长度相同就算相等"）；
    /// ⑤ **空串是合法的明示值**（契约是裸 `{"type":"string"}`、`validate` 不查标题
    ///    ⇒ ⛔ 本变体不发明"非空"约束）。
    #[test]
    fn set_title_is_reversible_and_rejects_a_stale_old_title() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let old_title = doc.title.clone();
        assert_eq!(old_title, "Ops Fixture", "夹具口径");

        // ① 改动只落在 title 上（用非 ASCII，证明逐字节而不是逐字符）。
        let new_title = "夜半 · Yeban".to_owned();
        let op = Op::SetTitle {
            old_title: old_title.clone(),
            new_title: new_title.clone(),
        };
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        assert_eq!(doc.title, new_title, "title 必须变成新值");
        let mut expected = fixture_document();
        expected.title = new_title.clone();
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在 title 上（⛔ 不碰 author / bpm / id）"
        );

        // ② 逆操作逐字节回到原状。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 陈旧的 old_title 被拒，且文档逐字节不动。
        let stale = Op::SetTitle {
            old_title: "别的标题".to_owned(),
            new_title: new_title.clone(),
        };
        let stale_before = serde_json::to_vec(&doc).expect("s");
        let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须报 OpStateMismatch, 实际 {error:?}"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            stale_before,
            "被拒之后文档必须逐字节不动"
        );

        // ④ 等长但内容不同的旧值也必须被拒（逐字节，不是"长度相同就算相等"）。
        let same_len: String = "x".repeat(old_title.len());
        assert_ne!(same_len, old_title, "构造的旧值必须真的不同");
        let same_len_stale = Op::SetTitle {
            old_title: same_len,
            new_title: new_title.clone(),
        };
        assert!(
            same_len_stale.precondition(&doc).is_err(),
            "等长但内容不同的旧值必须被拒"
        );

        // ⑤ 空串是**合法的明示值** —— 契约与 `validate` 都没有"非空"约束。
        let empty = Op::SetTitle {
            old_title: old_title.clone(),
            new_title: String::new(),
        };
        empty.precondition(&doc).expect("空串标题必须是合法载荷");
        let mut cleared = fixture_document();
        empty.apply(&mut cleared).expect("清空标题必须能应用");
        assert_eq!(cleared.title, "", "空串必须如实落地");
        assert!(
            cleared.validate().is_ok(),
            "空标题的工程必须仍然合法（⛔ 不发明非空约束）"
        );
    }

    /// `[MODEL-AST-002]` / `[ARCH-OPS-001]`：**拍号可改、可逆，且陈旧载荷必被拒**。
    ///
    /// 为什么必须有它：`time_signature` 是顶层一等字段、`validate()` 真的判它，而 `Op`
    /// 全集此前**没有**写它的变体 ⇒ 唯一入口是创建工程时的 `timeSignature` 实参
    /// （`domain/project_create.rs` 逐字「← 只在这里能设」）⇒ **工程建得出、拍号改不了**。
    ///
    /// 四条读数（对象 + 单位 = 一份 `fixture_document()` 的逐字节序列化）：
    /// ① 改动**只**落在 `time_signature`（与"同工程只换拍号"的克隆**逐字节**比较）；
    /// ② 逆操作之后**逐字节**回到原状（撤销必须还原**上一个**拍号，不是默认 4/4）；
    /// ③ 陈旧的 `old_time_signature` ⇒ `OpStateMismatch`，且文档逐字节不动；
    /// ④ 分子相同、分母不同（4/4 vs 4/8）也被判成陈旧（逐字段相等，不是"看起来像"）。
    #[test]
    fn set_time_signature_is_reversible_and_rejects_a_stale_signature() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let old_signature = doc.time_signature;
        assert_eq!(
            old_signature,
            TimeSignature::default(),
            "夹具口径 = 模型默认 4/4"
        );

        // ① 改动只落在 time_signature 上。
        let new_signature = TimeSignature {
            numerator: 6,
            denominator: 8,
        };
        let op = Op::SetTimeSignature {
            old_time_signature: old_signature,
            new_time_signature: new_signature,
        };
        op.precondition(&doc).expect("前置条件必须成立");
        op.apply(&mut doc).expect("必须能应用");
        assert_eq!(doc.time_signature, new_signature, "拍号必须变成新值");
        let mut expected = fixture_document();
        expected.time_signature = new_signature;
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            serde_json::to_vec(&expected).expect("s"),
            "改动必须**只**落在 time_signature 上（⛔ 不碰 bpm/title/author/transport/tracks）"
        );
        assert!(
            doc.validate().is_ok(),
            "改完的文档必须仍然合法（6/8 是合法拍号）"
        );

        // ② 逆操作逐字节回到原状（还原的是**上一个**拍号，不是 `default()`）。
        op.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(doc.time_signature, old_signature, "撤销必须还原旧拍号");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ③ 陈旧 old_time_signature 被拒，且文档逐字节不动。
        let stale = Op::SetTimeSignature {
            old_time_signature: TimeSignature {
                numerator: 3,
                denominator: 4,
            },
            new_time_signature: new_signature,
        };
        let stale_before = serde_json::to_vec(&doc).expect("s");
        let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
        assert_eq!(
            error,
            ModelError::OpStateMismatch {
                op: "SetTimeSignature"
            },
            "必须报 OpStateMismatch 且点名本变体"
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            stale_before,
            "被拒之后文档必须逐字节不动"
        );

        // ④ 分子相同、分母不同也是陈旧载荷（逐字段相等）。
        let same_numerator = Op::SetTimeSignature {
            old_time_signature: TimeSignature {
                numerator: old_signature.numerator,
                denominator: 8,
            },
            new_time_signature: new_signature,
        };
        assert_eq!(
            same_numerator.precondition(&doc),
            Err(ModelError::OpStateMismatch {
                op: "SetTimeSignature"
            }),
            "4/4 与 4/8 不是同一个拍号 ⇒ 陈旧载荷必被拒"
        );
    }

    /// **边界与值域的单一真相**：`SetTimeSignature` 的接受/拒绝集合必须与
    /// [`TimeSignature::validate`] **逐点相同**（期望值从校验器**现算**，⛔ 不在测试里
    /// 重抄一张 `1..=32` / `{1,2,4,8,16,32}` 的表）。
    ///
    /// 指标（对象 + 单位）：`(分子, 分母)` 候选对（单位 = 对）上，
    /// 「`op.apply` 的判决」与「`TimeSignature::validate` 的判决」是否**逐点一致**；
    /// 拒绝时连**错误变体**也要求相同（证明 `Op` 真的**调用**了那个校验器，
    /// 而不是自己另写了一套边界）。
    ///
    /// 注入（实测红）：把 `precondition` 里的 `new_time_signature.validate()?` 删掉
    /// ⇒ 所有非法对的 `apply` 变成功，本判据红；把分子上界从 `32` 改成 `31` ⇒
    /// `(32, 4)` 一行红（`validate` 放行、`Op` 拒绝）。
    #[test]
    fn set_time_signature_accepts_exactly_what_the_model_validator_accepts() {
        let candidates = [
            (0u8, 4u8),
            (1, 1),
            (1, 2),
            (1, 4),
            (1, 8),
            (1, 16),
            (1, 32),
            (2, 32),
            (3, 4),
            (4, 4),
            (5, 8),
            (6, 8),
            (7, 16),
            (12, 8),
            (31, 2),
            (32, 32),
            (33, 4),
            (4, 0),
            (4, 3),
            (4, 5),
            (4, 7),
            (4, 64),
            (255, 255),
        ];
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for (numerator, denominator) in candidates {
            let signature = TimeSignature {
                numerator,
                denominator,
            };
            let expected = signature.validate();
            let mut doc = fixture_document();
            let op = Op::SetTimeSignature {
                old_time_signature: doc.time_signature,
                new_time_signature: signature,
            };
            match (op.apply(&mut doc), expected) {
                (Ok(()), Ok(())) => {
                    accepted += 1;
                    assert_eq!(
                        doc.time_signature, signature,
                        "{numerator}/{denominator} 校验通过 ⇒ 必须真的落进文档"
                    );
                }
                (Err(actual), Err(expected)) => {
                    rejected += 1;
                    assert_eq!(
                        actual, expected,
                        "{numerator}/{denominator} 必须报与校验器**同一个**错误"
                    );
                    assert_eq!(
                        doc.time_signature,
                        TimeSignature::default(),
                        "{numerator}/{denominator} 被拒之后文档不得改动"
                    );
                }
                (actual, expected) => panic!(
                    "{numerator}/{denominator}: `Op` 的判决与 `TimeSignature::validate` 不一致 \
                     —— op={actual:?}, validate={expected:?}"
                ),
            }
        }
        // 防空：两侧都必须真的被走到（否则"逐点一致"可能只是"全是同一边"）。
        assert!(accepted >= 8, "接受侧样本太少: {accepted}");
        assert!(rejected >= 8, "拒绝侧样本太少: {rejected}");
    }

    /// `[MODEL-AST-002]` / `[ARCH-OPS-001]`：**调号可设、可改、可清空、可逆，且陈旧与非法载荷必被拒**。
    #[test]
    fn set_key_signature_is_reversible_and_rejects_stale_or_invalid() {
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        assert_eq!(doc.key_signature, None, "夹具初始调号为 None");

        // ① None -> Some 设定调号
        let a_minor = KeySignature {
            sharps_flats: 0,
            is_minor: true,
        };
        let op1 = Op::SetKeySignature {
            old_key_signature: None,
            new_key_signature: Some(a_minor),
        };
        op1.precondition(&doc).expect("前置条件必须成立");
        op1.apply(&mut doc).expect("必须能应用");
        assert_eq!(doc.key_signature, Some(a_minor));

        // 逆操作还原
        let inv1 = op1.invert(&doc).expect("求逆");
        inv1.apply(&mut doc).expect("逆操作应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "逆操作之后必须逐字节回到原状"
        );

        // ② Some -> Some 修改调号
        op1.apply(&mut doc).expect("重新应用 op1");
        let eb_major = KeySignature {
            sharps_flats: -3,
            is_minor: false,
        };
        let op2 = Op::SetKeySignature {
            old_key_signature: Some(a_minor),
            new_key_signature: Some(eb_major),
        };
        op2.apply(&mut doc).expect("修改调号");
        assert_eq!(doc.key_signature, Some(eb_major));

        let inv2 = op2.invert(&doc).expect("求逆");
        inv2.apply(&mut doc).expect("逆操作还原到 a_minor");
        assert_eq!(doc.key_signature, Some(a_minor));

        // ③ Some -> None 清空调号
        let op3 = Op::SetKeySignature {
            old_key_signature: Some(a_minor),
            new_key_signature: None,
        };
        op3.apply(&mut doc).expect("清空调号");
        assert_eq!(doc.key_signature, None);
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "清空并逐字节回到原状"
        );

        // ④ 陈旧载荷必被拒
        let stale = Op::SetKeySignature {
            old_key_signature: Some(eb_major),
            new_key_signature: Some(a_minor),
        };
        let doc_before_stale = serde_json::to_vec(&doc).expect("s");
        assert_eq!(
            stale.precondition(&doc),
            Err(ModelError::OpStateMismatch {
                op: "SetKeySignature"
            })
        );
        assert_eq!(
            stale.apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetKeySignature"
            })
        );
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            doc_before_stale,
            "陈旧载荷被拒后文档不动"
        );

        // ⑤ 越界载荷必被校验器拒绝
        let invalid = Op::SetKeySignature {
            old_key_signature: None,
            new_key_signature: Some(KeySignature {
                sharps_flats: 8,
                is_minor: false,
            }),
        };
        assert_eq!(
            invalid.precondition(&doc),
            Err(ModelError::KeySignatureSharpsFlatsOutOfRange { value: 8 })
        );
    }

    /// **全变体往返审计**（`[ARCH-OPS-001]` 的通则，机械化）。    ///
    /// 指标（对象 + 单位）：对 `showcase_ops()` 里**每一个** `Op` 实例（单位 = 条），
    /// `apply` ⇒ `apply_inverse` 之后，工程的**逐字节**序列化是否回到原位。
    ///
    /// 三类结果，**全部显式分类**（⛔ 不静默跳过 —— 本仓的"空气隙"纪律）：
    /// * `Pass` —— 施加成功、逆施加成功、且逐字节回到原位；
    /// * `NotApplicable` —— **有理由**地不适用（例如该 op 在一份文档上只能施加一次而
    ///   夹具状态不满足），理由逐条记进表；
    /// * `Fail` —— 施加或逆施加失败，**或**往返之后字节不同。`Fail` 会让判据红。
    ///
    /// ⚠ 变体清单**从源码现读**（`enum Op` 的花括号配对 + 顶层变体行），
    /// ⛔ 不手抄数字（第 44 条）。
    ///
    /// ⚠ 本判据**不复用** `re_applying_...` 的 `RELATIVE_TRANSFORMS` 例外表：
    /// `MoveNote`（增量）与 `MoveDevice`（移动前下标）是**相对**变换，它的"第二遍被接受"是**已知且已登记**
    /// 的行为，而**往返**（正一遍 + 逆一遍）对它仍然必须逐字节回原位 —— 这正是本判据要判的。
    #[test]
    fn every_op_variant_round_trips_byte_for_byte_or_is_explicitly_not_applicable() {
        #[derive(Debug, PartialEq, Eq)]
        enum Verdict {
            Pass,
            /// ⚠ **本轮实测：本臂当前不可达** —— 变体全集（条数由 `declared_op_variants()`
            /// 现读，⛔ 在注释里手抄）在 `fixture_document()` 上的施加性检查**全部通过**
            /// ⇒ 没有任何一条走这里。保留它是因为
            /// **"⛔ 不许静默跳过"** 要求分类**在结构上存在**（将来若某个变体的前置条件
            /// 在标准夹具上不再成立，它会走这条臂而不是被悄悄剔除）。
            /// `#[allow(dead_code)]` 是**如实**标注这个现状，⛔ 不是绕过。
            #[allow(dead_code)]
            NotApplicable(&'static str),
            Fail(String),
        }

        // ---- 变体全集：从源码现读（**复用**模块级辅助）----
        let declared = declared_op_variants();

        // ---- 逐变体审计（每个变体取 showcase 里**第一个**实例）----
        let showcase = showcase_ops();
        let mut table: Vec<(String, Verdict)> = Vec::new();
        for name in &declared {
            let Some(op) = showcase.iter().find(|op| op.name() == name.as_str()) else {
                table.push((
                    name.clone(),
                    Verdict::Fail("showcase_ops() 里没有这个变体的代表实例".to_owned()),
                ));
                continue;
            };
            let mut doc = fixture_document();
            let before = match serde_json::to_vec(&doc) {
                Ok(bytes) => bytes,
                Err(error) => {
                    table.push((
                        name.clone(),
                        Verdict::Fail(format!("序列化前置失败: {error}")),
                    ));
                    continue;
                }
            };
            // ⚠ **适用性检查**（⛔ 不许静默跳过）：前置条件不成立 ⇒ 明确记为
            // "不适用"并记下理由，而不是当成失败（那会把"夹具不合法"与"模型缺陷"混在一起）。
            if let Err(error) = op.precondition(&doc) {
                table.push((
                    name.clone(),
                    Verdict::NotApplicable(match error {
                        ModelError::OpStateMismatch { .. } => "前置条件: 载荷与文档状态不符",
                        _ => "前置条件不成立",
                    }),
                ));
                continue;
            }
            if let Err(error) = op.apply(&mut doc) {
                table.push((
                    name.clone(),
                    Verdict::Fail(format!("apply 失败: {error:?}")),
                ));
                continue;
            }
            if let Err(error) = op.apply_inverse(&mut doc) {
                table.push((
                    name.clone(),
                    Verdict::Fail(format!("apply_inverse 失败: {error:?}")),
                ));
                continue;
            }
            let after = match serde_json::to_vec(&doc) {
                Ok(bytes) => bytes,
                Err(error) => {
                    table.push((
                        name.clone(),
                        Verdict::Fail(format!("序列化后置失败: {error}")),
                    ));
                    continue;
                }
            };
            if before == after {
                table.push((name.clone(), Verdict::Pass));
            } else {
                table.push((
                    name.clone(),
                    Verdict::Fail(format!(
                        "往返之后字节不同: 前 {} 字节 / 后 {} 字节",
                        before.len(),
                        after.len()
                    )),
                ));
            }
        }

        // ---- 逐条打印（供人读；测试输出用 --nocapture 看）----
        for (name, verdict) in &table {
            match verdict {
                Verdict::Pass => eprintln!("ROUND-TRIP {name:24} PASS"),
                Verdict::NotApplicable(reason) => {
                    eprintln!("ROUND-TRIP {name:24} NOT-APPLICABLE ({reason})");
                }
                Verdict::Fail(reason) => eprintln!("ROUND-TRIP {name:24} FAIL ({reason})"),
            }
        }
        let passed = table.iter().filter(|(_, v)| *v == Verdict::Pass).count();
        let na = table
            .iter()
            .filter(|(_, v)| matches!(v, Verdict::NotApplicable(_)))
            .count();
        let failed = table
            .iter()
            .filter(|(_, v)| matches!(v, Verdict::Fail(_)))
            .count();
        eprintln!(
            "ROUND-TRIP SUMMARY declared={} pass={passed} not_applicable={na} fail={failed}",
            declared.len()
        );

        // ---- 判据：覆盖必须等于现读的变体数，且**零失败** ----
        assert_eq!(
            table.len(),
            declared.len(),
            "每个变体都要有一行（⛔ 不许静默跳过）"
        );
        let failures: Vec<&(String, Verdict)> = table
            .iter()
            .filter(|(_, v)| matches!(v, Verdict::Fail(_)))
            .collect();
        assert!(failures.is_empty(), "有变体未能逐字节往返: {failures:#?}");
    }

    // ==================== 差分口径的字段写点普查（第二片） ====================
    //
    // 指标（对象 + 单位）：对象＝ `pub enum Op` 的**每个顶层变体**（现读，单位＝条）；
    // 每条在 `fixture_document()` 上施加一次，比较施加**前后**的 `serde_json::Value` 树，
    // 取出**最小差异路径集**（子树相等立刻停止下钻）。由这张表回答两个问题：
    //
    // * **根键集**＝差异路径的第一段 ⇒ 这个 op 改动工程的哪几个顶层字段；
    // * **末端段集**＝差异路径的最后一段（跳过数组下标段）⇒ 嵌套字段
    //   （`mute`／`folder_id`／`solo_safe`…）有没有被改动。
    //
    // # 为什么需要第二片（词法片够不到的地方）
    //
    // `tests/field_write_reachability.rs` 数的是**源码文本**里 `.<字段>` 的出现次数，
    // 那里登记了三种实测假阴性机理（rustfmt 链式换行／领域 helper／局部绑定后赋值）。
    // 本片比的是**输出**而⛔ 文本，所以那三种机理都不影响它 —— 代价是它只看得到一个
    // 夹具上的取值（下面第 2 条盲点）。两片**互补且各自有守**，⛔ 用一片去删另一片。
    //
    // # 已知盲点（如实登记，⛔ 假装没有）
    //
    // 1. **整棵子树的增删不算字段写**：`RemoveTrack` 的差异停在 `tracks.<id>`（子树消失）、
    //    `AddTrack` 的差异也停在 `tracks.<id>`（子树新增），末端段是**身份**而⛔ `folder_id`
    //    ⇒ 这两类都不计入 `folder_id` 的写者。这是**故意的**：新建轨道上那个字段取的是
    //    默认值、被删轨道上它根本没有"新值"可谈 —— 要判的是"改不了**已有**工程的这个字段"。
    // 2. **一个变体只取一个代表实例**：若将来某 op 的写入依赖载荷取值，夹具那一份可能
    //    恰好等于原值 ⇒ 差异为空。因此第三条判据把**已知可写字段必须被检出**钉成探针 ——
    //    扫不出探针就红，⛔ 让"空集"同时充当结论和证据（`§0.6.3` 第 4 条的反面教材）。
    // 3. 夹具之外的状态（例如空工程、无 `folder_id` 的轨道）不在本片覆盖面内；
    //    "写得了但夹具碰不到"的字段仍由词法片与 `ADR-0049` 登记。

    /// 差分普查的一行（一个变体）。
    #[derive(Debug)]
    struct OpWriteDiff {
        /// 变体名（`Op::name()`）。
        name: String,
        /// 差异路径的**第一段**去重集（工程顶层字段）。
        root_keys: Vec<String>,
        /// 差异路径的**最后一段**去重集（去掉数组下标段；嵌套字段名）。
        leaf_fields: Vec<String>,
        /// ⛔ 未能施加的原因（`Some` ⇒ 夹具不满足前置或 `apply` 失败）。
        /// 现状实测为**全 `None`**（与往返审计同口径）；保留该臂是为了让"没施加"
        /// ⛔ 悄悄退化成"没改动"。
        unapplied: Option<String>,
    }

    /// 递归收集**最小差异路径**：子树相等就停，容器按键/按下标下钻。
    ///
    /// 下标段写作 `#3`（与身份段区分开，便于末端段过滤）。数组**长度不同**时整段算差异
    /// （实体集合变了，逐下标配不对），长度相同则逐元素比较。
    fn collect_diff_paths(
        prefix: &str,
        a: &serde_json::Value,
        b: &serde_json::Value,
        out: &mut Vec<String>,
    ) {
        if a == b {
            return;
        }
        match (a, b) {
            (serde_json::Value::Object(ma), serde_json::Value::Object(mb)) => {
                let keys: std::collections::BTreeSet<&String> =
                    ma.keys().chain(mb.keys()).collect();
                for key in keys {
                    match (ma.get(key), mb.get(key)) {
                        (Some(x), Some(y)) => {
                            collect_diff_paths(&format!("{prefix}{key}."), x, y, out)
                        }
                        _ => out.push(format!("{prefix}{key}")),
                    }
                }
            }
            (serde_json::Value::Array(xa), serde_json::Value::Array(xb))
                if xa.len() == xb.len() =>
            {
                for (idx, (x, y)) in xa.iter().zip(xb.iter()).enumerate() {
                    collect_diff_paths(&format!("{prefix}#{idx}."), x, y, out);
                }
            }
            _ => {
                let path = prefix.trim_end_matches('.');
                out.push(if path.is_empty() {
                    "<root>".to_owned()
                } else {
                    path.to_owned()
                });
            }
        }
    }

    /// 由前后两棵树导出 `(顶层字段集, 末端字段名集)`（都字典序去重；下标段不计入末端集）。
    ///
    /// ⚠ 普查（判据一~五、判据七）与检测器自证（判据六）**共用**这一份口径 —— 两半算的不是
    /// 同一份数据，但必须是**同一把尺**（第 44 条：⛔ 复制第二份切分逻辑，那会让
    /// "自证"退化成"自证了一把没在用的尺"）。判据七只在**末端集**之上再叠一层**词法过滤**
    /// （滤掉实例键），⛔ 另起一把切分尺。
    fn diff_root_keys_and_leaves(
        before: &serde_json::Value,
        after: &serde_json::Value,
    ) -> (Vec<String>, Vec<String>) {
        let mut paths = Vec::new();
        collect_diff_paths("", before, after, &mut paths);
        let mut root_keys: Vec<String> = paths
            .iter()
            .map(|path| path.split('.').next().unwrap_or(path).to_owned())
            .collect();
        root_keys.sort_unstable();
        root_keys.dedup();
        let mut leaf_fields: Vec<String> = paths
            .iter()
            .map(|path| path.rsplit('.').next().unwrap_or(path).to_owned())
            .filter(|leaf| !leaf.starts_with('#'))
            .collect();
        leaf_fields.sort_unstable();
        leaf_fields.dedup();
        (root_keys, leaf_fields)
    }

    /// 差分普查专用夹具：`fixture_document()` 之上**只**补两处，让"零写者"登记
    /// 不至于由"那个键根本不在树里"免费提供：
    ///
    /// * 一条轨道的 `folder_id` 指向**另一条已存在**的轨道 —— 该字段是
    ///   `#[serde(default, skip_serializing_if)]`（`project.rs:1234`），默认 `None` 时
    ///   **整个键不出现**；而"指向存在的轨道"是 `validate()` 对它唯一的约束
    ///   （`project.rs:1883-1886`，⭐ 自指/环/指向主总线今天全部通过 —— 那是 `ADR-0004`
    ///   的 **Q13**，`Proposed`，本片⛔ 不修），所以这样构造仍然合法。
    /// * 同一条轨道 `solo_safe = true`（`bool` 恒序列化，取真值只是给差异一个非默认起点）。
    ///
    /// ⚠ 除这两处⛔ 不改夹具：其余部分必须与往返审计**同源**（第 44 条，⛔ 第二份夹具）。
    fn fixture_document_for_differential() -> YebanProjectV1 {
        let mut doc = fixture_document();
        let ids: Vec<EntityId> = doc.tracks.keys().cloned().collect();
        assert!(
            ids.len() >= 2,
            "夹具里轨道不足两条 => 构造不出 `folder_id` 指向，存在性证据会失效"
        );
        let folder_target = ids[1];
        let track = doc.tracks.get_mut(&ids[0]).expect("夹具轨道存在");
        track.folder_id = Some(folder_target);
        track.solo_safe = true;
        doc.validate()
            .expect("补 folder_id/solo_safe 后夹具必须仍然合法");
        doc
    }

    /// JSON 树（任意深度、任意容器里）有没有名为 `name` 的键。
    ///
    /// 用途：给"零写者"登记提供**存在性**证据——字段根本不在树里时，"没人写它"是免费的。
    fn tree_has_key(node: &serde_json::Value, name: &str) -> bool {
        match node {
            serde_json::Value::Object(map) => {
                map.contains_key(name) || map.values().any(|child| tree_has_key(child, name))
            }
            serde_json::Value::Array(items) => items.iter().any(|child| tree_has_key(child, name)),
            _ => false,
        }
    }

    /// 夹具序列化后的**顶层键全集**（现读，⛔ 手抄 22 这个数字）。
    fn fixture_root_keys() -> Vec<String> {
        let value =
            serde_json::to_value(fixture_document_for_differential()).expect("夹具可序列化");
        let serde_json::Value::Object(map) = value else {
            panic!("工程根不是 JSON 对象 => 顶层字段无从谈起，响亮失败");
        };
        let mut keys: Vec<String> = map.keys().cloned().collect();
        keys.sort_unstable();
        keys
    }

    /// 施加前后各取一次 `serde_json::Value`，产出该变体的差分行。
    ///
    /// ⚠ **复用**变体清单／夹具／showcase 三份既有件（第 44 条：⛔ 不许有第二份）。
    fn op_write_differential() -> Vec<OpWriteDiff> {
        let declared = declared_op_variants();
        let showcase = showcase_ops();
        let mut rows: Vec<OpWriteDiff> = Vec::new();
        for name in declared {
            let Some(op) = showcase
                .iter()
                .find(|candidate| candidate.name() == name.as_str())
            else {
                panic!("showcase_ops() 里没有变体 `{name}` 的代表实例 => 差分普查会漏人，响亮失败");
            };
            let mut doc = fixture_document_for_differential();
            let before = serde_json::to_value(&doc).expect("夹具可序列化");
            if let Err(error) = op.precondition(&doc) {
                rows.push(OpWriteDiff {
                    name,
                    root_keys: Vec::new(),
                    leaf_fields: Vec::new(),
                    unapplied: Some(format!("前置条件不成立: {error:?}")),
                });
                continue;
            }
            if let Err(error) = op.apply(&mut doc) {
                rows.push(OpWriteDiff {
                    name,
                    root_keys: Vec::new(),
                    leaf_fields: Vec::new(),
                    unapplied: Some(format!("apply 失败: {error:?}")),
                });
                continue;
            }
            let after = serde_json::to_value(&doc).expect("施加后可序列化");
            let (root_keys, leaf_fields) = diff_root_keys_and_leaves(&before, &after);
            rows.push(OpWriteDiff {
                name,
                root_keys,
                leaf_fields,
                unapplied: None,
            });
        }
        rows
    }

    /// 判据一：**覆盖必须等于现读的变体数，且每一行都真被施加过**。
    ///
    /// 这条是差分表的"没漏人"守。`unapplied` 现在实测全 `None`；若将来某变体的前置条件
    /// 在标准夹具上不再成立，这里会红，处置是**更新夹具**，⛔ 放宽判据（否则"没改动"
    /// 会冒充"写不了"）。
    #[test]
    fn every_op_variant_is_covered_by_the_write_differential_scan() {
        let rows = op_write_differential();
        let declared = declared_op_variants();
        for row in &rows {
            eprintln!(
                "DIFF {:24} unapplied={:?} roots=[{}] leaves=[{}]",
                row.name,
                row.unapplied,
                row.root_keys.join(","),
                row.leaf_fields.join(",")
            );
        }
        assert_eq!(
            rows.len(),
            declared.len(),
            "差分表行数必须等于现读变体数（⛔ 不许静默跳过）"
        );
        let unapplied: Vec<&String> = rows
            .iter()
            .filter_map(|row| row.unapplied.as_ref())
            .collect();
        assert!(
            unapplied.is_empty(),
            "这些变体在夹具上没被施加，差分结论对它们无效: {unapplied:#?}"
        );
    }

    /// 判据二（探针／反盲）：**已知可写的字段必须被检出**。
    ///
    /// 指标（对象 + 单位）：对象＝差分表；单位＝每条判据"该字段的写者集合非空"。
    /// 这七项都是 `Op` 面**明文可写**的（`SetTitle`／`SetAuthor`／`SetTempo`／
    /// `SetTimeSignature`／`SetTransportConfig`／`SetTrackName`／`SetTrackMute`），
    /// 扫不出任何一个 ⇒ 差分器坏了（路径切法错了、夹具序列化没变、`apply` 成了空操作）。
    /// ⛔ 这条判据在"空集即期望值"的判据面前是必需的：没有它，第二条判据的零写者可由
    /// 一台坏扫描器免费提供。
    #[test]
    fn the_write_differential_detects_fields_that_are_known_writable() {
        let rows = op_write_differential();
        for field in [
            "title",
            "author",
            "bpm",
            "time_signature",
            "transport",
            "name",
            "mute",
            "metadata",
            "description",
            "tags",
        ] {
            let writers: Vec<&String> = rows
                .iter()
                .filter(|row| {
                    row.unapplied.is_none()
                        && (row.root_keys.iter().any(|k| k == field)
                            || row.leaf_fields.iter().any(|k| k == field))
                })
                .map(|row| &row.name)
                .collect();
            assert!(
                !writers.is_empty(),
                "差分器没把 `{field}` 的任何写者找出来 => 扫描器坏了，⛔ 是"
            );
        }
    }

    /// 判据三（现状登记）：**两个字段在 `Op` 全集里没有任何写者**（差分口径）。
    ///
    /// `metadata` 已于 T-FIX-2005986 补上 `SetDescription` / `SetTags`，从本登记移入
    /// 判据六的 known-writable 探针表。
    ///
    /// 这是 `tests/field_write_reachability.rs` 那条**词法**断言（产品区 `.<字段>` 出现 0 次）
    /// 的**语义**版本：施加每个变体后，工程里**任何一处**该字段的值都不许变。
    /// 两片口径不同、互相独立，所以将来谁真去补那条 `Op`，两片会**同时**红 ——
    /// 这是设计意图（第 44 条：⛔ 让"改不了"这件事重新变成口口相传）。
    ///
    /// ⛔ 本片不回答"该不该补"：是否做成产品能力是 `ADR-0049`（`Proposed`）的人类裁决。
    ///
    /// ⚠ 检查口径＝**顶层段或末端段命中即算写者**：改 `metadata.description` 这种嵌套子字段
    /// 时，差异路径是 `metadata.description`，末端段是 `description` —— 只看末端会漏掉整族
    /// "写子字段"的形态（实测差分器就是这么归因的，见判据六）。
    #[test]
    fn the_write_differential_finds_no_writer_for_the_remaining_registered_fields() {
        let rows = op_write_differential();
        let fixture_tree =
            serde_json::to_value(fixture_document_for_differential()).expect("夹具可序列化");
        //  left this registry when SetTrackFolder (T-FIX-2005608)
        // became its writer; the remaining two fields still have no writer.
        for field in ["audio_config", "rng_seed"] {
            // ⚠ **先证存在**再证"没人写"：否则"字段根本不在树里"会免费提供同一个空集
            //   （`§6.3` 第 4 条的同型陷阱——空集既可能是结论也可能是扫描器坏了）。
            assert!(
                tree_has_key(&fixture_tree, field),
                "夹具里根本没有 `{field}` 这个键 => 下面的『零写者』不构成任何登记，\
                 先修夹具或确认字段已改名/删除"
            );
            let writers: Vec<&String> = rows
                .iter()
                .filter(|row| {
                    row.unapplied.is_none()
                        && (row.root_keys.iter().any(|key| key == field)
                            || row.leaf_fields.iter().any(|leaf| leaf == field))
                })
                .map(|row| &row.name)
                .collect();
            assert!(
                writers.is_empty(),
                "`{field}` 出现了写者 {writers:#?} => 差分登记表过期了，\
                 先改 `ADR-0049` 与 `tests/field_write_reachability.rs` 再动 `Op`"
            );
        }
    }

    /// 判据四（棘轮）：**每个变体的顶层写面必须逐字等于冻结表**。
    ///
    /// 冻结表是本片实测产出的读数（2026-10-29 本机 `cargo test -p yeban-model --lib`），
    /// ⛔ 由代码现算。于是"顺手多写一个顶层字段"会让这条按设计变红，
    /// 而"某个字段悄悄没人写了"同样会红（两向守）。新增变体进表必须**同时**补
    /// `showcase_ops()` 的代表实例（缺实例会在 `op_write_differential()` 里 panic）。
    #[test]
    fn op_write_differential_root_keys_match_frozen_table() {
        /// 冻结读数：变体名 → 它改动的**顶层字段**（每行右侧已按字典序）。
        const FROZEN: [(&str, &[&str]); 82] = [
            ("AddClip", &["clip_pool"]),
            ("AddClipPlacement", &["tracks"]),
            ("AddNote", &["clip_pool"]),
            ("AddPlaybackMarker", &["markers"]),
            ("AddRoutingNode", &["routing_graph"]),
            ("AddTrack", &["tracks"]),
            ("Batch", &["clip_pool", "routing_graph"]),
            ("ConnectRouting", &["routing_graph"]),
            ("DeleteNote", &["clip_pool"]),
            ("DeletePlaybackMarker", &["markers"]),
            ("DisconnectRouting", &["routing_graph"]),
            ("InsertDevice", &["tracks"]),
            ("MergeClipPlacements", &["clip_pool", "tracks"]),
            ("ModifyNoteVelocity", &["clip_pool"]),
            ("MoveClipPlacement", &["tracks"]),
            ("MoveClipPlacementToTrack", &["tracks"]),
            ("MoveDevice", &["tracks"]),
            ("MoveNote", &["clip_pool"]),
            ("MoveTrack", &["track_order"]),
            ("RenamePlaybackMarker", &["markers"]),
            ("RemoveAsset", &["assets"]),
            ("RemoveAutomationLane", &["tracks"]),
            ("RemoveAutomationPoint", &["tracks"]),
            ("RemoveClip", &["clip_pool"]),
            ("RemoveClipPlacement", &["tracks"]),
            ("RemoveDevice", &["tracks"]),
            ("RemoveRoutingNode", &["routing_graph"]),
            ("RemoveScene", &["scenes"]),
            ("RemoveSection", &["sections"]),
            ("RemoveTrack", &["routing_graph", "tracks"]),
            ("SetAsset", &["assets"]),
            ("SetAuthor", &["author"]),
            ("SetAutomationLane", &["tracks"]),
            ("SetAutomationPoint", &["tracks"]),
            ("SetClipAsset", &["clip_pool"]),
            ("SetClipGain", &["clip_pool"]),
            ("SetClipAudioTransform", &["clip_pool"]),
            ("SetClipName", &["clip_pool"]),
            ("SetClipPlacementDuration", &["tracks"]),
            ("SetClipPlacementFade", &["tracks"]),
            ("SetClipTakes", &["take_groups", "tracks"]),
            ("SetClipPlacementLoop", &["tracks"]),
            ("SetClipPlacementMuted", &["tracks"]),
            ("SetClipPlacementOffset", &["tracks"]),
            ("SetClipPlacementSourceStart", &["tracks"]),
            ("SetDeviceBypassed", &["tracks"]),
            ("SetDeviceName", &["tracks"]),
            ("SetPluginBinding", &["tracks"]),
            ("SetKeySignature", &["key_signature"]),
            ("SetLyrics", &["lyrics"]),
            ("SetMacro", &["tracks"]),
            ("SetMacroMappings", &["tracks"]),
            ("SetNoteExpression", &["clip_pool"]),
            ("SetNotePitchBendPoint", &["clip_pool"]),
            ("SetNotePitchShape", &["clip_pool"]),
            ("SetNoteTiming", &["clip_pool"]),
            ("SetParam", &["tracks"]),
            ("SetRoutingGain", &["routing_graph"]),
            ("SetScene", &["scenes"]),
            ("SetSection", &["sections"]),
            ("SetTempo", &["bpm"]),
            ("SetTempoPoint", &["tempo_map"]),
            ("SetTimeSignature", &["time_signature"]),
            ("SetTimeSignaturePoint", &["time_signature_map"]),
            ("SetTitle", &["title"]),
            ("SetDescription", &["metadata"]),
            ("SetTags", &["metadata"]),
            ("SetTrackColor", &["tracks"]),
            ("SetTrackDelay", &["tracks"]),
            ("SetTrackMute", &["tracks"]),
            ("SetTrackName", &["tracks"]),
            ("SetTrackPolarity", &["tracks"]),
            ("SetTrackSampler", &["tracks"]),
            ("SetTrackLaneChains", &["tracks"]),
            ("SetTrackPreset", &["tracks"]),
            ("SetTrackSolo", &["tracks"]),
            ("SetTrackSoloSafe", &["tracks"]),
            ("SetTrackFolder", &["tracks"]),
            ("SetTrackArmed", &["tracks"]),
            ("SetTrackFrozen", &["tracks"]),
            ("SetTrackTune", &["tracks"]),
            ("SetTransportConfig", &["transport"]),
        ];
        let rows = op_write_differential();
        assert_eq!(
            rows.len(),
            FROZEN.len(),
            "差分行数与冻结表不符 => 变体全集变了（新增/删除），先按实测读数改这张表，\
             ⛔ 删行来让它绿"
        );
        for (name, expected) in FROZEN {
            let row = rows
                .iter()
                .find(|candidate| candidate.name == name)
                .unwrap_or_else(|| panic!("冻结表里有 `{name}` 而差分表没有（顺序变了？）"));
            let observed: Vec<&str> = row.root_keys.iter().map(String::as_str).collect();
            assert_eq!(
                observed, expected,
                "变体 `{name}` 的顶层写面与冻结表不符 => 有人改动它的字段触点，\
                 这片登记表必须一起改"
            );
        }
    }

    /// 判据五（写面死集）：**从未被任何变体碰过的顶层字段**必须逐字等于冻结名单。
    ///
    /// 指标（对象 + 单位）：对象＝夹具序列化后的**顶层键全集**（现读，⛔ 手抄）；
    /// 单位＝个字段。"死"＝没有任何变体的差分离出它。这条是 `ADR-0049` 待裁名单的
    /// **机械来源**——将来谁给其中某个字段开了写面，这里会红，逼他把裁决与登记表一起改。
    #[test]
    fn the_never_written_top_level_fields_match_frozen_dead_set() {
        /// 冻结读数：顶层**无写者**字段（2026-10-29 本机实测，字典序）。
        const FROZEN_DEAD: [&str; 7] = [
            "audio_config",
            "id",
            "master_bus_track_id",
            "min_reader_version",
            "rng_seed",
            "schema_version",
            "writer_version",
        ];
        let universe = fixture_root_keys();
        assert!(
            universe.len() >= 20,
            "顶层键现读只有 {} 个 => 夹具或序列化退化了，⛔ 让『死集』由缺键免费提供",
            universe.len()
        );
        let rows = op_write_differential();
        let written: std::collections::BTreeSet<&str> = rows
            .iter()
            .flat_map(|row| row.root_keys.iter().map(String::as_str))
            .collect();
        let dead: Vec<&str> = universe
            .iter()
            .map(String::as_str)
            .filter(|key| !written.contains(key))
            .collect();
        assert_eq!(
            dead, FROZEN_DEAD,
            "顶层无写者字段集与冻结表不符 => 要么真的开/关了一条写面（改 `ADR-0049`），\
             要么差分扫描器坏了（先跑判据二的探针）"
        );
    }

    /// 判据六（检测器自证）：**只改探针表里的某一个字段，差分器必须认出改的是它**。
    ///
    /// 为什么必需：判据三与判据五都是**空集**断言，而一台坏扫描器同样能免费提供空集
    /// （`AGENTS.md` §6.3 第 4 条的同型陷阱）。判据二用**既有写者**当探针，够不到
    /// `folder_id`／`solo_safe` —— 它们在 `Op` 面**根本没有写者**，所以"既有写者"这条
    /// 路对它们是空的。这里改用**人造写者**：绕开 `Op` 直接改夹具副本，喂给同一个
    /// `diff_root_keys_and_leaves`，要求差异**只**落在被改的那个字段上。
    ///
    /// 五个用例覆盖差分器的两条分支：`folder_id` 走**键新增**（`None → Some`，序列化后
    /// 凭空多出一个键），其余四个走**值改变**。
    ///
    /// ⚠ 这里⛔ 要求改完的文档仍然合法：被测的是**差分器**，⛔ 校验器。
    #[test]
    fn a_sole_change_of_each_registered_field_is_attributed_to_that_field() {
        fn bump_seed(doc: &mut YebanProjectV1) {
            doc.rng_seed += 1;
        }
        fn swap_sample_rate(doc: &mut YebanProjectV1) {
            doc.audio_config.sample_rate = crate::project::SampleRate::Hz96000;
        }
        fn edit_description(doc: &mut YebanProjectV1) {
            doc.metadata.description.push('x');
        }
        fn add_folder_link(doc: &mut YebanProjectV1) {
            // 夹具只给 `ids[0]` 设了 `folder_id` ⇒ `ids[1]` 这一条走"键新增"分支
            let ids: Vec<EntityId> = doc.tracks.keys().cloned().collect();
            doc.tracks.get_mut(&ids[1]).expect("夹具轨道存在").folder_id = Some(ids[0]);
        }
        fn flip_solo_safe(doc: &mut YebanProjectV1) {
            let ids: Vec<EntityId> = doc.tracks.keys().cloned().collect();
            doc.tracks.get_mut(&ids[1]).expect("夹具轨道存在").solo_safe = true;
        }

        let attribute = |mutate: fn(&mut YebanProjectV1)| {
            let mut doc = fixture_document_for_differential();
            let before = serde_json::to_value(&doc).expect("夹具可序列化");
            mutate(&mut doc);
            let after = serde_json::to_value(&doc).expect("改后可序列化");
            diff_root_keys_and_leaves(&before, &after)
        };

        // ---- 逐字段：`(顶层集, 末端集)` 的期望是**手算的唯一差异**，实测不符就红 ----
        assert_eq!(
            attribute(bump_seed),
            (vec!["rng_seed".to_owned()], vec!["rng_seed".to_owned()]),
            "`rng_seed` 单独改动没被归因到它自己"
        );
        assert_eq!(
            attribute(swap_sample_rate),
            (
                vec!["audio_config".to_owned()],
                vec!["sample_rate".to_owned()]
            ),
            "`audio_config.sample_rate` 单独改动没被归因到 `audio_config`/`sample_rate`"
        );
        assert_eq!(
            attribute(edit_description),
            (vec!["metadata".to_owned()], vec!["description".to_owned()]),
            "`metadata.description` 单独改动没被归因到 `metadata`/`description`"
        );
        assert_eq!(
            attribute(add_folder_link),
            (vec!["tracks".to_owned()], vec!["folder_id".to_owned()]),
            "`folder_id` 由 `None` 变 `Some`（键新增）没被归因到 `folder_id`"
        );
        assert_eq!(
            attribute(flip_solo_safe),
            (vec!["tracks".to_owned()], vec!["solo_safe".to_owned()]),
            "`solo_safe` 单独改动没被归因到 `solo_safe`"
        );
    }

    /// 判据七（末端字段棘轮）：**每个变体的子字段写面必须逐字等于冻结表**。
    ///
    /// # 这片补的是判据四的洞
    ///
    /// 判据四钉的是**根键**，所以"一个本来就在写 `tracks` 的变体再多写
    /// `tracks.<id>.folder_id`"根键不变 ⇒ 判据四**静默放行**（立项依据见
    /// `docs/DEVELOPMENT_LEDGER.md` §8）。本片量的是**末端段**，用的是**同一把尺**
    /// （`diff_root_keys_and_leaves` 的 `leaf_fields`，⭐ ⛔ 复制第二份切分逻辑）。
    ///
    /// # 为什么末端段要先过一次词法过滤
    ///
    /// 那 57 行的末端段里混着三类**实例键**（身份，⛔ 字段名）：
    ///
    /// * 26 字符 Crockford base32 —— `EntityId`（ULID，如 `01J8ZQ…0502`）；
    /// * 64 字符小写十六进制 —— 资产内容哈希（`assets` 的键）；
    /// * 纯数字 —— tick 位置键（`tempo_map`／`time_signature_map` 的 `"960"`）。
    ///
    /// 它们由**容器记录的增删**产生（判据一登记的盲点 1：`AddClip` 的差异停在
    /// `clip_pool.<id>`，末端段是那条记录的身份）。所以先按词法把三类归入"实例键"，
    /// **剩下的字段名**才逐变体钉表。
    ///
    /// # 过滤规则自己也要防空转（§6.3 第 4 条／R93 同型）
    ///
    /// ⛔ 让一条"空集"同时充当结论和证据。于是每行**二选一**：
    ///
    /// 1. 表里**非空** ⇒ 逐个比对字段名（多写一个子字段就红）；
    /// 2. 表里**为空** ⇒ 必须**证明**该变体的**未过滤**末端段全部是实例键（非空且逐段
    ///    命中过滤器）。过滤器一旦失效（一段都没滤掉），这 14 行就留下实例键 ⇒ 与空表
    ///    不符 ⇒ 红；反过来若某变体退化成"零差异"（扫描器坏了／op 不写了），未过滤集合
    ///    变空 ⇒ 同样红 —— 两种"看起来是空所以通过"都关掉了。
    ///
    /// 冻结读数（2026-10-30 本机 `cargo test -p yeban-model --lib`，2026-11-07
    /// 加 `SetTrackPreset` 与 `MoveTrack` 后重算）：57 行 ＝
    /// **14** 行纯实例键（容器增删／键即身份）＋ **43** 行有字段名；过滤后字段名
    /// **38** 个去重／**55** 个段。
    ///
    /// ⭐ 为什么这张表确实闭得上判据四那个洞：**判据六**已经实测过"只改
    /// `tracks.<id>.folder_id`"这一处改动的读数是 `(根键＝[tracks], 末端＝[folder_id])`
    /// ⇒ 同一处改动在判据四那侧**完全不可见**（`tracks` 本来就在写），在这侧⛔ 白拿。
    #[test]
    fn op_write_differential_leaf_fields_match_frozen_table() {
        /// 一个末端段是不是**实例键**（身份）而⛔ 字段名。三段词法，⛔ 正则依赖。
        ///
        /// ⚠ 三段都是**封闭词法**（长度 + 字符类），⛔ "长度等于 64 就算"：真字段名是小写
        /// snake_case（带 `_`、长度远小于 64、含非 hex 字母），既进不了 ULID 臂也进不了
        /// hex 臂。若将来出现**纯数字命名**的字段，第 1 臂会把它误判成实例键 —— 那时
        /// 判据三的探针与判据六都会跟着变，⛔ 悄悄漏。
        fn is_instance_key_segment(leaf: &str) -> bool {
            let bytes = leaf.as_bytes();
            if bytes.is_empty() {
                return false;
            }
            if bytes.iter().all(|b| b.is_ascii_digit()) {
                return true;
            }
            if bytes.len() == 64
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return true;
            }
            // Crockford base32：大写字母去掉 I/L/O/U，再加数字。
            bytes.len() == 26
                && bytes.iter().all(|b| {
                    b.is_ascii_digit()
                        || (b.is_ascii_uppercase() && !matches!(b, b'I' | b'L' | b'O' | b'U'))
                })
        }

        /// 冻结读数：变体名 → 它写入的**末端字段名**（已滤掉实例键，每行右侧按字典序）。
        ///
        /// 空表 `&[]` 的 14 行⛔ 表示"这个变体什么都不改"，而表示"它改的是**一条容器记录**
        /// （新增／删除），末端段是那条记录的身份"—— 上面第 2 条断言就是用来证明这一点的。
        const FROZEN_LEAVES: [(&str, &[&str]); 82] = [
            ("AddClip", &[]),
            ("AddClipPlacement", &[]),
            ("AddNote", &[]),
            ("AddPlaybackMarker", &["markers"]),
            ("AddRoutingNode", &["nodes"]),
            ("AddTrack", &[]),
            ("Batch", &["gain_db", "velocity"]),
            ("ConnectRouting", &["edges"]),
            ("DeleteNote", &[]),
            ("DeletePlaybackMarker", &["markers"]),
            ("DisconnectRouting", &["edges"]),
            ("InsertDevice", &["devices"]),
            ("MergeClipPlacements", &[]),
            ("ModifyNoteVelocity", &["velocity"]),
            ("MoveClipPlacement", &["start_tick"]),
            ("MoveClipPlacementToTrack", &[]),
            ("MoveDevice", &["id", "name"]),
            ("MoveNote", &["pitch", "start_tick"]),
            ("MoveTrack", &["track_order"]),
            ("RenamePlaybackMarker", &["label"]),
            ("RemoveAsset", &[]),
            ("RemoveAutomationLane", &["automation_lanes"]),
            ("RemoveAutomationPoint", &["automation_lanes"]),
            ("RemoveClip", &[]),
            ("RemoveClipPlacement", &[]),
            ("RemoveDevice", &["devices"]),
            ("RemoveRoutingNode", &["nodes"]),
            ("RemoveScene", &[]),
            ("RemoveSection", &[]),
            ("RemoveTrack", &["nodes"]),
            ("SetAsset", &[]),
            ("SetAuthor", &["author"]),
            ("SetAutomationLane", &["automation_lanes"]),
            ("SetAutomationPoint", &["curve", "value"]),
            ("SetClipAsset", &["asset"]),
            ("SetClipGain", &["gain_db"]),
            (
                "SetClipAudioTransform",
                &["pitch_shift_cents", "stretch_ratio"],
            ),
            ("SetClipName", &["name"]),
            ("SetClipPlacementDuration", &["duration_ticks"]),
            ("SetClipPlacementFade", &["fade_in_ticks", "fade_out_ticks"]),
            ("SetClipTakes", &["clip_id", "take_groups"]),
            ("SetClipPlacementLoop", &["enabled", "end_tick"]),
            ("SetClipPlacementMuted", &["muted"]),
            ("SetClipPlacementOffset", &["offset_samples"]),
            ("SetClipPlacementSourceStart", &["source_start_samples"]),
            ("SetDeviceBypassed", &["bypassed"]),
            ("SetDeviceName", &["name"]),
            ("SetPluginBinding", &["plugin"]),
            ("SetKeySignature", &["key_signature"]),
            ("SetLyrics", &["lyrics"]),
            ("SetMacro", &["value"]),
            ("SetMacroMappings", &["mappings"]),
            (
                "SetNoteExpression",
                &["micro_timing_ticks", "probability", "ratchet"],
            ),
            ("SetNotePitchBendPoint", &["pitch_bend_curve"]),
            ("SetNotePitchShape", &["pitch_bend_curve", "slide"]),
            ("SetNoteTiming", &["duration_ticks", "start_tick"]),
            ("SetParam", &["volume_db"]),
            ("SetRoutingGain", &["gain_db"]),
            ("SetScene", &["tempo"]),
            ("SetSection", &["end_tick", "name"]),
            ("SetTempo", &["bpm"]),
            ("SetTempoPoint", &[]),
            ("SetTimeSignature", &["denominator", "numerator"]),
            ("SetTimeSignaturePoint", &[]),
            ("SetTitle", &["title"]),
            ("SetDescription", &["description"]),
            ("SetTags", &["tags"]),
            ("SetTrackColor", &["color"]),
            ("SetTrackDelay", &["delay_samples"]),
            ("SetTrackMute", &["mute"]),
            ("SetTrackName", &["name"]),
            ("SetTrackPolarity", &["invert_polarity"]),
            ("SetTrackSampler", &["sampler"]),
            ("SetTrackLaneChains", &["lane_chains"]),
            ("SetTrackPreset", &["preset"]),
            ("SetTrackSolo", &["solo"]),
            ("SetTrackSoloSafe", &["solo_safe"]),
            ("SetTrackFolder", &["folder_id"]),
            ("SetTrackArmed", &["armed"]),
            ("SetTrackFrozen", &["frozen"]),
            ("SetTrackTune", &["tune_offset_cents"]),
            (
                "SetTransportConfig",
                &[
                    "count_in_bars",
                    "launch_quantization",
                    "metronome_enabled",
                    "metronome_volume",
                ],
            ),
        ];
        let rows = op_write_differential();
        assert_eq!(
            rows.len(),
            FROZEN_LEAVES.len(),
            "差分行数与末端冻结表不符 => 变体全集变了（新增/删除），先按实测读数改这张表，\
             ⛔ 删行来让它绿"
        );
        for (name, expected) in FROZEN_LEAVES {
            let row = rows
                .iter()
                .find(|candidate| candidate.name == name)
                .unwrap_or_else(|| panic!("末端冻结表里有 `{name}` 而差分表没有（顺序变了？）"));
            let observed: Vec<&str> = row
                .leaf_fields
                .iter()
                .map(String::as_str)
                .filter(|leaf| !is_instance_key_segment(leaf))
                .collect();
            if expected.is_empty() {
                // 二选一的第 2 支：空集**必须**由"末端段全是实例键"挣来，⛔ 白拿。
                // ⚠ 拆成两条断言（R187）：`assert!(<下界> && ….all(…))` 会把两个 `&&` 操作数
                // 并成一个"集合根"，那条常驻守卫就⛔ 认不出下界（实测命中本行一次）。
                // ⚠ 下界用 `!….is_empty()` 而⛔ `….len() >= 1`：后者是 R187 认得的写法①，
                // 却撞 clippy `len_zero`（`-D warnings` 下直接红）；`!root.is_empty()` 是
                // R187 的**另一条**显式写法，两者同时满足（实测两撞一次）。
                let unfiltered = &row.leaf_fields;
                assert!(
                    !unfiltered.is_empty(),
                    "变体 `{name}` 登记为『只写容器记录』，但差分**零末端段** => 它现在什么都不改\
                     （⛔ 让空集同时充当结论和证据；先跑判据三的探针定位扫描器）"
                );
                assert!(
                    unfiltered.iter().all(|leaf| is_instance_key_segment(leaf)),
                    "变体 `{name}` 登记为『只写容器记录』，但未过滤末端段里有**非**实例键的段 \
                     {unfiltered:#?} => 它现在写的是具名子字段（把字段名补进冻结表）\
                     或过滤器失效了（一段都没滤掉）"
                );
            } else {
                assert_eq!(
                    observed, expected,
                    "变体 `{name}` 的子字段写面与冻结表不符 => 有人改了它的末端字段，\
                     这片登记表必须一起改"
                );
            }
        }
    }

    /// 四条**新 `set` 类**（`SetTransportConfig` / `SetTempo` / `SetAuthor` / `SetTitle`）的
    /// `old_*` 相等口径**在合法文档上必须一致**（`[ARCH-OPS-001]` 的"陈旧载荷必被拒"）。
    ///
    /// ⚠ 四条里前三条的**手段不同**，这是实测事实（⛔ 不是推断）：
    /// * `SetTransportConfig` —— 派生的 `PartialEq`（⚙ 内部是逐字段、浮点用 `==`）；
    /// * `SetTempo` —— `same_f64`（**逐位**，`to_bits`）；
    /// * `SetAuthor` —— `String` 的 `==`（**逐字节**）；
    /// * `SetTitle` —— 同 `SetAuthor`（`String` 逐字节）。
    ///
    /// 差异只可能出在**浮点**上：`same_f64` 让 `-0.0` 与 `+0.0` 不等，而 `==` 让它们相等。
    /// ⚠ 但 `bpm` 的合法区间是 `MIN_BPM..=MAX_BPM`（`20.0..=999.0`）⇒ 一份 `validate()`
    /// 通过的文档里 `doc.bpm == ±0.0` **不可能** ⇒ ⭐ **那条差异路径不可达**。
    /// 本判据把这句话**机械地钉住**：在合法文档上，四者对"相等"与"不等"给出**同一**判定。
    /// 若将来谁把 `same_f64` 改成 `==`、或把 `MIN_BPM` 调成 `0.0`，本判据会说话。
    #[test]
    fn set_class_old_equality_agrees_on_valid_documents() {
        // ① `SetTransportConfig`：逐字段构造"只差一个字段"的旧值。
        let doc = fixture_document();
        let base = doc.transport;
        let mut variants: Vec<TransportConfig> = Vec::new();
        let mut toggled = base;
        toggled.metronome_enabled = !toggled.metronome_enabled;
        variants.push(toggled);
        let mut bars = base;
        bars.count_in_bars = bars.count_in_bars.wrapping_add(1);
        variants.push(bars);
        let mut quant = base;
        quant.launch_quantization = match quant.launch_quantization {
            LaunchQuantization::Off => LaunchQuantization::Bar,
            _ => LaunchQuantization::Off,
        };
        variants.push(quant);
        for (i, v) in variants.iter().enumerate() {
            let op = Op::SetTransportConfig {
                old_config: *v,
                new_config: base,
            };
            assert!(
                op.precondition(&doc).is_err(),
                "① 变体 {i} 与文档现值不同 ⇒ 必须被拒"
            );
        }
        let same = Op::SetTransportConfig {
            old_config: base,
            new_config: base,
        };
        assert!(same.precondition(&doc).is_ok(), "① 相等时必须接受");

        // ② `SetTempo`：合法区间内只有"不同数值"一种情形（-0.0/0.0 不在合法区间）。
        let op = Op::SetTempo {
            old_bpm: doc.bpm + 1.0,
            new_bpm: doc.bpm,
        };
        assert!(op.precondition(&doc).is_err(), "② 不同数值必须被拒");
        let same = Op::SetTempo {
            old_bpm: doc.bpm,
            new_bpm: doc.bpm,
        };
        assert!(same.precondition(&doc).is_ok(), "② 相等时必须接受");

        // ③ `SetAuthor`：只有"不同字符串"一种情形。
        let op = Op::SetAuthor {
            old_author: format!("{}x", doc.author),
            new_author: doc.author.clone(),
        };
        assert!(op.precondition(&doc).is_err(), "③ 不同串必须被拒");
        let same = Op::SetAuthor {
            old_author: doc.author.clone(),
            new_author: doc.author.clone(),
        };
        assert!(same.precondition(&doc).is_ok(), "③ 相等时必须接受");

        // ④ `SetTitle`：与 `SetAuthor` 同一条 `String` 逐字节口径。
        let op = Op::SetTitle {
            old_title: format!("{}x", doc.title),
            new_title: doc.title.clone(),
        };
        assert!(op.precondition(&doc).is_err(), "④ 不同标题必须被拒");
        let same = Op::SetTitle {
            old_title: doc.title.clone(),
            new_title: doc.title.clone(),
        };
        assert!(same.precondition(&doc).is_ok(), "④ 相等时必须接受");

        // ⑤ 合法文档上：`doc.bpm` 与 `0.0` 的关系（证明 `-0.0` 那条路**不可达**）。
        assert!(
            (MIN_BPM..=MAX_BPM).contains(&doc.bpm),
            "⑤ 合法文档的 bpm 必在区间内 ⇒ `-0.0 == 0.0` 那条差异不可达"
        );
    }

    /// `[MODEL-AST-007]` / `[MUST-GATE-014]`：**资产声明可改、可删、可逆**。
    ///
    /// 五条读数：
    /// ① **创建**（`old_asset: None`）只往 `assets` 加**一个**键，且⛔ 不碰 `clip_pool`；
    /// ② 创建的**结构逆**必须是 `RemoveAsset`（⛔ 不是"两个 `Some` 互绕"）⇒ 撤销后键消失、
    ///    文档**逐字节**回到创建前；
    /// ③ **更新**（`old_asset: Some(现值)`）的结构逆是 `SetAsset` 本身（纯交换）⇒
    ///    撤销后逐字节回原位；
    /// ④ 陈旧的 `old_asset`（等于别的值 / 该有却没有）⇒ `OpStateMismatch`，且文档不动；
    /// ⑤ `RemoveAsset`：现值不符、以及删一个**不存在**的键 ⇒ 都 `OpStateMismatch`。
    ///
    /// ⚠ 判据用 `structural_inverse()`（纯函数、⛔ 不读文档）来判"逆是哪个**变体**"，
    /// 用 `apply_inverse(&doc)` 来判"往返逐字节"。两者**不能混**：`invert(&doc)` 会拿
    /// **施加后**的文档去校验逆的前置条件（见 `invert` 的正文），因此它只适用于
    /// "已经施加过"的时刻 —— 这与本判据"先看逆变体"的意图不同。
    #[test]
    fn set_asset_is_reversible_and_rejects_a_stale_old_value() {
        let new_hash = crate::ids::AssetHash::of_bytes(b"snare");
        let new_asset = AssetMetadata {
            hash: new_hash.clone(),
            original_path: "samples/snare.wav".to_owned(),
            byte_len: 2_048,
            media_kind: MediaKind::Audio,
            license: "CC-BY-4.0".to_owned(),

            frames: None,
            sample_rate: None,
        };

        // ① 创建：只加一个键，⛔ 不碰 clip_pool。
        let mut doc = fixture_document();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let clips_before = doc.clip_pool.clone();
        let create = Op::SetAsset {
            asset_hash: new_hash.clone(),
            old_asset: None,
            new_asset: new_asset.clone(),
        };
        create.precondition(&doc).expect("创建的前置条件必须成立");

        // ② 结构逆必须是 RemoveAsset。
        let structural = create.structural_inverse().expect("创建必须有结构逆");
        assert!(
            matches!(structural, Op::RemoveAsset { .. }),
            "创建的**结构逆**必须是 RemoveAsset（⛔ 不是两个 Some 互绕），实际 {structural:?}"
        );

        create.apply(&mut doc).expect("必须能创建");
        assert_eq!(doc.assets.get(&new_hash), Some(&new_asset));
        assert_eq!(doc.clip_pool, clips_before, "创建资产 ⛔ 不得碰 clip_pool");
        assert_eq!(doc.assets.len(), 3, "夹具原有 2 条 + 新建 1 条");
        create.apply_inverse(&mut doc).expect("逆必须能应用");
        assert!(!doc.assets.contains_key(&new_hash), "撤销后键必须消失");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before,
            "创建后撤销必须**逐字节**回到原位"
        );

        // ③ 更新：结构逆仍是 SetAsset；往返逐字节。
        let original = doc
            .assets
            .get(&kick_asset())
            .expect("夹具必须有 kick 资产")
            .clone();
        let mut updated = original.clone();
        updated.license = "CC-BY-4.0".to_owned();
        let before_update = serde_json::to_vec(&doc).expect("s");
        let update = Op::SetAsset {
            asset_hash: kick_asset(),
            old_asset: Some(original.clone()),
            new_asset: updated.clone(),
        };
        update.precondition(&doc).expect("更新的前置条件必须成立");
        assert!(
            matches!(update.structural_inverse(), Ok(Op::SetAsset { .. })),
            "更新的结构逆仍是 SetAsset"
        );
        update.apply(&mut doc).expect("必须能更新");
        assert_eq!(doc.assets.get(&kick_asset()), Some(&updated));
        update.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(
            serde_json::to_vec(&doc).expect("s"),
            before_update,
            "更新后撤销必须**逐字节**回到原位"
        );

        // ④ 陈旧的 old_asset 被拒，且文档不动。
        for stale in [
            Op::SetAsset {
                asset_hash: kick_asset(),
                old_asset: Some(updated.clone()),
                new_asset: new_asset.clone(),
            },
            Op::SetAsset {
                asset_hash: new_hash.clone(),
                old_asset: Some(new_asset.clone()),
                new_asset: new_asset.clone(),
            },
        ] {
            let snapshot = serde_json::to_vec(&doc).expect("s");
            let error = stale.apply(&mut doc).expect_err("陈旧旧值必须被拒");
            assert!(
                matches!(error, ModelError::OpStateMismatch { .. }),
                "必须报 OpStateMismatch, 实际 {error:?}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("s"),
                snapshot,
                "被拒之后文档必须逐字节不动"
            );
        }

        // ⑤ RemoveAsset：键不存在、以及现值不符，都必须被拒。
        let missing = Op::RemoveAsset {
            asset_hash: new_hash.clone(),
            previous_asset: new_asset.clone(),
        };
        assert!(
            matches!(
                missing.precondition(&doc),
                Err(ModelError::OpStateMismatch { .. })
            ),
            "删除一个不存在的键必须被拒（⛔ 不静默成功）"
        );
        let wrong_previous = Op::RemoveAsset {
            asset_hash: kick_asset(),
            previous_asset: new_asset.clone(),
        };
        assert!(
            matches!(
                wrong_previous.precondition(&doc),
                Err(ModelError::OpStateMismatch { .. })
            ),
            "previous_asset 与现值不符必须被拒"
        );
        let good = Op::RemoveAsset {
            asset_hash: kick_asset(),
            previous_asset: original.clone(),
        };
        good.precondition(&doc).expect("正确的删除必须成立");
        let snapshot = serde_json::to_vec(&doc).expect("s");
        good.apply(&mut doc).expect("必须能删除");
        assert!(!doc.assets.contains_key(&kick_asset()));
        good.apply_inverse(&mut doc).expect("逆必须能应用");
        assert_eq!(serde_json::to_vec(&doc).expect("s"), snapshot);
    }
    /// 把源码文本**归一成 LF**（CRLF 与裸 CR 都变成 `\n`）。
    ///
    /// ⚠ 为什么需要：判据用**多行字面量**当锚点（`"\n    }"` 之类）。本仓 `.gitattributes`
    /// 不存在、`core.autocrlf` 在 Windows runner 上默认为真 ⇒ ⭐ **同一个文件在 Windows 的
    /// 工作树里是 CRLF** ⇒ 内嵌 `\n` 的锚点**找不到**，而 linux/macOS 腿全绿 ⇒
    /// ⭐ **只有 windows 腿红**。照 `project.rs` 与 `model_isolation.rs` 已有的范式，读入后
    /// **立刻**归一。
    fn normalize_lf(text: &str) -> String {
        text.replace("\r\n", "\n").replace('\r', "\n")
    }

    /// 取 `needle` **之后**第一个花括号块的内容（`needle` 必须在块之前）。
    ///
    /// ⚠ 为什么不用 `find("\n    }")` 这类**靠缩进的锚点**：那样的锚点同时受**行尾**
    /// （CRLF）与**缩进**（rustfmt 变化）影响。花括号配对对两者都免疫。
    /// ⚠ **找不到块 ⇒ `panic`**（第 41 条：⛔ 不许静默返回空串让判据空绿）。
    fn braced_body_after<'a>(text: &'a str, needle: &str) -> &'a str {
        let at = text
            .find(needle)
            .unwrap_or_else(|| panic!("源码里找不到锚点 `{needle}`"));
        let rest = &text[at..];
        let open = rest
            .find('{')
            .unwrap_or_else(|| panic!("锚点 `{needle}` 之后没有花括号块"));
        let body = &rest[open + 1..];
        let mut depth = 1_i32;
        for (idx, ch) in body.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &body[..idx];
                    }
                }
                _ => {}
            }
        }
        panic!("锚点 `{needle}` 的花括号块没有闭合");
    }

    /// `pub enum Op` 的**顶层变体名全集**，从源码**现读**（⛔ 不手抄）。
    ///
    /// ⚠ 这是**唯一**一份变体名抽取器：往返审计与 `Op::name()` 守卫**共用**它，
    /// ⛔ 不许各写一份（第 44 条：手抄/复制的清单会漂移）。
    /// ⚠ 抽不到东西 ⇒ `panic`（第 41 条：⛔ 不留永远绿的判据）。
    fn declared_op_variants() -> Vec<String> {
        let src = include_str!("ops.rs");
        let start = src.find("pub enum Op {").expect("枚举存在");
        let rest = &src[start..];
        let mut depth = 0usize;
        let mut end = 0usize;
        for (idx, ch) in rest.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = idx;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &rest[..=end];
        let mut declared: Vec<String> = Vec::new();
        for line in body.lines() {
            let Some(t) = line.strip_prefix("    ") else {
                continue;
            };
            if t.starts_with(' ') || t.is_empty() {
                continue;
            }
            let name: String = t
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            let after = &t[name.len()..];
            if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && (after.starts_with(" {") || after.starts_with(','))
            {
                declared.push(name);
            }
        }
        declared.sort_unstable();
        declared.dedup();
        assert!(
            !declared.is_empty(),
            "从源码现读变体清单失败（解析器坏了）=> 响亮失败而不是空绿"
        );
        declared
    }

    /// ⭐ **CRLF 回归判据**（内存文本 —— 本地无法造 CRLF 工作树，故用合成文本证明）。
    ///
    /// ⚠ **先纠正一条我自己的错误推断**：我早先以为"CRLF 会让 `find("\n    }")` 找不到锚点"。
    /// ⭐ **实测不成立** —— CRLF 的 `...\r\n    }` **仍然含有**子串 `\n    }` ⇒ 那个 `find` 在
    /// CRLF 上**照样命中**。所以本单在**这两处**的真正收益是**稳健性/一致性**（与仓内 6 处范式
    /// 统一、且不再依赖缩进），⛔ **不是**修一个已证的 CRLF 缺陷。
    ///
    /// ⭐ 但归一**确实**有必要：一旦把 CRLF 文本交给**逐行**消费者（`split('\n')`／
    /// `ends_with`／`==` 比较），⭐ **残留的 `\r` 会出现在每行末尾** ⇒ 那些比较会失败。
    /// 本判据把"归一之后 `\r` 一个不剩"钉住。
    #[test]
    fn lf_normalisation_and_brace_matching_survive_a_crlf_working_tree() {
        let lf = "pub const fn name(&self) -> &'static str {\n    match self {\n        Self::A { .. } => \"A\",\n        Self::B { .. } => \"B\",\n    }\n}\n";
        let crlf = lf.replace('\n', "\r\n");
        assert!(crlf.contains("\r\n"), "夹具必须真的含 CRLF");
        assert_ne!(lf, crlf, "两种行尾必须真的不同，否则本判据空转");
        assert!(!lf.contains('\r'), "LF 版本不得含 CR");
        assert!(crlf.contains('\r'), "CRLF 版本本来含 CR");

        // ⭐ 归一之后：`\r` 一个都不剩（这是归一的**可判**收益）。
        let normalized = normalize_lf(&crlf);
        assert!(!normalized.contains('\r'), "归一之后不得再有 CR 残留");
        assert_eq!(normalized, lf, "归一之后必须与 LF 版本逐字节相同");

        let anchor = "pub const fn name(&self) -> &'static str {";
        // ⭐ 归一 + 花括号配对 ⇒ **两种行尾给出同一段正文**。
        let lf_normalized = normalize_lf(lf);
        let from_lf = braced_body_after(&lf_normalized, anchor);
        let from_crlf = braced_body_after(&normalized, anchor);
        assert_eq!(from_lf, from_crlf, "归一之后两种行尾必须得到同一段正文");
        assert!(from_lf.contains("Self::A") && from_lf.contains("Self::B"));

        // ⚠ **记录实测事实（⛔ 不要重复我早先的错误推断）**：缩进锚点 `"\n    }"` 在
        // **未归一的 CRLF** 文本上**仍然命中**（`\r\n    }` 含该子串）⇒ 它不是这两处的
        // 真正脆弱点。本判据把它**钉成事实**，免得后人再据错因去做改动。
        assert!(
            crlf.find("\n    }").is_some(),
            "实测：CRLF 文本仍含该子串 ⇒ 缩进锚点不是 CRLF 脆弱点（纠正早先推断）"
        );

        // ⭐ 第 41 条：锚点缺失／块未闭合必须**响亮失败**（⛔ 不返回空串）。
        let missing =
            std::panic::catch_unwind(|| braced_body_after(lf, "pub fn nonexistent(").len());
        assert!(
            missing.is_err(),
            "锚点缺失必须 panic（⛔ 不许静默给空正文）"
        );
        let unclosed =
            std::panic::catch_unwind(|| braced_body_after("fn f() { { ", "fn f()").len());
        assert!(unclosed.is_err(), "花括号未闭合必须 panic");
    }

    /// 从 `Op::name()` 的**源码正文**现读 `Self::<变体> => "<字符串>"` 臂。
    ///
    /// ⚠ 这是本判据的**独立真相**：它**不调用** `name()`（那会自我确认），
    /// 而是把**源码里写下的**映射读出来。
    fn name_arms_from_source() -> (
        std::collections::BTreeMap<String, String>,
        Vec<String>,
        Vec<String>,
    ) {
        // ⚠ 同一个理由：归一 + 花括号配对（`include_str!` 把工作树里的行尾也编进来）。
        let src = normalize_lf(include_str!("ops.rs"));
        let body = braced_body_after(&src, "pub const fn name(&self) -> &'static str {");
        let mut map: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut duplicate_strings: Vec<String> = Vec::new();
        let mut duplicate_arms: Vec<String> = Vec::new();
        for line in body.lines() {
            let Some(at) = line.find("Self::") else {
                continue;
            };
            let after = &line[at + "Self::".len()..];
            let variant: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let Some(quote) = line.find('"') else {
                continue;
            };
            let Some(close) = line[quote + 1..].find('"') else {
                continue;
            };
            let value = line[quote + 1..quote + 1 + close].to_owned();
            if variant.is_empty() || value.is_empty() {
                continue;
            }
            if !seen.insert(value.clone()) {
                duplicate_strings.push(value.clone());
            }
            if map.insert(variant.clone(), value).is_some() {
                duplicate_arms.push(variant);
            }
        }
        assert!(
            !map.is_empty(),
            "从 name() 源码抽到 0 条臂 => 抽取器失灵 => 响亮失败"
        );
        (map, duplicate_strings, duplicate_arms)
    }

    /// **`Op::name()` 的返回值内容必须有守**（`[ARCH-OPS-001]` / JSON 变体名）。
    ///
    /// ⚠ 它今天**唯一的**保护是**编译器**（漏臂 => `E0004`）。⭐ 但**两个变体返回同一
    /// 字符串**编译得过、今天没有任何判据会红。
    ///
    /// ⭐ **第二重后果（实测）**：`name()` 在生产里被当**线上标识**用 ——
    /// `yeban-mcp/src/domain/automation.rs:258` 把它序列化进 MCP 输出；
    /// `yeban-mcp/src/domain/import_audio.rs:1185` 把它当契约字面量比对。
    /// => 重名不是"不好看"，是线上载荷里的**歧义标识**。
    #[test]
    fn every_op_name_is_unique_and_equals_its_variant_name() {
        let declared = declared_op_variants();
        let showcase = showcase_ops();
        assert!(
            !showcase.is_empty(),
            "showcase_ops() 为空 => 本判据会空绿 => 响亮失败"
        );
        let (arms, duplicate_strings, duplicate_arms) = name_arms_from_source();

        assert!(
            duplicate_strings.is_empty(),
            "Op::name() 有**两个变体返回同一字符串** {duplicate_strings:?} => 它是 JSON \
             变体名（线上载荷标识），重名会让载荷歧义"
        );
        assert!(
            duplicate_arms.is_empty(),
            "Op::name() 有变体出现**两条臂** {duplicate_arms:?} => 后一条覆盖前一条"
        );

        let mismatched: Vec<String> = arms
            .iter()
            .filter(|(variant, value)| variant != value)
            .map(|(variant, value)| format!("{variant} => {value}"))
            .collect();
        assert!(
            mismatched.is_empty(),
            "Op::name() 的文档承诺值与**变体名**一致，但这些不一致: {mismatched:#?}"
        );

        let missing: Vec<&String> = declared
            .iter()
            .filter(|name| !arms.contains_key(name.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "这些变体在 Op::name() 里**没有臂** => 编译器本该拦住（E0004）: {missing:?}"
        );

        let covered: std::collections::BTreeSet<&str> = showcase
            .iter()
            .map(|op| {
                let name = op.name().to_owned();
                arms.iter()
                    .find(|(_, value)| **value == name)
                    .map(|(variant, _)| variant.as_str())
                    .unwrap_or("<未登记>")
            })
            .collect();
        let uncovered: Vec<&String> = declared
            .iter()
            .filter(|name| !covered.contains(name.as_str()))
            .collect();
        assert!(
            uncovered.is_empty(),
            "这些变体没有 showcase 实例 => 运行期一侧漏判了它们: {uncovered:?}"
        );

        eprintln!(
            "OP-NAME variants={} arms={} unique_strings={} equal_to_variant={}",
            declared.len(),
            arms.len(),
            duplicate_strings.is_empty(),
            mismatched.is_empty()
        );
    }

    /// ⭐ **T-FIX-489**：`SetClipPlacementFade` 的往返 / 可逆 / 前置条件，以及它与
    /// `SetClipPlacementDuration` 的**顺序契约**（先收窄淡值、再缩长度）。
    mod t_fix_489_fade_op {
        use super::{Op, fixture, fixture_document};
        use crate::{EntityId, YebanProjectV1};

        fn placement_fades(
            doc: &YebanProjectV1,
            track: EntityId,
            id: EntityId,
        ) -> (Option<u64>, Option<u64>) {
            let placement = doc
                .tracks
                .get(&track)
                .expect("轨道")
                .clips
                .get(&id)
                .expect("摆放");
            (placement.fade_in_ticks, placement.fade_out_ticks)
        }

        /// apply 真的写两个字段、`structural_inverse` 真的放回去（`None` ↔ `Some` 也原样）。
        #[test]
        fn the_fade_op_writes_and_inverts_both_fields() {
            let f = fixture();
            let mut doc = fixture_document();
            assert_eq!(placement_fades(&doc, f.lead, f.placement), (None, None));
            let op = Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(10),
                new_fade_out_ticks: Some(20),
            };
            op.precondition(&doc).expect("前置条件必须接受");
            op.apply(&mut doc).expect("apply 必须成");
            assert_eq!(
                placement_fades(&doc, f.lead, f.placement),
                (Some(10), Some(20))
            );
            let inverse = op.structural_inverse().expect("端点必须可逆");
            inverse.apply(&mut doc).expect("逆必须能放回");
            assert_eq!(
                placement_fades(&doc, f.lead, f.placement),
                (None, None),
                "逆必须恢复两端 `None`"
            );
        }

        /// 陈旧载荷（旧值与文档现值不等）被拒；`Some(0)` 与 `None` **不等价**。
        #[test]
        fn a_stale_or_zero_fade_payload_is_refused() {
            let f = fixture();
            let mut doc = fixture_document();
            let stale = Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: Some(0),
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(10),
                new_fade_out_ticks: None,
            };
            assert!(
                stale.precondition(&doc).is_err(),
                "`Some(0)` 与文档现值 `None` 不等价，必须拒"
            );
            let zero = Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(0),
                new_fade_out_ticks: None,
            };
            assert!(
                zero.precondition(&doc).is_err(),
                "`Some(0)` 新值必须拒（`ClipPlacement::validate` 同口径）"
            );
            let too_long = Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(3841),
                new_fade_out_ticks: None,
            };
            assert!(too_long.precondition(&doc).is_err(), "淡入超过时长必须拒");
            let _ = &mut doc;
        }

        /// **顺序契约**：缩长度之前淡值必须已经收窄 —— 否则模型响亮拒收（不偷偷改值）。
        #[test]
        fn shrinking_the_duration_refuses_a_fade_that_no_longer_fits() {
            let f = fixture();
            let mut doc = fixture_document();
            // 端点 3840，先给它一个末端淡出 3000。
            let widen = Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: None,
                new_fade_out_ticks: Some(3000),
            };
            widen.apply(&mut doc).expect("淡出 3000 ≤ 3840 合法");
            let shrink = Op::SetClipPlacementDuration {
                track_id: f.lead,
                placement_id: f.placement,
                old_duration_ticks: 3840,
                new_duration_ticks: 1000,
            };
            assert!(
                shrink.precondition(&doc).is_err(),
                "淡出 3000 > 新长度 1000 ⇒ 必须拒收并报告，⛔ 不许偷偷改淡值"
            );
            let narrow = Op::SetClipPlacementFade {
                track_id: f.lead,
                placement_id: f.placement,
                old_fade_in_ticks: None,
                old_fade_out_ticks: Some(3000),
                new_fade_in_ticks: None,
                new_fade_out_ticks: Some(500),
            };
            narrow.apply(&mut doc).expect("收窄必须成");
            shrink.precondition(&doc).expect("收窄后缩长度必须放行");
            shrink.apply(&mut doc).expect("缩长度必须成");
            assert_eq!(doc.tracks[&f.lead].clips[&f.placement].duration_ticks, 1000);
        }
    }

    /// ⭐ T-FIX-2006279 红对照判据（模型校验层）：总线键源在落盘前拒绝。
    #[test]
    fn connect_sidechain_from_bus_is_rejected_before_write() {
        let mut doc = YebanProjectV1::default();
        let bus = EntityId::new();
        let lead = EntityId::new();
        doc.tracks.insert(
            bus,
            TrackV3 {
                id: bus,
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            lead,
            TrackV3 {
                id: lead,
                ..TrackV3::default()
            },
        );
        doc.routing_graph.nodes = vec![bus, lead];
        let op = Op::ConnectRouting {
            edge: RoutingEdge {
                id: EntityId::new(),
                source_node: bus,
                destination_node: lead,
                kind: RoutingKind::Sidechain,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        };
        assert_eq!(
            op.apply(&mut doc),
            Err(ModelError::SidechainSourceIsBus { bus }),
            "来自总线的侧链键源必须响亮拒绝"
        );
        assert!(doc.routing_graph.edges.is_empty(), "拒绝时工程零改动");
    }

    /// ⭐ T-FIX-2007609 红对照判据（模型校验层）：总线源发送在落盘前拒绝。
    ///
    /// 与 `connect_sidechain_from_bus_is_rejected_before_write` 同款处置：
    /// `AuxReturn` 与 `Master` 作 `SendToAux` 源轨时，`ConnectRouting`
    /// 在落盘前响亮拒绝（固定一级口径）；MIDI/音频轨源放行。
    #[test]
    fn connect_send_to_aux_from_bus_is_rejected_before_write() {
        let mut doc = YebanProjectV1::default();
        let bus = EntityId::new();
        let bus2 = EntityId::new();
        let master = EntityId::new();
        let lead = EntityId::new();
        doc.tracks.insert(
            bus,
            TrackV3 {
                id: bus,
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            bus2,
            TrackV3 {
                id: bus2,
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            master,
            TrackV3 {
                id: master,
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            lead,
            TrackV3 {
                id: lead,
                ..TrackV3::default()
            },
        );
        doc.routing_graph.nodes = vec![bus, bus2, lead, master];
        // 辅助返回作源轨 ⇒ 拒绝（目的地是另一条合法的辅助返回轨，
        // 断言只钉源轨原因，不依赖目的地检查）。
        let op = Op::ConnectRouting {
            edge: RoutingEdge {
                id: EntityId::new(),
                source_node: bus,
                destination_node: bus2,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        };
        assert_eq!(
            op.apply(&mut doc),
            Err(ModelError::SendSourceIsBus { bus }),
            "来自辅助返回轨的发送源必须响亮拒绝"
        );
        // 主总线作源轨 ⇒ 同样拒绝。
        let op = Op::ConnectRouting {
            edge: RoutingEdge {
                id: EntityId::new(),
                source_node: master,
                destination_node: bus,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        };
        assert_eq!(
            op.apply(&mut doc),
            Err(ModelError::SendSourceIsBus { bus: master }),
            "来自主总线的发送源必须响亮拒绝"
        );
        assert!(doc.routing_graph.edges.is_empty(), "拒绝时工程零改动");
    }

    /// ⭐ T-FIX-2007609：MIDI/音频轨作发送源放行（与上一判据成对）。
    #[test]
    fn connect_send_to_aux_from_track_is_allowed() {
        let mut doc = YebanProjectV1::default();
        let bus = EntityId::new();
        let lead = EntityId::new();
        let audio = EntityId::new();
        doc.tracks.insert(
            bus,
            TrackV3 {
                id: bus,
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            lead,
            TrackV3 {
                id: lead,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            audio,
            TrackV3 {
                id: audio,
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
        );
        doc.routing_graph.nodes = vec![audio, bus, lead];
        for source in [lead, audio] {
            let edge_id = EntityId::new();
            let op = Op::ConnectRouting {
                edge: RoutingEdge {
                    id: edge_id,
                    source_node: source,
                    destination_node: bus,
                    kind: RoutingKind::SendToAux,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            };
            op.apply(&mut doc).expect("MIDI/音频轨作发送源必须放行");
            assert!(
                doc.routing_graph.edges.contains_key(&edge_id),
                "放行后边必须在图里"
            );
        }
    }

    /// ⭐ T-FIX-2007609：存量总线源发送边**不**在装载时被丢弃。
    ///
    /// 模型校验层只拦**新建**边：`RoutingGraph::validate` 不校验边类型与轨类型
    /// 的相容性 ⇒ 一条已在工程文件里的总线源 `SendToAux` 边照常打开、
    /// `validate()` 通过、JSON 往返后边仍在。删掉这条边再撤销会重放
    /// `ConnectRouting`，将被新前置条件拒绝 —— 与 T-FIX-2006279 侧链前例同一取舍。
    #[test]
    fn legacy_bus_sourced_send_edge_still_loads() {
        let mut doc = YebanProjectV1::default();
        let bus = EntityId::new();
        let bus2 = EntityId::new();
        let master = EntityId::new();
        let lead = EntityId::new();
        doc.tracks.insert(
            bus,
            TrackV3 {
                id: bus,
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            bus2,
            TrackV3 {
                id: bus2,
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            master,
            TrackV3 {
                id: master,
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        doc.tracks.insert(
            lead,
            TrackV3 {
                id: lead,
                ..TrackV3::default()
            },
        );
        doc.master_bus_track_id = master;
        let mut nodes = vec![bus, bus2, lead, master];
        nodes.sort_unstable();
        doc.routing_graph.nodes = nodes;
        // 存量边：绕过 Op 直接写入图（模拟旧版本写出的工程文件）。
        let edge_id = EntityId::new();
        doc.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: bus,
                destination_node: bus2,
                kind: RoutingKind::SendToAux,
                gain_db: Some(-6.0),
                source_lane: None,
                dest_lane: None,
            },
        );
        doc.validate().expect("存量总线源发送边必须能打开");
        // JSON 往返：边不丢失（装载不静默丢弃）。
        let json = serde_json::to_string(&doc).expect("工程必须能序列化");
        let reloaded: YebanProjectV1 = serde_json::from_str(&json).expect("工程必须能反序列化");
        assert_eq!(
            reloaded.routing_graph.edges.len(),
            1,
            "往返后存量边必须仍在"
        );
        assert!(
            reloaded.routing_graph.edges.contains_key(&edge_id),
            "往返后存量边身份不变"
        );
        reloaded.validate().expect("往返后工程仍须合法");
    }
}
