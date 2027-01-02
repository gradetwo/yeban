//! 提案（Musical PR）的领域表示与**可追溯记录** [MCP-TOOL-005/006/007/009/010]。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use yeban_model::{AutomationTarget, EntityId, Op, RoutingEdge, StampedOp, YebanProjectV1};

use super::section::ops_to_value;

/// 提案的生命周期状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalStatus {
    /// 待审查。
    Open,
    /// 已合并进主分支。
    Merged,
    /// 已拒绝（记录保留）。
    Rejected,
}

impl ProposalStatus {
    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Merged => "merged",
            Self::Rejected => "rejected",
        }
    }
}

/// 一次待创建的提案（由 `yeban_propose_section` / `yeban_edit_notes` / `yeban_set_macro` 产出）。
#[derive(Clone, Debug, PartialEq)]
pub struct ProposalDraft {
    /// 提案类别（`section` / `notes` / `macro`）。
    pub kind: &'static str,
    /// 一句话标题。
    pub title: String,
    /// 批次描述（进 `Op::Batch` 的 `description`）。
    pub description: String,
    /// 领域操作（顺序即施加顺序）。
    pub ops: Vec<Op>,
    /// 提案基于的主分支头提交。
    pub base_commit: EntityId,
    /// 提案创建时的撤销游标步数（与 `base_commit` 一起标识基线状态：
    /// undo/redo 不移动分支头、只移动游标，基线是否移动必须两者一起判）。
    pub base_undone: usize,
    /// 提案基于的工程内容摘要（合并时的冲突判定依据）。
    pub base_digest: String,
    /// 本次提案中按创建时音符集合展开的整片段变换所针对的片段
    /// （transposeClip/quantizeClip 等；紧凑 `ShiftClipNotes` 不在内）。
    /// 合并时据此披露主线随后新增的音符不会跟随变换（ISS-MY7LCO2C-61F3AD）。
    pub base_transform_clip_ids: BTreeSet<EntityId>,
}

/// 一条提案记录。
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    /// 提案身份。
    pub id: EntityId,
    /// 隔离分支名 `ai/proposal-{ulid}`。
    pub branch: String,
    /// 提案类别。
    pub kind: &'static str,
    /// 标题。
    pub title: String,
    /// 批次描述。
    pub description: String,
    /// 状态。
    pub status: ProposalStatus,
    /// 基于的主分支头。
    pub base_commit: EntityId,
    /// 创建时的撤销游标步数（与 `base_commit` 一起标识基线状态）。
    pub base_undone: usize,
    /// 提案分支上的提交（其父提交 **=** `base_commit`，见 `CommitGraph::create_branch`）。
    pub head_commit: EntityId,
    /// 主分支上的合并提交（未合并时为 `None`）。
    pub merge_commit: Option<EntityId>,
    /// 捕获的操作日志（带 `McpProposal` 来源与戳）。
    pub ops: Vec<StampedOp>,
    /// 创建时间 (Unix 毫秒，由注入的时钟提供)。
    pub created_at: u64,
    /// 本工程提案集内的单调创建序号（创建时取现存最大值 + 1，随提案段
    /// 落盘）。`created_at` 只有毫秒分辨率，同毫秒创建的提案靠它分不出
    /// 先后，旧排序退到 ULID 随机尾，清单即哈希乱序（ISS-MYAE5XKX-177A1B）；
    /// 序号才是创建序的权威。旧存档恢复的提案无此记录（0，排在有序号
    /// 者之前，彼此按 `created_at` 再按身份定序）。
    pub created_seq: u64,
    /// 决议时间。
    pub resolved_at: Option<u64>,
    /// 决议说明（合并信息或拒绝原因）。
    pub resolution: Option<String>,
    /// 提案创建时各轨的设备链身份序（track → device id 序）。
    /// slot 寻址 op（`SetParam` DeviceParam / 自动化泳道 / `MoveDevice`）
    /// 只带下标，合并时靠这份作者时链把下标解析回原设备身份，防止主线
    /// 插入/移动设备后静默改指（ISS-MYA9E3OO-1DBE37）。旧存档恢复的
    /// 提案无此记录（空表），合并时按身份未知处理。
    pub base_device_chains: BTreeMap<EntityId, Vec<EntityId>>,
    /// 提案创建时路由边整表快照（edge id → 边）。合并时对 `SetRoutingGain`
    /// 核对端点/类型身份，避免主线把同一 `edgeId` 改连到别的源/目的后
    /// 把旧提案增益静默落到新边上（ISS-MY6TGA8M-FE8425）。
    pub base_routing_edges: BTreeMap<EntityId, RoutingEdge>,
    /// 提案创建时各 MIDI 片段的音符身份集（clip → note ids）。用于合并时
    /// 判断整片段变换提案（transposeClip/quantizeClip 等按当时全部音符展开）
    /// 是否漏掉主线随后新增的音符并披露（ISS-MY7LCO2C-61F3AD）。
    pub base_clip_note_ids: BTreeMap<EntityId, Vec<EntityId>>,
    /// 提案创建时按当时音符集合展开的整片段变换所针对的片段集合。
    pub base_transform_clip_ids: BTreeSet<EntityId>,
    /// 提案创建时各自动化目标 op 的审阅披露（设备身份/参数名/钳位请求值，
    /// ISS-MYBT4OQ7-AE2871）：`Op::SetParam` 只带 slot/param 下标与钳位后
    /// 的值，deviceId/paramName 与被钳位的请求值不落进 op 本身，创建时
    /// 不捕获，`opSummary` 与合并冲突明细在保存重开后就无从披露。
    /// 旧存档恢复的提案无此记录（空表，摘要以 null 明示未知）。
    pub target_disclosures: Vec<OpTargetDisclosure>,
}

/// 一条自动化目标 op 在提案创建时的审阅披露（与 op 同序捕获）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OpTargetDisclosure {
    /// op 的自动化目标（slot/param 下标寻址原文）。
    pub target: AutomationTarget,
    /// 创建时该 slot 上的设备稳定身份（非 DeviceParam 或解析不到为 `None`）。
    pub device_id: Option<EntityId>,
    /// 创建时命中的参数规范名（同上）。
    pub param_name: Option<String>,
    /// `SetParam` 的旧值（自动化点/泳道 op 为 `None`）。
    pub old_value: Option<f32>,
    /// `SetParam` 的新值（钳位后的实际值；自动化 op 为 `None`）。
    pub new_value: Option<f32>,
    /// delta 越界被钳位时调用方请求的原值；未钳位为 `None`
    /// （此时请求值即新值，披露时以新值回填）。
    pub clamped_requested_value: Option<f32>,
}

/// 提案的**创建序**比较（清单 / 披露 / 落盘段共用同一口径）：
/// 先 `created_seq`（单调创建序号），再 `created_at`，最后身份兜底
/// 保证确定性。旧存档提案 `created_seq = 0`，恒排在有序号者之前。
#[must_use]
pub fn creation_order(left: &Proposal, right: &Proposal) -> std::cmp::Ordering {
    left.created_seq
        .cmp(&right.created_seq)
        .then_with(|| left.created_at.cmp(&right.created_at))
        .then_with(|| left.id.cmp(&right.id))
}

/// 捕获工程当前各 MIDI 片段的音符身份集（提案创建时调用）。
#[must_use]
pub fn capture_clip_note_ids(project: &YebanProjectV1) -> BTreeMap<EntityId, Vec<EntityId>> {
    project
        .clip_pool
        .iter()
        .filter_map(|(clip_id, entry)| {
            entry
                .content
                .notes()
                .map(|notes| (*clip_id, notes.keys().copied().collect::<Vec<EntityId>>()))
        })
        .collect()
}

/// 捕获工程当前路由边快照（提案创建时调用）。
#[must_use]
pub fn capture_routing_edges(project: &YebanProjectV1) -> BTreeMap<EntityId, RoutingEdge> {
    project.routing_graph.edges.clone()
}

/// 捕获工程当前各轨的设备链身份序（提案创建时调用）。
#[must_use]
pub fn capture_device_chains(project: &YebanProjectV1) -> BTreeMap<EntityId, Vec<EntityId>> {
    project
        .tracks
        .iter()
        .map(|(track_id, track)| {
            (
                *track_id,
                track.devices.iter().map(|device| device.id).collect(),
            )
        })
        .collect()
}

impl Proposal {
    /// 响应里用的**可追溯**摘要（含 op 类别清单，不含完整载荷）。
    #[must_use]
    pub fn summary(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "proposalId".to_owned(),
            Value::from(self.id.to_canonical_string()),
        );
        map.insert("branch".to_owned(), Value::from(self.branch.clone()));
        map.insert("kind".to_owned(), Value::from(self.kind));
        map.insert(
            "title".to_owned(),
            Value::from(self.display_text(&self.title)),
        );
        map.insert(
            "description".to_owned(),
            Value::from(self.display_text(&self.description)),
        );
        map.insert("status".to_owned(), Value::from(self.status.as_str()));
        map.insert(
            "baseCommit".to_owned(),
            Value::from(self.base_commit.to_canonical_string()),
        );
        map.insert(
            "headCommit".to_owned(),
            Value::from(self.head_commit.to_canonical_string()),
        );
        map.insert(
            "mergeCommit".to_owned(),
            self.merge_commit
                .map_or(Value::Null, |id| Value::from(id.to_canonical_string())),
        );
        map.insert("createdAt".to_owned(), Value::from(self.created_at));
        map.insert("createdSeq".to_owned(), Value::from(self.created_seq));
        map.insert(
            "resolvedAt".to_owned(),
            self.resolved_at.map_or(Value::Null, Value::from),
        );
        map.insert(
            "resolution".to_owned(),
            self.resolution
                .as_ref()
                .map_or(Value::Null, |text| Value::from(text.clone())),
        );
        map.insert("opCount".to_owned(), Value::from(self.ops.len()));
        // One entry per actual op so `opKinds.len() == opCount` and the
        // expanded operation makeup is unambiguous (T-FIX-2021049).
        map.insert(
            "opKinds".to_owned(),
            Value::Array(
                self.ops
                    .iter()
                    .map(|stamped| Value::from(stamped.op.name()))
                    .collect(),
            ),
        );
        const MAX_OP_SUMMARY: usize = 16;
        if self.ops.len() > MAX_OP_SUMMARY {
            map.insert("opSummaryTruncated".to_owned(), Value::Bool(true));
        }
        let mut disclosures: Vec<&OpTargetDisclosure> = self.target_disclosures.iter().collect();
        map.insert(
            "opSummary".to_owned(),
            Value::Array(
                self.ops
                    .iter()
                    .take(MAX_OP_SUMMARY)
                    .map(|stamped| Self::summarize_op(&stamped.op, &mut disclosures))
                    .collect(),
            ),
        );
        insert_removed_routing_edges(&mut map, self.ops.iter().map(|stamped| &stamped.op));
        Value::Object(map)
    }

    /// Title and description as shown to a reviewer. Proposals persisted
    /// by older builds can carry the all-zero placeholder id where the
    /// envelope target was unknown at creation time (self-addressed ops
    /// such as `setClipGain` with no envelope `trackId`); replace it with
    /// the first op target so a reopened proposal stays reviewable
    /// (ISS-MYBU9JCL-FB826E).
    fn display_text(&self, text: &str) -> String {
        if !text.contains(ZERO_ID_TEXT) {
            return text.to_owned();
        }
        let replacement = first_op_target_id(self.ops.iter().map(|stamped| &stamped.op))
            .unwrap_or_else(|| {
                self.ops
                    .first()
                    .map_or_else(|| "ops".to_owned(), |stamped| stamped.op.name().to_owned())
            });
        text.replace(ZERO_ID_TEXT, &replacement)
    }

    /// Compact op summary: every entry names its target entity ids
    /// (snake_case, as before) and the proposed value (camelCase value
    /// keys, as before), never a bare op kind, so a pending proposal can
    /// be reviewed before merging (ISS-MYBOITYB-0C6DCD). The match is
    /// exhaustive on purpose: a new `Op` variant must disclose its target
    /// and value here before it compiles. Text is bounded through
    /// `insert_bounded_text`; large payloads disclose counts and identity
    /// fields instead of the full payload (the `detail` view carries it).
    fn summarize_op(op: &Op, disclosures: &mut Vec<&OpTargetDisclosure>) -> Value {
        let mut map = Map::new();
        map.insert("op".to_owned(), Value::from(op.name()));
        match op {
            Op::AddNote {
                track_id,
                clip_id,
                note,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", &note.id);
                insert_value(&mut map, "startTick", note.start_tick);
                insert_value(&mut map, "durationTicks", note.duration_ticks);
                insert_value(&mut map, "pitch", note.pitch);
                insert_value(&mut map, "velocity", note.velocity);
            }
            Op::DeleteNote {
                track_id,
                clip_id,
                note_id,
                previous_note,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_value(&mut map, "startTick", previous_note.start_tick);
                insert_value(&mut map, "pitch", previous_note.pitch);
                insert_value(&mut map, "velocity", previous_note.velocity);
            }
            Op::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_value(&mut map, "deltaTick", *delta_tick);
                insert_value(&mut map, "deltaPitch", *delta_pitch);
            }
            Op::ShiftClipNotes {
                track_id,
                clip_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_value(&mut map, "deltaTick", *delta_tick);
                insert_value(&mut map, "deltaPitch", *delta_pitch);
            }
            Op::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id,
                old_vel,
                new_vel,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_value(&mut map, "oldVelocity", *old_vel);
                insert_value(&mut map, "newVelocity", *new_vel);
            }
            Op::SetNoteTiming {
                track_id,
                clip_id,
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_start_tick,
                new_duration_ticks,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_value(&mut map, "oldStartTick", *old_start_tick);
                insert_value(&mut map, "oldDurationTicks", *old_duration_ticks);
                insert_value(&mut map, "newStartTick", *new_start_tick);
                insert_value(&mut map, "newDurationTicks", *new_duration_ticks);
            }
            Op::SetNoteExpression {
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
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_opt_value(&mut map, "oldProbability", *old_probability);
                insert_opt_value(&mut map, "newProbability", *new_probability);
                insert_opt_value(&mut map, "oldRatchet", *old_ratchet);
                insert_opt_value(&mut map, "newRatchet", *new_ratchet);
                insert_opt_value(&mut map, "oldMicroTimingTicks", *old_micro_timing_ticks);
                insert_opt_value(&mut map, "newMicroTimingTicks", *new_micro_timing_ticks);
            }
            Op::SetNotePitchShape {
                track_id,
                clip_id,
                note_id,
                old_bend,
                old_slide,
                new_bend,
                new_slide,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_value(&mut map, "oldBendPointCount", old_bend.len());
                insert_value(&mut map, "newBendPointCount", new_bend.len());
                insert_slide(&mut map, "oldSlide", old_slide.as_ref());
                insert_slide(&mut map, "newSlide", new_slide.as_ref());
            }
            Op::SetNotePitchBendPoint {
                track_id,
                clip_id,
                note_id,
                tick,
                old_cents,
                new_cents,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_value(&mut map, "tick", *tick);
                insert_opt_value(&mut map, "oldCents", *old_cents);
                insert_opt_value(&mut map, "newCents", *new_cents);
            }
            Op::SetNoteDetune {
                track_id,
                clip_id,
                note_id,
                old_detune_cents,
                new_detune_cents,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", clip_id);
                insert_id(&mut map, "note_id", note_id);
                insert_opt_value(&mut map, "oldDetuneCents", *old_detune_cents);
                insert_opt_value(&mut map, "newDetuneCents", *new_detune_cents);
            }
            Op::AddClipPlacement {
                track_id,
                placement,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "clip_id", &placement.clip_id);
                insert_id(&mut map, "placement_id", &placement.id);
                insert_value(&mut map, "startTick", placement.start_tick);
                insert_value(&mut map, "durationTicks", placement.duration_ticks);
            }
            Op::RemoveClipPlacement {
                track_id,
                placement_id,
                previous_placement,
                ..
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_id(&mut map, "clip_id", &previous_placement.clip_id);
                insert_value(&mut map, "startTick", previous_placement.start_tick);
                insert_value(&mut map, "durationTicks", previous_placement.duration_ticks);
            }
            Op::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
                ..
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldPlacementCount", old_placements.len());
                insert_id(&mut map, "placement_id", &new_placement.id);
                insert_id(&mut map, "clip_id", &new_clip.id);
                insert_value(&mut map, "startTick", new_placement.start_tick);
                insert_value(&mut map, "durationTicks", new_placement.duration_ticks);
            }
            Op::AddClip { clip } => {
                insert_id(&mut map, "clip_id", &clip.id);
                insert_bounded_text(&mut map, "name", &clip.name);
                map.insert(
                    "note_count".to_owned(),
                    Value::from(clip.content.notes().map_or(0, |notes| notes.len())),
                );
            }
            Op::RemoveClip {
                clip_id,
                previous_clip,
            } => {
                insert_id(&mut map, "clip_id", clip_id);
                insert_bounded_text(&mut map, "name", &previous_clip.name);
                map.insert(
                    "note_count".to_owned(),
                    Value::from(previous_clip.content.notes().map_or(0, |notes| notes.len())),
                );
            }
            Op::SetClipName {
                clip_id,
                old_name,
                new_name,
            } => {
                insert_id(&mut map, "clip_id", clip_id);
                insert_bounded_text(&mut map, "oldName", old_name);
                insert_bounded_text(&mut map, "name", new_name);
            }
            Op::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            } => {
                insert_id(&mut map, "clip_id", clip_id);
                insert_value(&mut map, "oldGainDb", *old_gain_db);
                insert_value(&mut map, "newGainDb", *new_gain_db);
            }
            Op::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio,
                old_pitch_shift_cents,
                new_stretch_ratio,
                new_pitch_shift_cents,
            } => {
                insert_id(&mut map, "clip_id", clip_id);
                insert_value(&mut map, "oldStretchRatio", *old_stretch_ratio);
                insert_value(&mut map, "newStretchRatio", *new_stretch_ratio);
                insert_value(&mut map, "oldPitchShiftCents", *old_pitch_shift_cents);
                insert_value(&mut map, "newPitchShiftCents", *new_pitch_shift_cents);
            }
            Op::SetClipAudioExtras {
                clip_id,
                old_reverse,
                old_pan,
                old_send_db,
                new_reverse,
                new_pan,
                new_send_db,
            } => {
                insert_id(&mut map, "clip_id", clip_id);
                insert_value(&mut map, "oldReverse", *old_reverse);
                insert_value(&mut map, "newReverse", *new_reverse);
                insert_value(&mut map, "oldPan", *old_pan);
                insert_value(&mut map, "newPan", *new_pan);
                insert_value(&mut map, "oldSendDb", *old_send_db);
                insert_value(&mut map, "newSendDb", *new_send_db);
            }
            Op::SetClipAsset {
                clip_id,
                old_asset,
                new_asset,
            } => {
                insert_id(&mut map, "clip_id", clip_id);
                insert_bounded_text(&mut map, "oldAssetHash", &old_asset.to_string());
                insert_bounded_text(&mut map, "newAssetHash", &new_asset.to_string());
            }
            Op::SetDeviceBypassed {
                track_id,
                device_id,
                old_bypassed,
                new_bypassed,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", device_id);
                insert_value(&mut map, "oldBypassed", *old_bypassed);
                insert_value(&mut map, "newBypassed", *new_bypassed);
            }
            Op::SetPluginBinding {
                track_id,
                device_id,
                old_binding,
                new_binding,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", device_id);
                insert_plugin_binding(&mut map, "oldPlugin", old_binding.as_ref());
                insert_plugin_binding(&mut map, "newPlugin", new_binding.as_ref());
            }
            Op::SetDeviceIrAsset {
                track_id,
                device_id,
                old_ir_asset,
                new_ir_asset,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", device_id);
                insert_opt_text(&mut map, "oldIrAsset", old_ir_asset.as_deref());
                insert_opt_text(&mut map, "newIrAsset", new_ir_asset.as_deref());
            }
            Op::SetDeviceName {
                track_id,
                device_id,
                old_name,
                new_name,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", device_id);
                insert_bounded_text(&mut map, "oldName", old_name);
                insert_bounded_text(&mut map, "name", new_name);
            }
            Op::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_value(&mut map, "oldDurationTicks", *old_duration_ticks);
                insert_value(&mut map, "newDurationTicks", *new_duration_ticks);
            }
            Op::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                new_muted,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_value(&mut map, "oldMuted", *old_muted);
                insert_value(&mut map, "newMuted", *new_muted);
            }
            Op::SetClipPlacementSolo {
                track_id,
                placement_id,
                old_solo,
                new_solo,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_value(&mut map, "oldSolo", *old_solo);
                insert_value(&mut map, "newSolo", *new_solo);
            }
            Op::SetClipPlacementOffset {
                track_id,
                placement_id,
                old_offset_samples,
                new_offset_samples,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_value(&mut map, "oldOffsetSamples", *old_offset_samples);
                insert_value(&mut map, "newOffsetSamples", *new_offset_samples);
            }
            Op::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples,
                new_source_start_samples,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_opt_value(&mut map, "oldSourceStartSamples", *old_source_start_samples);
                insert_opt_value(&mut map, "newSourceStartSamples", *new_source_start_samples);
            }
            Op::SetClipPlacementLoop {
                track_id,
                placement_id,
                old_loop_config,
                new_loop_config,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_loop_config(&mut map, "oldLoop", old_loop_config);
                insert_loop_config(&mut map, "newLoop", new_loop_config);
            }
            Op::SetClipPlacementFade {
                track_id,
                placement_id,
                old_fade_in_ticks,
                old_fade_out_ticks,
                new_fade_in_ticks,
                new_fade_out_ticks,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_opt_value(&mut map, "oldFadeInTicks", *old_fade_in_ticks);
                insert_opt_value(&mut map, "newFadeInTicks", *new_fade_in_ticks);
                insert_opt_value(&mut map, "oldFadeOutTicks", *old_fade_out_ticks);
                insert_opt_value(&mut map, "newFadeOutTicks", *new_fade_out_ticks);
            }
            Op::SetClipPlacementCue {
                track_id,
                placement_id,
                old_cue,
                new_cue,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                match new_cue {
                    Some(cue) => {
                        insert_bounded_text(&mut map, "name", &cue.name);
                        insert_bounded_text(&mut map, "number", &cue.number);
                        insert_bounded_text(&mut map, "notes", &cue.notes);
                        insert_value(&mut map, "standby", cue.standby);
                    }
                    None => {
                        insert_value(&mut map, "cueCleared", true);
                    }
                }
                if let Some(old) = old_cue {
                    insert_bounded_text(&mut map, "oldName", &old.name);
                    insert_bounded_text(&mut map, "oldNumber", &old.number);
                    insert_bounded_text(&mut map, "oldNotes", &old.notes);
                    insert_value(&mut map, "oldStandby", old.standby);
                }
            }
            Op::SetClipTakes {
                track_id,
                placement_id,
                old_clip_id,
                new_clip_id,
                old_group,
                new_group,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_id(&mut map, "old_clip_id", old_clip_id);
                insert_id(&mut map, "clip_id", new_clip_id);
                insert_value(
                    &mut map,
                    "oldTakeCount",
                    old_group.as_ref().map_or(0, |group| group.takes.len()),
                );
                insert_value(
                    &mut map,
                    "newTakeCount",
                    new_group.as_ref().map_or(0, |group| group.takes.len()),
                );
            }
            Op::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "placement_id", placement_id);
                insert_tick_move_summary(&mut map, *old_start_tick, *new_start_tick);
            }
            Op::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => {
                insert_id(&mut map, "from_track_id", from_track);
                insert_id(&mut map, "track_id", to_track);
                insert_id(&mut map, "placement_id", placement_id);
                insert_tick_move_summary(&mut map, *old_start_tick, *new_start_tick);
            }
            Op::AddTrack { track, index } => {
                insert_id(&mut map, "track_id", &track.id);
                insert_bounded_text(&mut map, "name", &track.name);
                insert_opt_value(&mut map, "index", *index);
            }
            Op::RemoveTrack {
                track_id,
                previous_track,
                ..
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_bounded_text(&mut map, "name", &previous_track.name);
            }
            Op::MoveTrack {
                track_id,
                old_index,
                new_index,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldIndex", *old_index);
                insert_value(&mut map, "newIndex", *new_index);
            }
            Op::ConnectRouting { edge } => {
                for (key, value) in removed_routing_edge_fields(edge) {
                    map.insert(key.to_owned(), value);
                }
            }
            Op::DisconnectRouting { previous_edge, .. } => {
                // T-FIX-2020975: a destructive disconnect must name the
                // removed edge in opSummary, not a bare op name.
                for (key, value) in removed_routing_edge_fields(previous_edge) {
                    map.insert(key.to_owned(), value);
                }
            }
            Op::AddRoutingNode { node } | Op::RemoveRoutingNode { node } => {
                insert_id(&mut map, "node_id", node);
            }
            Op::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db,
            } => {
                insert_id(&mut map, "edge_id", edge_id);
                insert_opt_value(&mut map, "oldGainDb", *old_gain_db);
                insert_opt_value(&mut map, "newGainDb", *new_gain_db);
            }
            Op::InsertDevice {
                track_id,
                slot_index,
                device,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", &device.id);
                insert_value(&mut map, "slotIndex", *slot_index);
                insert_bounded_text(&mut map, "name", &device.name);
                insert_value(&mut map, "deviceKind", format!("{:?}", device.kind));
            }
            Op::RemoveDevice {
                track_id,
                slot_index,
                previous_device,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", &previous_device.id);
                insert_value(&mut map, "slotIndex", *slot_index);
                insert_bounded_text(&mut map, "name", &previous_device.name);
                insert_value(
                    &mut map,
                    "deviceKind",
                    format!("{:?}", previous_device.kind),
                );
            }
            Op::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "fromSlot", *from_slot);
                insert_value(&mut map, "toSlot", *to_slot);
            }
            Op::SetParam {
                target,
                old_val,
                new_val,
            } => {
                insert_target(&mut map, target);
                insert_value(&mut map, "oldValue", *old_val);
                insert_value(&mut map, "newValue", *new_val);
                let disclosure = take_disclosure(disclosures, target, Some((*old_val, *new_val)));
                insert_disclosure_fields(
                    &mut map,
                    target,
                    disclosure.and_then(|d| d.device_id),
                    disclosure.and_then(|d| d.param_name.as_deref()),
                    disclosure,
                    Some(*new_val),
                );
            }
            Op::SetDeviceParams {
                track_id,
                slot_index,
                device_id,
                old_params,
                new_params,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_id(&mut map, "device_id", device_id);
                insert_value(&mut map, "slotIndex", *slot_index);
                insert_value(&mut map, "oldParamCount", old_params.len());
                insert_params(&mut map, new_params);
            }
            Op::SetTrackMute {
                track_id,
                old_mute,
                new_mute,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldMute", *old_mute);
                insert_value(&mut map, "newMute", *new_mute);
            }
            Op::SetTransportConfig {
                old_config,
                new_config,
            } => {
                insert_serialized(&mut map, "oldConfig", old_config);
                insert_serialized(&mut map, "newConfig", new_config);
            }
            Op::SetAudioConfig {
                old_config,
                new_config,
            } => {
                insert_serialized(&mut map, "oldConfig", old_config);
                insert_serialized(&mut map, "newConfig", new_config);
            }
            Op::SetRngSeed { old_seed, new_seed } => {
                insert_value(&mut map, "oldSeed", *old_seed);
                insert_value(&mut map, "newSeed", *new_seed);
            }
            Op::SetTempo { old_bpm, new_bpm } => {
                insert_value(&mut map, "oldBpm", *old_bpm);
                insert_value(&mut map, "bpm", *new_bpm);
            }
            Op::SetAuthor {
                old_author,
                new_author,
            } => {
                insert_bounded_text(&mut map, "oldAuthor", old_author);
                insert_bounded_text(&mut map, "author", new_author);
            }
            Op::SetTitle {
                old_title,
                new_title,
            } => {
                insert_bounded_text(&mut map, "oldTitle", old_title);
                insert_bounded_text(&mut map, "title", new_title);
            }
            Op::SetDescription {
                old_description,
                new_description,
            } => {
                insert_bounded_text(&mut map, "oldDescription", old_description);
                insert_bounded_text(&mut map, "description", new_description);
            }
            Op::SetTags { old_tags, new_tags } => {
                insert_value(&mut map, "oldTagCount", old_tags.len());
                insert_text_list(&mut map, "tags", new_tags);
            }
            Op::SetLyrics {
                old_lines,
                new_lines,
                ..
            } => {
                const MAX_SUMMARY_LYRIC_LINES: usize = 8;
                insert_value(&mut map, "lineCount", new_lines.len());
                insert_value(&mut map, "oldLineCount", old_lines.len());
                if new_lines.len() > MAX_SUMMARY_LYRIC_LINES {
                    insert_value(&mut map, "linesTruncated", true);
                }
                map.insert(
                    "lines".to_owned(),
                    Value::Array(
                        new_lines
                            .iter()
                            .take(MAX_SUMMARY_LYRIC_LINES)
                            .map(|line| {
                                let mut entry = Map::new();
                                insert_value(&mut entry, "startTick", line.start_tick);
                                insert_bounded_text(&mut entry, "text", &line.text);
                                Value::Object(entry)
                            })
                            .collect(),
                    ),
                );
            }
            Op::SetTimeSignature {
                old_time_signature,
                new_time_signature,
            } => {
                insert_time_signature(&mut map, "oldTimeSignature", old_time_signature);
                insert_time_signature(&mut map, "timeSignature", new_time_signature);
            }
            Op::SetTempoPoint {
                tick,
                old_bpm,
                new_bpm,
            } => {
                let action = match (old_bpm, new_bpm) {
                    (None, Some(_)) => "add",
                    (Some(_), Some(_)) => "modify",
                    (_, None) => "delete",
                };
                insert_value(&mut map, "action", action);
                insert_value(&mut map, "tick", *tick);
                insert_opt_value(&mut map, "oldBpm", *old_bpm);
                insert_opt_value(&mut map, "bpm", *new_bpm);
            }
            Op::SetTimeSignaturePoint {
                tick,
                old_time_signature,
                new_time_signature,
            } => {
                insert_value(&mut map, "tick", *tick);
                insert_opt_time_signature(
                    &mut map,
                    "oldTimeSignature",
                    old_time_signature.as_ref(),
                );
                insert_opt_time_signature(&mut map, "timeSignature", new_time_signature.as_ref());
            }
            Op::SetKeySignature {
                old_key_signature,
                new_key_signature,
            } => {
                insert_key_signature(&mut map, "oldKeySignature", old_key_signature.as_ref());
                insert_key_signature(&mut map, "keySignature", new_key_signature.as_ref());
            }
            Op::SetAsset {
                asset_hash,
                old_asset,
                new_asset,
            } => {
                insert_bounded_text(&mut map, "assetHash", &asset_hash.to_string());
                insert_value(&mut map, "created", old_asset.is_none());
                insert_bounded_text(&mut map, "path", &new_asset.original_path);
                insert_value(&mut map, "byteLen", new_asset.byte_len);
                insert_value(&mut map, "mediaKind", format!("{:?}", new_asset.media_kind));
            }
            Op::RemoveAsset {
                asset_hash,
                previous_asset,
            } => {
                insert_bounded_text(&mut map, "assetHash", &asset_hash.to_string());
                insert_bounded_text(&mut map, "path", &previous_asset.original_path);
                insert_value(&mut map, "byteLen", previous_asset.byte_len);
            }
            Op::SetTrackColor {
                track_id,
                old_color,
                new_color,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_opt_text(&mut map, "oldColor", old_color.as_deref());
                insert_opt_text(&mut map, "color", new_color.as_deref());
            }
            Op::SetTrackSampler {
                track_id,
                old_sampler,
                new_sampler,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_sampler(&mut map, "oldSampler", old_sampler.as_ref());
                insert_sampler(&mut map, "sampler", new_sampler.as_ref());
            }
            Op::SetTrackLaneChains {
                track_id,
                old_lane_chains,
                new_lane_chains,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldLaneChainCount", old_lane_chains.len());
                insert_value(&mut map, "laneChainCount", new_lane_chains.len());
                insert_text_list(
                    &mut map,
                    "laneChainNames",
                    &new_lane_chains
                        .iter()
                        .map(|chain| chain.name.clone())
                        .collect::<Vec<_>>(),
                );
            }
            Op::SetTrackPreset {
                track_id,
                old_preset,
                new_preset,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_track_preset(&mut map, "oldPreset", old_preset.as_ref());
                insert_track_preset(&mut map, "preset", new_preset.as_ref());
            }
            Op::SetTrackName {
                track_id,
                old_name,
                new_name,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_bounded_text(&mut map, "oldName", old_name);
                insert_bounded_text(&mut map, "name", new_name);
            }
            Op::SetTrackSolo {
                track_id,
                old_solo,
                new_solo,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldSolo", *old_solo);
                insert_value(&mut map, "newSolo", *new_solo);
            }
            Op::SetTrackSoloSafe {
                track_id,
                old_solo_safe,
                new_solo_safe,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldSoloSafe", *old_solo_safe);
                insert_value(&mut map, "newSoloSafe", *new_solo_safe);
            }
            Op::SetTrackFolder {
                track_id,
                old_folder,
                new_folder,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_opt_id(&mut map, "old_folder_id", old_folder.as_ref());
                insert_opt_id(&mut map, "folder_id", new_folder.as_ref());
            }
            Op::SetTrackCollapsed {
                track_id,
                old_collapsed,
                new_collapsed,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldCollapsed", *old_collapsed);
                insert_value(&mut map, "newCollapsed", *new_collapsed);
            }
            Op::SetTrackArmed {
                track_id,
                old_armed,
                new_armed,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldArmed", *old_armed);
                insert_value(&mut map, "newArmed", *new_armed);
            }
            Op::SetTrackFrozen {
                track_id,
                old_frozen,
                new_frozen,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldFrozen", *old_frozen);
                insert_value(&mut map, "newFrozen", *new_frozen);
            }
            Op::SetTrackDelay {
                track_id,
                old_delay_samples,
                new_delay_samples,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldDelaySamples", *old_delay_samples);
                insert_value(&mut map, "newDelaySamples", *new_delay_samples);
            }
            Op::SetTrackInputRouting {
                track_id,
                old_input_channels,
                new_input_channels,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_input_routing(&mut map, "oldInputRouting", old_input_channels.as_ref());
                insert_input_routing(&mut map, "inputRouting", new_input_channels.as_ref());
            }
            Op::SetTrackTune {
                track_id,
                old_tune_cents,
                new_tune_cents,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldTuneCents", *old_tune_cents);
                insert_value(&mut map, "newTuneCents", *new_tune_cents);
            }
            Op::SetTrackMidiProgram {
                track_id,
                old_program,
                new_program,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_opt_value(&mut map, "oldProgram", *old_program);
                insert_opt_value(&mut map, "program", *new_program);
            }
            Op::SetTrackPolarity {
                track_id,
                old_invert,
                new_invert,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldInvertPolarity", *old_invert);
                insert_value(&mut map, "newInvertPolarity", *new_invert);
            }
            Op::SetMacro {
                track_id,
                macro_index,
                old_val,
                new_val,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "macroIndex", *macro_index);
                insert_value(&mut map, "oldValue", *old_val);
                insert_value(&mut map, "newValue", *new_val);
            }
            Op::SetMacroMappings {
                track_id,
                macro_index,
                old_mappings,
                new_mappings,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "macroIndex", *macro_index);
                insert_value(&mut map, "oldMappingCount", old_mappings.len());
                insert_value(&mut map, "mappingCount", new_mappings.len());
            }
            Op::SetTrackMacros {
                track_id,
                old_macros,
                new_macros,
            } => {
                insert_id(&mut map, "track_id", track_id);
                insert_value(&mut map, "oldMacroCount", old_macros.len());
                insert_value(&mut map, "macroCount", new_macros.len());
                insert_text_list(
                    &mut map,
                    "macroNames",
                    &new_macros
                        .iter()
                        .map(|parameter| parameter.name.clone())
                        .collect::<Vec<_>>(),
                );
            }
            Op::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point,
            } => {
                insert_target(&mut map, target);
                insert_target_disclosure(&mut map, target, disclosures);
                insert_id(&mut map, "point_id", point_id);
                insert_value(&mut map, "created", old_point.is_none());
                insert_value(&mut map, "tick", new_point.tick);
                insert_value(&mut map, "value", new_point.value);
                if let Some(old) = old_point {
                    insert_value(&mut map, "oldTick", old.tick);
                    insert_value(&mut map, "oldValue", old.value);
                }
            }
            Op::RemoveAutomationPoint {
                target,
                point_id,
                previous_point,
            } => {
                insert_target(&mut map, target);
                insert_target_disclosure(&mut map, target, disclosures);
                insert_id(&mut map, "point_id", point_id);
                insert_value(&mut map, "tick", previous_point.tick);
                insert_value(&mut map, "value", previous_point.value);
            }
            Op::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => {
                insert_target(&mut map, target);
                insert_target_disclosure(&mut map, target, disclosures);
                insert_value(&mut map, "created", old_lane.is_none());
                insert_value(
                    &mut map,
                    "oldPointCount",
                    old_lane.as_ref().map_or(0, |lane| lane.points.len()),
                );
                insert_value(&mut map, "pointCount", new_lane.points.len());
                insert_value(&mut map, "readEnabled", new_lane.read_enabled);
            }
            Op::RemoveAutomationLane {
                target,
                previous_lane,
            } => {
                insert_target(&mut map, target);
                insert_target_disclosure(&mut map, target, disclosures);
                insert_value(&mut map, "pointCount", previous_lane.points.len());
            }
            Op::SetSection {
                section_id,
                old_section,
                new_section,
            } => {
                insert_id(&mut map, "section_id", section_id);
                insert_value(&mut map, "created", old_section.is_none());
                insert_bounded_text(&mut map, "name", &new_section.name);
                insert_value(&mut map, "startTick", new_section.start_tick);
                insert_value(&mut map, "endTick", new_section.end_tick);
                if let Some(old) = old_section {
                    insert_bounded_text(&mut map, "oldName", &old.name);
                    insert_value(&mut map, "oldStartTick", old.start_tick);
                    insert_value(&mut map, "oldEndTick", old.end_tick);
                }
            }
            Op::RemoveSection {
                section_id,
                previous_section,
            } => {
                insert_id(&mut map, "section_id", section_id);
                insert_bounded_text(&mut map, "name", &previous_section.name);
                insert_value(&mut map, "startTick", previous_section.start_tick);
                insert_value(&mut map, "endTick", previous_section.end_tick);
            }
            Op::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => {
                insert_id(&mut map, "scene_id", scene_id);
                insert_value(&mut map, "created", old_scene.is_none());
                insert_bounded_text(&mut map, "name", &new_scene.name);
                insert_opt_value(&mut map, "tempo", new_scene.tempo);
                insert_value(&mut map, "slotCount", new_scene.slots.len());
                if let Some(old) = old_scene {
                    insert_bounded_text(&mut map, "oldName", &old.name);
                    insert_opt_value(&mut map, "oldTempo", old.tempo);
                }
            }
            Op::RemoveScene {
                scene_id,
                previous_scene,
            } => {
                insert_id(&mut map, "scene_id", scene_id);
                insert_bounded_text(&mut map, "name", &previous_scene.name);
                insert_opt_value(&mut map, "tempo", previous_scene.tempo);
            }
            Op::AddPlaybackMarker { marker } | Op::DeletePlaybackMarker { marker } => {
                insert_id(&mut map, "marker_id", &marker.id);
                insert_value(&mut map, "tick", marker.tick);
                insert_bounded_text(&mut map, "label", &marker.label);
            }
            Op::RenamePlaybackMarker {
                id,
                old_label,
                new_label,
            } => {
                insert_id(&mut map, "marker_id", id);
                insert_bounded_text(&mut map, "oldLabel", old_label);
                insert_bounded_text(&mut map, "label", new_label);
            }
            Op::SetChords {
                old_chords,
                new_chords,
            } => {
                insert_value(&mut map, "oldChordCount", old_chords.len());
                insert_value(&mut map, "chordCount", new_chords.len());
                if new_chords.len() > MAX_SUMMARY_LIST {
                    insert_value(&mut map, "chordsTruncated", true);
                }
                map.insert(
                    "chords".to_owned(),
                    Value::Array(
                        new_chords
                            .iter()
                            .take(MAX_SUMMARY_LIST)
                            .map(|chord| {
                                let mut entry = Map::new();
                                insert_id(&mut entry, "chord_id", &chord.id);
                                insert_value(&mut entry, "tick", chord.tick);
                                insert_value(&mut entry, "durationTicks", chord.duration_ticks);
                                insert_bounded_text(&mut entry, "symbol", &chord.symbol);
                                Value::Object(entry)
                            })
                            .collect(),
                    ),
                );
            }
            Op::SetModRoute {
                route_id,
                old_route,
                new_route,
            } => {
                insert_id(&mut map, "route_id", route_id);
                insert_value(&mut map, "created", old_route.is_none());
                insert_target(&mut map, &new_route.target);
                insert_target_disclosure(&mut map, &new_route.target, disclosures);
                insert_value(&mut map, "depth", new_route.depth);
                insert_value(&mut map, "enabled", new_route.enabled);
            }
            Op::RemoveModRoute {
                route_id,
                old_route,
            } => {
                insert_id(&mut map, "route_id", route_id);
                insert_target(&mut map, &old_route.target);
                insert_target_disclosure(&mut map, &old_route.target, disclosures);
                insert_value(&mut map, "depth", old_route.depth);
                insert_value(&mut map, "enabled", old_route.enabled);
            }
            Op::Batch { ops, description } => {
                insert_value(&mut map, "opCount", ops.len());
                insert_bounded_text(&mut map, "description", description);
                if ops.len() > MAX_SUMMARY_LIST {
                    insert_value(&mut map, "opsTruncated", true);
                }
                map.insert(
                    "ops".to_owned(),
                    Value::Array(
                        ops.iter()
                            .take(MAX_SUMMARY_LIST)
                            .map(|op| Self::summarize_op(op, disclosures))
                            .collect(),
                    ),
                );
            }
        }
        Value::Object(map)
    }

    /// 提案的**完整**载荷（op 逐条，供审查者比对；`ARCH-OPS-002` 的 Musical PR 审查）。
    #[must_use]
    pub fn detail(&self) -> Value {
        let mut map = self.summary().as_object().cloned().unwrap_or_default();
        map.insert(
            "ops".to_owned(),
            Value::Array(
                self.ops
                    .iter()
                    .map(|stamped| {
                        serde_json::json!({
                            "origin": stamped.origin,
                            "timestamp": stamped.timestamp,
                            "op": serde_json::to_value(&stamped.op).unwrap_or(Value::Null),
                        })
                    })
                    .collect(),
            ),
        );
        Value::Object(map)
    }
}

/// Canonical text of the zero `EntityId`, never a real target.
const ZERO_ID_TEXT: &str = "00000000000000000000000000";

/// First real target id named by `ops`, read back from the shared
/// `summarize_op` formatting so every op kind discloses its target the
/// same way in `opSummary` and in proposal titles. Clip and placement
/// targets win over the track that merely contains them.
#[must_use]
pub fn first_op_target_id<'a>(ops: impl IntoIterator<Item = &'a Op>) -> Option<String> {
    const TARGET_KEYS: [&str; 8] = [
        "clip_id",
        "placement_id",
        "track_id",
        "note_id",
        "device_id",
        "edge_id",
        "node_id",
        "route_id",
    ];
    for op in ops {
        let summary = Proposal::summarize_op(op, &mut Vec::new());
        let Some(entry) = summary.as_object() else {
            continue;
        };
        for key in TARGET_KEYS {
            if let Some(id) = entry.get(key).and_then(Value::as_str)
                && id != ZERO_ID_TEXT
            {
                return Some(id.to_owned());
            }
        }
        if let Some(id) = entry
            .iter()
            .filter(|(key, _)| key.ends_with("_id"))
            .filter_map(|(_, value)| value.as_str())
            .find(|id| *id != ZERO_ID_TEXT)
        {
            return Some(id.to_owned());
        }
    }
    None
}

/// One removed routing edge as receipt fields (T-FIX-2020975): the single
/// definition shared by `opSummary` entries and the `removedEdges` list, so
/// a disconnect receipt always names edgeId, kind, endpoints and gainDb.
fn removed_routing_edge_fields(edge: &yeban_model::RoutingEdge) -> [(&'static str, Value); 5] {
    [
        ("edgeId", Value::from(edge.id.to_canonical_string())),
        ("edgeKind", Value::from(format!("{:?}", edge.kind))),
        (
            "sourceNode",
            Value::from(edge.source_node.to_canonical_string()),
        ),
        (
            "destinationNode",
            Value::from(edge.destination_node.to_canonical_string()),
        ),
        (
            "gainDb",
            edge.gain_db
                .map_or(Value::Null, |gain| Value::from(f64::from(gain))),
        ),
    ]
}

/// Collect every `DisconnectRouting` edge in `ops` (recursing into batches),
/// in op order.
fn collect_removed_routing_edges<'a>(
    ops: impl IntoIterator<Item = &'a Op>,
    out: &mut Vec<&'a yeban_model::RoutingEdge>,
) {
    for op in ops {
        match op {
            Op::DisconnectRouting { previous_edge, .. } => out.push(previous_edge),
            Op::Batch { ops, .. } => collect_removed_routing_edges(ops.iter(), out),
            _ => {}
        }
    }
}

/// Disclose removed routing edges on a receipt map (T-FIX-2020975): when the
/// ops disconnect any edge, insert `removedEdges` (each entry naming edgeId,
/// edgeKind, sourceNode, destinationNode, gainDb) plus the explicit
/// `disconnectedRoutingEdgeCount`. The list is capped; truncation is flagged
/// with `removedEdgesTruncated` and the count always carries the true total,
/// so a batch deletion is never silently shortened. No disconnect, no keys:
/// connectRouting and other receipts keep their existing shape.
pub fn insert_removed_routing_edges<'a>(
    map: &mut Map<String, Value>,
    ops: impl IntoIterator<Item = &'a Op>,
) {
    const MAX_REMOVED_EDGES: usize = 50;
    let mut removed = Vec::new();
    collect_removed_routing_edges(ops, &mut removed);
    if removed.is_empty() {
        return;
    }
    map.insert(
        "disconnectedRoutingEdgeCount".to_owned(),
        Value::from(removed.len()),
    );
    if removed.len() > MAX_REMOVED_EDGES {
        map.insert("removedEdgesTruncated".to_owned(), Value::Bool(true));
    }
    map.insert(
        "removedEdges".to_owned(),
        Value::Array(
            removed
                .into_iter()
                .take(MAX_REMOVED_EDGES)
                .map(|edge| {
                    Value::Object(
                        removed_routing_edge_fields(edge)
                            .into_iter()
                            .map(|(key, value)| (key.to_owned(), value))
                            .collect(),
                    )
                })
                .collect(),
        ),
    );
}

/// True when every op is a routing disconnect (T-FIX-2020975): such a batch
/// creates nothing, so its receipt must not report `created: true`.
#[must_use]
pub fn ops_are_pure_routing_disconnect(ops: &[Op]) -> bool {
    fn all_disconnect(ops: &[Op]) -> bool {
        ops.iter().all(|op| match op {
            Op::DisconnectRouting { .. } => true,
            Op::Batch { ops, .. } => !ops.is_empty() && all_disconnect(ops),
            _ => false,
        })
    }
    !ops.is_empty() && all_disconnect(ops)
}

/// Cap for list-valued summary fields (chords, tags, names, batch ops);
/// truncation is flagged beside the list, never silent.
const MAX_SUMMARY_LIST: usize = 8;

fn insert_id(map: &mut Map<String, Value>, key: &str, id: &EntityId) {
    map.insert(key.to_owned(), Value::from(id.to_canonical_string()));
}

fn insert_opt_id(map: &mut Map<String, Value>, key: &str, id: Option<&EntityId>) {
    map.insert(
        key.to_owned(),
        id.map_or(Value::Null, |id| Value::from(id.to_canonical_string())),
    );
}

fn insert_value(map: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    map.insert(key.to_owned(), value.into());
}

/// Placement move summary fields shared by same-track and cross-track moves:
/// old/new start ticks plus the signed delta (saturating only if a future
/// timeline bound ever exceeds i64, which current validation forbids).
fn insert_tick_move_summary(
    map: &mut Map<String, Value>,
    old_start_tick: u64,
    new_start_tick: u64,
) {
    let delta = i128::from(new_start_tick) - i128::from(old_start_tick);
    let delta = i64::try_from(delta).unwrap_or(if delta < 0 { i64::MIN } else { i64::MAX });
    insert_value(map, "oldStartTick", old_start_tick);
    insert_value(map, "newStartTick", new_start_tick);
    insert_value(map, "deltaTick", delta);
}

fn insert_opt_value<T: Into<Value>>(map: &mut Map<String, Value>, key: &str, value: Option<T>) {
    map.insert(key.to_owned(), value.map_or(Value::Null, Into::into));
}

fn insert_opt_text(map: &mut Map<String, Value>, key: &str, text: Option<&str>) {
    match text {
        Some(text) => insert_bounded_text(map, key, text),
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

/// Bounded text list: at most `MAX_SUMMARY_LIST` entries, each bounded,
/// with a `<key>Truncated` flag when entries were dropped.
fn insert_text_list(map: &mut Map<String, Value>, key: &str, texts: &[String]) {
    if texts.len() > MAX_SUMMARY_LIST {
        map.insert(format!("{key}Truncated"), Value::Bool(true));
    }
    if texts
        .iter()
        .take(MAX_SUMMARY_LIST)
        .any(|text| text.chars().count() > MAX_SUMMARY_TEXT_CHARS)
    {
        map.insert(format!("{key}TextTruncated"), Value::Bool(true));
    }
    map.insert(
        key.to_owned(),
        Value::Array(
            texts
                .iter()
                .take(MAX_SUMMARY_LIST)
                .map(|text| Value::from(bounded_summary_text(text)))
                .collect(),
        ),
    );
}

/// Fixed-shape config value through its own serde form (single definition;
/// these configs have no unbounded fields).
fn insert_serialized<T: serde::Serialize>(map: &mut Map<String, Value>, key: &str, value: &T) {
    map.insert(
        key.to_owned(),
        serde_json::to_value(value).unwrap_or(Value::Null),
    );
}

/// Automation target identity: lane name plus the ids and indexes that
/// pin the exact lane (track alone does not distinguish send, device
/// parameter, macro or controller lanes).
fn insert_target(map: &mut Map<String, Value>, target: &AutomationTarget) {
    insert_id(map, "track_id", &target.track_id());
    insert_value(map, "lane", automation_target_lane_name(*target));
    match target {
        AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. } => {}
        AutomationTarget::SendGain { edge_id, .. } => insert_id(map, "edge_id", edge_id),
        AutomationTarget::DeviceParam {
            slot_index,
            param_index,
            ..
        } => {
            insert_value(map, "slotIndex", *slot_index);
            insert_value(map, "paramIndex", *param_index);
        }
        AutomationTarget::Macro { macro_index, .. } => {
            insert_value(map, "macroIndex", *macro_index);
        }
        AutomationTarget::MidiCc {
            controller,
            channel,
            ..
        } => {
            insert_value(map, "controller", *controller);
            insert_opt_value(map, "channel", *channel);
        }
    }
}

/// Consume the first captured disclosure matching `target` (and, for
/// `SetParam`, its old/new values), so repeated writes to one target
/// each disclose their own step in op order.
fn take_disclosure<'a>(
    disclosures: &mut Vec<&'a OpTargetDisclosure>,
    target: &AutomationTarget,
    values: Option<(f32, f32)>,
) -> Option<&'a OpTargetDisclosure> {
    let position = disclosures.iter().position(|disclosure| {
        disclosure.target == *target
            && disclosure.old_value == values.map(|(old, _)| old)
            && disclosure.new_value == values.map(|(_, new)| new)
    })?;
    Some(disclosures.remove(position))
}

/// The one disclosure shape shared by `opSummary` entries and merge
/// conflict detail (ISS-MYBT4OQ7-AE2871): `trackId` always; a
/// DeviceParam target also names `deviceId`/`paramName` beside the
/// slot/param indexes from `insert_target`; a `SetParam` value write
/// also carries `requestedValue` / `appliedValue` / `clamped`. Unknown
/// identity or clamp state (a proposal restored from an archive written
/// before capture existed) is an explicit null, never a missing key
/// that reads as "not applicable".
fn insert_disclosure_fields(
    map: &mut Map<String, Value>,
    target: &AutomationTarget,
    device_id: Option<EntityId>,
    param_name: Option<&str>,
    disclosure: Option<&OpTargetDisclosure>,
    applied_value: Option<f32>,
) {
    if matches!(target, AutomationTarget::DeviceParam { .. }) {
        insert_opt_id(map, "deviceId", device_id.as_ref());
        insert_opt_text(map, "paramName", param_name);
    }
    if let Some(applied) = applied_value {
        match disclosure {
            // Unclamped, requested == applied == the new value already
            // disclosed beside this; only a clamp needs the extra pair
            // (the `resolvedParams` echo follows the same rule, and a
            // 512-op batch response stays bounded).
            Some(disclosure) => {
                insert_value(map, "clamped", disclosure.clamped_requested_value.is_some());
                if let Some(requested) = disclosure.clamped_requested_value {
                    insert_value(map, "requestedValue", requested);
                    insert_value(map, "appliedValue", applied);
                }
            }
            None => {
                map.insert("clamped".to_owned(), Value::Null);
            }
        }
    }
}

/// Device identity for an automation-target op in `opSummary`, from the
/// disclosure captured at proposal creation.
fn insert_target_disclosure(
    map: &mut Map<String, Value>,
    target: &AutomationTarget,
    disclosures: &mut Vec<&OpTargetDisclosure>,
) {
    let disclosure = take_disclosure(disclosures, target, None);
    insert_disclosure_fields(
        map,
        target,
        disclosure.and_then(|d| d.device_id),
        disclosure.and_then(|d| d.param_name.as_deref()),
        disclosure,
        None,
    );
}

/// The same disclosure for one conflicting `SetParam` in merge-conflict
/// detail. The ops reaching merge are rebased onto the current device
/// chain, so the device/param identity resolves against the current
/// project at the rebased slot; the clamp disclosure comes from the
/// creation-time capture, matched on track/lane/param index and values
/// (the slot may have moved under rebase, the identity may not).
pub fn insert_conflict_disclosure(
    map: &mut Map<String, Value>,
    current: &YebanProjectV1,
    target: &AutomationTarget,
    old_value: f32,
    new_value: f32,
    disclosures: &[OpTargetDisclosure],
) {
    let disclosure = disclosures.iter().find(|disclosure| {
        disclosure.old_value == Some(old_value)
            && disclosure.new_value == Some(new_value)
            && disclosure.target.track_id() == target.track_id()
            && automation_target_lane_name(disclosure.target)
                == automation_target_lane_name(*target)
            && match (disclosure.target, *target) {
                (
                    AutomationTarget::DeviceParam {
                        param_index: captured,
                        ..
                    },
                    AutomationTarget::DeviceParam {
                        param_index: current_index,
                        ..
                    },
                ) => captured == current_index,
                _ => true,
            }
    });
    let (device_id, param_name) = match target {
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => current
            .tracks
            .get(track_id)
            .and_then(|track| track.devices.get(*slot_index))
            .map(|device| {
                (
                    Some(device.id),
                    device
                        .params
                        .get(*param_index)
                        .map(|param| param.name.clone()),
                )
            })
            .unwrap_or_else(|| {
                (
                    disclosure.and_then(|d| d.device_id),
                    disclosure.and_then(|d| d.param_name.clone()),
                )
            }),
        _ => (None, None),
    };
    if let AutomationTarget::DeviceParam {
        slot_index,
        param_index,
        ..
    } = target
    {
        insert_value(map, "slotIndex", *slot_index);
        insert_value(map, "paramIndex", *param_index);
    }
    insert_disclosure_fields(
        map,
        target,
        device_id,
        param_name.as_deref(),
        disclosure,
        Some(new_value),
    );
}

/// Capture the review disclosure for every automation-target op in a
/// proposal being created against `project` (ISS-MYBT4OQ7-AE2871).
/// Device identity resolves against the device chains as the ops
/// themselves reshape them (insert/remove/move/set-params in the same
/// batch included), without cloning the project. `param_echoes` is the
/// creation receipt's `resolvedParams` echo values: a clamped delta's
/// requested value exists only there, so it is folded into the matching
/// disclosure before the echo is gone. No target op, no capture work.
#[must_use]
pub fn capture_target_disclosures(
    project: &YebanProjectV1,
    ops: &[Op],
    param_echoes: &[Value],
) -> Vec<OpTargetDisclosure> {
    fn has_target_op(ops: &[Op]) -> bool {
        ops.iter().any(|op| match op {
            Op::Batch { ops, .. } => has_target_op(ops),
            Op::SetParam { .. }
            | Op::SetAutomationPoint { .. }
            | Op::RemoveAutomationPoint { .. }
            | Op::SetAutomationLane { .. }
            | Op::RemoveAutomationLane { .. }
            | Op::SetModRoute { .. }
            | Op::RemoveModRoute { .. } => true,
            _ => false,
        })
    }
    if !has_target_op(ops) {
        return Vec::new();
    }
    // track -> [(device id, param names)] as the batch reshapes chains.
    type Chains = BTreeMap<EntityId, Vec<(EntityId, Vec<String>)>>;
    fn device_chain(track: &yeban_model::TrackV3) -> Vec<(EntityId, Vec<String>)> {
        track
            .devices
            .iter()
            .map(|device| {
                (
                    device.id,
                    device
                        .params
                        .iter()
                        .map(|param| param.name.clone())
                        .collect(),
                )
            })
            .collect()
    }
    fn record(
        chains: &Chains,
        out: &mut Vec<OpTargetDisclosure>,
        target: AutomationTarget,
        values: Option<(f32, f32)>,
    ) {
        let (device_id, param_name) = match target {
            AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } => chains
                .get(&track_id)
                .and_then(|chain| chain.get(slot_index))
                .map(|(device_id, names)| (Some(*device_id), names.get(param_index).cloned()))
                .unwrap_or((None, None)),
            _ => (None, None),
        };
        out.push(OpTargetDisclosure {
            target,
            device_id,
            param_name,
            old_value: values.map(|(old, _)| old),
            new_value: values.map(|(_, new)| new),
            clamped_requested_value: None,
        });
    }
    fn walk(ops: &[Op], chains: &mut Chains, out: &mut Vec<OpTargetDisclosure>) {
        for op in ops {
            match op {
                Op::Batch { ops, .. } => walk(ops, chains, out),
                Op::AddTrack { track, .. } => {
                    chains.insert(track.id, device_chain(track));
                }
                Op::RemoveTrack { track_id, .. } => {
                    chains.remove(track_id);
                }
                Op::InsertDevice {
                    track_id,
                    slot_index,
                    device,
                } => {
                    let chain = chains.entry(*track_id).or_default();
                    let slot = (*slot_index).min(chain.len());
                    chain.insert(
                        slot,
                        (
                            device.id,
                            device
                                .params
                                .iter()
                                .map(|param| param.name.clone())
                                .collect(),
                        ),
                    );
                }
                Op::RemoveDevice {
                    track_id,
                    slot_index,
                    ..
                } => {
                    if let Some(chain) = chains.get_mut(track_id)
                        && *slot_index < chain.len()
                    {
                        chain.remove(*slot_index);
                    }
                }
                Op::MoveDevice {
                    track_id,
                    from_slot,
                    to_slot,
                } => {
                    if let Some(chain) = chains.get_mut(track_id)
                        && *from_slot < chain.len()
                    {
                        let device = chain.remove(*from_slot);
                        let slot = (*to_slot).min(chain.len());
                        chain.insert(slot, device);
                    }
                }
                Op::SetDeviceParams {
                    track_id,
                    slot_index,
                    device_id,
                    new_params,
                    ..
                } => {
                    if let Some(entry) = chains
                        .get_mut(track_id)
                        .and_then(|chain| chain.get_mut(*slot_index))
                    {
                        *entry = (
                            *device_id,
                            new_params.iter().map(|param| param.name.clone()).collect(),
                        );
                    }
                }
                Op::SetParam {
                    target,
                    old_val,
                    new_val,
                } => record(chains, out, *target, Some((*old_val, *new_val))),
                Op::SetAutomationPoint { target, .. }
                | Op::RemoveAutomationPoint { target, .. }
                | Op::SetAutomationLane { target, .. }
                | Op::RemoveAutomationLane { target, .. } => {
                    record(chains, out, *target, None);
                }
                Op::SetModRoute { new_route, .. } => {
                    record(chains, out, new_route.target, None);
                }
                Op::RemoveModRoute { old_route, .. } => {
                    record(chains, out, old_route.target, None);
                }
                _ => {}
            }
        }
    }
    let mut chains: Chains = project
        .tracks
        .iter()
        .map(|(track_id, track)| (*track_id, device_chain(track)))
        .collect();
    let mut disclosures = Vec::new();
    walk(ops, &mut chains, &mut disclosures);
    // Fold each clamped echo's requested value into its disclosure;
    // echoes are consumed in order so repeated steps stay distinct.
    let mut echoes: Vec<&Value> = param_echoes
        .iter()
        .filter(|echo| echo["clamped"] == Value::Bool(true))
        .collect();
    for disclosure in &mut disclosures {
        let (Some(old), Some(new)) = (disclosure.old_value, disclosure.new_value) else {
            continue;
        };
        let position = echoes.iter().position(|echo| {
            echo["lane"].as_str() == Some(automation_target_lane_name(disclosure.target))
                && echo["trackId"].as_str()
                    == Some(disclosure.target.track_id().to_canonical_string().as_str())
                && echo["previousValue"].as_f64() == Some(f64::from(old))
                && echo["appliedValue"].as_f64() == Some(f64::from(new))
                && match disclosure.target {
                    AutomationTarget::DeviceParam {
                        slot_index,
                        param_index,
                        ..
                    } => {
                        echo["slotIndex"].as_u64() == Some(slot_index as u64)
                            && echo["paramIndex"].as_u64() == Some(param_index as u64)
                            && disclosure.device_id.is_none_or(|device_id| {
                                echo["deviceId"].as_str()
                                    == Some(device_id.to_canonical_string().as_str())
                            })
                    }
                    _ => true,
                }
        });
        if let Some(position) = position {
            let echo = echoes.remove(position);
            disclosure.clamped_requested_value =
                echo["requestedValue"].as_f64().map(|value| value as f32);
        }
    }
    disclosures
}

fn insert_slide(map: &mut Map<String, Value>, key: &str, slide: Option<&yeban_model::SlideConfig>) {
    match slide {
        Some(slide) => {
            let mut entry = Map::new();
            insert_value(&mut entry, "durationTicks", slide.duration_ticks);
            insert_value(&mut entry, "targetPitch", slide.target_pitch);
            map.insert(key.to_owned(), Value::Object(entry));
        }
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

fn insert_plugin_binding(
    map: &mut Map<String, Value>,
    key: &str,
    binding: Option<&yeban_model::PluginBinding>,
) {
    match binding {
        Some(binding) => {
            let mut entry = Map::new();
            insert_bounded_text(&mut entry, "path", &binding.path);
            insert_opt_text(&mut entry, "class", binding.class.as_deref());
            insert_value(&mut entry, "stateBytes", binding.state.len());
            map.insert(key.to_owned(), Value::Object(entry));
        }
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

fn insert_loop_config(map: &mut Map<String, Value>, key: &str, config: &yeban_model::LoopConfig) {
    let mut entry = Map::new();
    insert_value(&mut entry, "enabled", config.enabled);
    insert_value(&mut entry, "startTick", config.start_tick);
    insert_value(&mut entry, "endTick", config.end_tick);
    map.insert(key.to_owned(), Value::Object(entry));
}

fn insert_params(map: &mut Map<String, Value>, params: &[yeban_model::ParameterValue]) {
    insert_value(map, "paramCount", params.len());
    if params.len() > MAX_SUMMARY_LIST {
        insert_value(map, "paramsTruncated", true);
    }
    map.insert(
        "params".to_owned(),
        Value::Array(
            params
                .iter()
                .take(MAX_SUMMARY_LIST)
                .map(|param| {
                    let mut entry = Map::new();
                    insert_bounded_text(&mut entry, "name", &param.name);
                    insert_value(&mut entry, "value", param.value);
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
}

fn insert_time_signature(
    map: &mut Map<String, Value>,
    key: &str,
    signature: &yeban_model::TimeSignature,
) {
    let mut entry = Map::new();
    insert_value(&mut entry, "numerator", signature.numerator);
    insert_value(&mut entry, "denominator", signature.denominator);
    map.insert(key.to_owned(), Value::Object(entry));
}

fn insert_opt_time_signature(
    map: &mut Map<String, Value>,
    key: &str,
    signature: Option<&yeban_model::TimeSignature>,
) {
    match signature {
        Some(signature) => insert_time_signature(map, key, signature),
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

fn insert_key_signature(
    map: &mut Map<String, Value>,
    key: &str,
    signature: Option<&yeban_model::KeySignature>,
) {
    match signature {
        Some(signature) => {
            let mut entry = Map::new();
            insert_value(&mut entry, "sharpsFlats", signature.sharps_flats);
            insert_value(&mut entry, "isMinor", signature.is_minor);
            map.insert(key.to_owned(), Value::Object(entry));
        }
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

fn insert_sampler(
    map: &mut Map<String, Value>,
    key: &str,
    sampler: Option<&yeban_model::SamplerBinding>,
) {
    match sampler {
        Some(sampler) => {
            let mut entry = Map::new();
            insert_bounded_text(&mut entry, "path", &sampler.path);
            insert_opt_value(
                &mut entry,
                "noteOctaveOverride",
                sampler.note_octave_override,
            );
            map.insert(key.to_owned(), Value::Object(entry));
        }
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

fn insert_track_preset(
    map: &mut Map<String, Value>,
    key: &str,
    preset: Option<&yeban_model::TrackPresetState>,
) {
    match preset {
        Some(preset) => {
            let mut entry = Map::new();
            insert_opt_text(&mut entry, "presetId", preset.preset_id.as_deref());
            insert_value(&mut entry, "bypassed", preset.bypassed);
            insert_value(&mut entry, "autoLoad", preset.auto_load);
            map.insert(key.to_owned(), Value::Object(entry));
        }
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

fn insert_input_routing<T: serde::Serialize>(
    map: &mut Map<String, Value>,
    key: &str,
    routing: Option<&T>,
) {
    match routing {
        Some(routing) => insert_serialized(map, key, routing),
        None => {
            map.insert(key.to_owned(), Value::Null);
        }
    }
}

/// Insert summary text bounded to a compact preview length, flagging
/// truncation as `<key>Truncated` so a shortened value is never silent.
const MAX_SUMMARY_TEXT_CHARS: usize = 80;

fn bounded_summary_text(text: &str) -> String {
    text.chars().take(MAX_SUMMARY_TEXT_CHARS).collect()
}

fn insert_bounded_text(map: &mut Map<String, Value>, key: &str, text: &str) {
    let bounded = bounded_summary_text(text);
    if bounded.chars().count() < text.chars().count() {
        map.insert(format!("{key}Truncated"), Value::Bool(true));
    }
    map.insert(key.to_owned(), Value::from(bounded));
}

/// 自动化目标的泳道名（与 `yeban_edit_automation` 词表同字；提案摘要与
/// 合并冲突点名共用，ISS-MY7TXBMP-4D376C）。
pub(super) fn automation_target_lane_name(target: AutomationTarget) -> &'static str {
    match target {
        AutomationTarget::TrackVolume { .. } => "TrackVolume",
        AutomationTarget::TrackPan { .. } => "TrackPan",
        AutomationTarget::SendGain { .. } => "SendGain",
        AutomationTarget::DeviceParam { .. } => "DeviceParam",
        AutomationTarget::Macro { .. } => "Macro",
        AutomationTarget::MidiCc { .. } => "MidiCc",
    }
}

/// 提案里承载的 op 载荷（预览与提交共用同一份形状）。
#[must_use]
pub fn draft_ops_value(draft: &ProposalDraft) -> Value {
    ops_to_value(&draft.ops)
}

/// 提案的**只读投影响应**——界面（`crates/yeban-app/ui/dialogs/musical_pr_drawer.slint`）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalRow {
    /// 提案身份的规范文本（`EntityId::to_canonical_string`）。
    pub id: String,
    /// 提案类别（`section` / `notes` / `macro` —— [`Proposal::kind`] 原文）。
    pub kind: &'static str,
    /// 一句话标题（[`Proposal::title`] 原文, ⛔ 不是界面拼的第二份文案）。
    pub title: String,
    /// 生命周期状态的规范文本（[`ProposalStatus::as_str`]）。
    pub status: &'static str,
    /// 本提案携带的 op 条数（[`Proposal::ops`] 的长度）。
    pub op_count: usize,
}

impl ProposalRow {
    /// 从一条提案记录投影（**唯一**的投影实现）。
    #[must_use]
    pub fn new(record: &Proposal) -> Self {
        Self {
            id: record.id.to_canonical_string(),
            kind: record.kind,
            title: record.title.clone(),
            status: record.status.as_str(),
            op_count: record.ops.len(),
        }
    }
}

/// 提案类别的全部规范值（恢复时的校验表；与 `yeban_list_proposals`
pub const PROPOSAL_KINDS: [&str; 10] = [
    kinds::SECTION,
    kinds::NOTES,
    kinds::MACRO,
    kinds::PLUGIN,
    kinds::PRESET,
    kinds::MOVE_TRACK,
    kinds::GENERATE_DRUM_PATTERN,
    kinds::OTCP_CORRECT,
    kinds::FREEZE,
    kinds::BEAT_IMPORT,
];

/// 提案类别的**规范字面量**。生产者（`propose_draft*` / [`ProposalDraft`]）
pub mod kinds {
    /// 章节骨架提案（`yeban_propose_section`）。
    pub const SECTION: &str = "section";
    /// 音符编辑提案（`yeban_edit_notes`、`yeban_align_phase` 等）。
    pub const NOTES: &str = "notes";
    /// 宏调整提案（`yeban_set_macro`）。
    pub const MACRO: &str = "macro";
    /// 插件装载提案（`yeban_load_plugin`）。
    pub const PLUGIN: &str = "plugin";
    /// 预置装载 / 旁通提案（`yeban_apply_preset`、`yeban_preset_bypass`）。
    pub const PRESET: &str = "preset";
    /// 移轨提案（`yeban_move_track`）。
    pub const MOVE_TRACK: &str = "move_track";
    /// 鼓型生成提案（`yeban_generate_drum_pattern`）。
    pub const GENERATE_DRUM_PATTERN: &str = "generate_drum_pattern";
    /// OTCP 音高校正提案。
    pub const OTCP_CORRECT: &str = "otcp-correct";
    /// 轨道冻结 / 解冻提案（`yeban_freeze_track` / `yeban_unfreeze_track`）。
    pub const FREEZE: &str = "freeze";
    /// beat 文件导入速度图提案（`yeban_import_beats`）。
    pub const BEAT_IMPORT: &str = "beat_import";
}

/// 把一段文本折回规范字面量；不在 [`PROPOSAL_KINDS`] 里 ⇒ `None`。
#[must_use]
pub fn canonical_kind(kind: &str) -> Option<&'static str> {
    PROPOSAL_KINDS.iter().copied().find(|known| *known == kind)
}

/// 容器提案段的模式版本。读到不认识的版本 ⇒ 响亮拒绝打开，
pub const PROPOSALS_SEGMENT_VERSION: u32 = 1;

/// 一条提案的落盘形状（[`Proposal`] 的持久化镜像；`status` = `open` 时
/// 存于 `proposals` 数组，`merged` / `rejected` 时存于 `archived` 数组）。
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedProposal {
    /// 提案身份。
    id: EntityId,
    /// 隔离分支名。
    branch: String,
    /// 提案类别（规范值见 [`PROPOSAL_KINDS`]）。
    kind: String,
    /// 标题。
    title: String,
    /// 批次描述。
    description: String,
    /// 生命周期状态（`proposals` 数组恒为 `open`；`archived` 数组恒为
    /// `merged` / `rejected`；恢复时非法状态响亮拒绝）。
    status: String,
    /// 基于的主分支头。
    base_commit: EntityId,
    /// 创建时的撤销游标步数（旧段无此键时读作 0）。
    #[serde(default)]
    base_undone: usize,
    /// 提案分支上的提交。
    head_commit: EntityId,
    /// 捕获的操作日志（与内存记录同一份 `StampedOp` 序列化口径；磁盘紧凑共享编码）。
    #[serde(with = "yeban_model::ops::compact_ops")]
    ops: Vec<StampedOp>,
    /// 创建时间（Unix 毫秒）。
    created_at: u64,
    /// 单调创建序号（旧段无此键时读作 0）。
    #[serde(default)]
    created_seq: u64,
    /// 创建时各轨设备链身份序（旧段无此键时读作空表）。
    #[serde(default)]
    base_device_chains: Vec<(EntityId, Vec<EntityId>)>,
    /// 创建时路由边快照（旧段无此键时读作空表）。
    #[serde(default)]
    base_routing_edges: Vec<(EntityId, RoutingEdge)>,
    /// 创建时各 MIDI 片段音符身份集（旧段无此键时读作空表）。
    #[serde(default)]
    base_clip_note_ids: Vec<(EntityId, Vec<EntityId>)>,
    /// 创建时展开型整片段变换针对的片段集合（旧段无此键时读作空集）。
    #[serde(default)]
    base_transform_clip_ids: Vec<EntityId>,
    /// 创建时自动化目标 op 的审阅披露（旧段无此键时读作空表）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    target_disclosures: Vec<OpTargetDisclosure>,
}

/// 一条已决议（合并/拒绝）提案的归档落盘形状。
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedArchivedProposal {
    /// 与未合并提案共用的持久化镜像（`status` 为 `merged` / `rejected`）。
    #[serde(flatten)]
    record: PersistedProposal,
    /// 主分支上的合并提交（仅 merged）。
    #[serde(default)]
    merge_commit: Option<EntityId>,
    /// 决议时间（Unix 毫秒）。
    resolved_at: Option<u64>,
    /// 决议说明（合并提交信息或拒绝原因）。
    resolution: Option<String>,
}

/// 提案段信封：`{version, proposals, archived}`。
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedProposals {
    /// 模式版本（[`PROPOSALS_SEGMENT_VERSION`]）。
    version: u32,
    /// 未合并提案（创建序，见 [`creation_order`]）。
    proposals: Vec<PersistedProposal>,
    /// 已合并/已拒绝归档记录（创建序；旧段缺此键时为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archived: Vec<PersistedArchivedProposal>,
}

fn persisted_proposal(record: &Proposal) -> PersistedProposal {
    PersistedProposal {
        id: record.id,
        branch: record.branch.clone(),
        kind: record.kind.to_owned(),
        title: record.title.clone(),
        description: record.description.clone(),
        status: record.status.as_str().to_owned(),
        base_commit: record.base_commit,
        base_undone: record.base_undone,
        head_commit: record.head_commit,
        ops: record.ops.clone(),
        created_at: record.created_at,
        created_seq: record.created_seq,
        base_device_chains: record
            .base_device_chains
            .iter()
            .map(|(track_id, chain)| (*track_id, chain.clone()))
            .collect(),
        base_routing_edges: record
            .base_routing_edges
            .iter()
            .map(|(edge_id, edge)| (*edge_id, *edge))
            .collect(),
        base_clip_note_ids: record
            .base_clip_note_ids
            .iter()
            .map(|(clip_id, ids)| (*clip_id, ids.clone()))
            .collect(),
        base_transform_clip_ids: record.base_transform_clip_ids.iter().copied().collect(),
        target_disclosures: record.target_disclosures.clone(),
    }
}

/// 把当前提案集（未合并 + 已合并/已拒绝归档）序列化成容器提案段
/// （`proposals.json`）的字节。全空 ⇒ `None`（容器不写空提案段）。
pub fn proposals_segment(
    proposals: &BTreeMap<EntityId, Proposal>,
) -> Result<Option<Vec<u8>>, serde_json::Error> {
    let mut open_records: Vec<&Proposal> = proposals
        .values()
        .filter(|record| record.status == ProposalStatus::Open)
        .collect();
    open_records.sort_by(|left, right| creation_order(left, right));
    let mut archived_records: Vec<&Proposal> = proposals
        .values()
        .filter(|record| record.status != ProposalStatus::Open)
        .collect();
    archived_records.sort_by(|left, right| creation_order(left, right));
    let open: Vec<PersistedProposal> = open_records.into_iter().map(persisted_proposal).collect();
    let archived: Vec<PersistedArchivedProposal> = archived_records
        .into_iter()
        .map(|record| PersistedArchivedProposal {
            record: persisted_proposal(record),
            merge_commit: record.merge_commit,
            resolved_at: record.resolved_at,
            resolution: record.resolution.clone(),
        })
        .collect();
    if open.is_empty() && archived.is_empty() {
        return Ok(None);
    }
    let envelope = PersistedProposals {
        version: PROPOSALS_SEGMENT_VERSION,
        proposals: open,
        archived,
    };
    serde_json::to_vec(&envelope).map(Some)
}

/// [`restore_proposals`] 的失败分类（文案与原 String 错误逐字一致）。
#[derive(Debug, thiserror::Error)]
pub enum RestoreProposalsError {
    /// 提案段字节不是合法 JSON。
    #[error("`proposals.json` 不是合法的提案段 JSON: {0}")]
    InvalidJson(#[source] serde_json::Error),
    /// 提案段模式版本不被识别。
    #[error("`proposals.json` 的版本 {found} 不被识别（期望 {expected}），拒绝猜测性恢复")]
    UnknownVersion {
        /// 段里写明的版本。
        found: u32,
        /// 本构建识别的版本。
        expected: u32,
    },
    /// 段里混入非未合并状态的提案记录。
    #[error(
        "`proposals.json` 里出现了非未合并状态的提案记录（{id}: status={status}），与段的口径不符"
    )]
    NonOpenStatus {
        /// 提案身份。
        id: EntityId,
        /// 记录里写明的状态字符串。
        status: String,
    },
    /// 归档数组里出现未合并状态。
    #[error("`proposals.json` 的归档记录出现未合并状态（{id}: status={status}），与段的口径不符")]
    OpenInArchive {
        /// 提案身份。
        id: EntityId,
        /// 记录里写明的状态字符串。
        status: String,
    },
    /// 归档记录缺少决议必要字段。
    #[error("`proposals.json` 的归档提案记录 {id} 缺少必要字段 `{field}`，拒绝猜测性恢复")]
    MissingArchiveField {
        /// 提案身份。
        id: EntityId,
        /// 缺失字段名。
        field: &'static str,
    },
    /// 段里有不认识的提案类别。
    #[error("`proposals.json` 里有不认识的提案类别 `{kind}`（规范值: {canonical}）")]
    UnknownKind {
        /// 记录里写明的类别。
        kind: String,
        /// 规范类别清单（` / ` 连接）。
        canonical: String,
    },
    /// 段里提案身份重复。
    #[error("`proposals.json` 里提案身份重复: {id}")]
    DuplicateId {
        /// 重复的提案身份。
        id: EntityId,
    },
}

/// 从容器提案段字节恢复提案集（未合并 + 已合并/已拒绝归档；打开工程的落点）。
pub fn restore_proposals(
    bytes: &[u8],
) -> Result<BTreeMap<EntityId, Proposal>, RestoreProposalsError> {
    let parsed: PersistedProposals =
        serde_json::from_slice(bytes).map_err(RestoreProposalsError::InvalidJson)?;
    if parsed.version != PROPOSALS_SEGMENT_VERSION {
        return Err(RestoreProposalsError::UnknownVersion {
            found: parsed.version,
            expected: PROPOSALS_SEGMENT_VERSION,
        });
    }
    let mut restored = BTreeMap::new();
    for record in parsed.proposals {
        if record.status != ProposalStatus::Open.as_str() {
            return Err(RestoreProposalsError::NonOpenStatus {
                id: record.id,
                status: record.status,
            });
        }
        let kind: &'static str =
            canonical_kind(&record.kind).ok_or_else(|| RestoreProposalsError::UnknownKind {
                kind: record.kind.clone(),
                canonical: PROPOSAL_KINDS.join(" / "),
            })?;
        let proposal = Proposal {
            id: record.id,
            branch: record.branch,
            kind,
            title: record.title,
            description: record.description,
            status: ProposalStatus::Open,
            base_commit: record.base_commit,
            base_undone: record.base_undone,
            head_commit: record.head_commit,
            merge_commit: None,
            ops: record.ops,
            created_at: record.created_at,
            created_seq: record.created_seq,
            resolved_at: None,
            resolution: None,
            base_device_chains: record.base_device_chains.into_iter().collect(),
            base_routing_edges: record.base_routing_edges.into_iter().collect(),
            base_clip_note_ids: record.base_clip_note_ids.into_iter().collect(),
            base_transform_clip_ids: record.base_transform_clip_ids.into_iter().collect(),
            target_disclosures: record.target_disclosures,
        };
        if restored.insert(proposal.id, proposal).is_some() {
            return Err(RestoreProposalsError::DuplicateId { id: record.id });
        }
    }
    for archived in parsed.archived {
        let record = archived.record;
        let status = match record.status.as_str() {
            "merged" => ProposalStatus::Merged,
            "rejected" => ProposalStatus::Rejected,
            _ => {
                return Err(RestoreProposalsError::OpenInArchive {
                    id: record.id,
                    status: record.status,
                });
            }
        };
        if status == ProposalStatus::Merged && archived.merge_commit.is_none() {
            return Err(RestoreProposalsError::MissingArchiveField {
                id: record.id,
                field: "merge_commit",
            });
        }
        if archived.resolved_at.is_none() {
            return Err(RestoreProposalsError::MissingArchiveField {
                id: record.id,
                field: "resolved_at",
            });
        }
        if archived.resolution.is_none() {
            return Err(RestoreProposalsError::MissingArchiveField {
                id: record.id,
                field: "resolution",
            });
        }
        let kind: &'static str =
            canonical_kind(&record.kind).ok_or_else(|| RestoreProposalsError::UnknownKind {
                kind: record.kind.clone(),
                canonical: PROPOSAL_KINDS.join(" / "),
            })?;
        let proposal = Proposal {
            id: record.id,
            branch: record.branch,
            kind,
            title: record.title,
            description: record.description,
            status,
            base_commit: record.base_commit,
            base_undone: record.base_undone,
            head_commit: record.head_commit,
            merge_commit: archived.merge_commit,
            ops: record.ops,
            created_at: record.created_at,
            created_seq: record.created_seq,
            resolved_at: archived.resolved_at,
            resolution: archived.resolution,
            base_device_chains: record.base_device_chains.into_iter().collect(),
            base_routing_edges: record.base_routing_edges.into_iter().collect(),
            base_clip_note_ids: record.base_clip_note_ids.into_iter().collect(),
            base_transform_clip_ids: record.base_transform_clip_ids.into_iter().collect(),
            target_disclosures: record.target_disclosures,
        };
        if restored.insert(proposal.id, proposal).is_some() {
            return Err(RestoreProposalsError::DuplicateId { id: record.id });
        }
    }
    Ok(restored)
}

#[cfg(test)]
mod op_summary_tests {
    use serde_json::json;
    use yeban_model::Op;

    use super::Proposal;

    #[test]
    fn tempo_point_summary_discloses_tick_values_and_action() {
        let cases = [
            (
                Op::SetTempoPoint {
                    tick: 1920,
                    old_bpm: None,
                    new_bpm: Some(60.0),
                },
                json!({"op": "SetTempoPoint", "action": "add", "tick": 1920, "oldBpm": null, "bpm": 60.0}),
            ),
            (
                Op::SetTempoPoint {
                    tick: 1920,
                    old_bpm: Some(60.0),
                    new_bpm: Some(75.0),
                },
                json!({"op": "SetTempoPoint", "action": "modify", "tick": 1920, "oldBpm": 60.0, "bpm": 75.0}),
            ),
            (
                Op::SetTempoPoint {
                    tick: 2880,
                    old_bpm: Some(30.0),
                    new_bpm: None,
                },
                json!({"op": "SetTempoPoint", "action": "delete", "tick": 2880, "oldBpm": 30.0, "bpm": null}),
            ),
        ];
        for (op, expected) in cases {
            assert_eq!(Proposal::summarize_op(&op, &mut Vec::new()), expected);
        }
    }
}

#[cfg(test)]
mod restore_error_tests {
    use std::error::Error as _;

    use super::{RestoreProposalsError, restore_proposals};

    #[test]
    fn restore_proposals_error_text_is_pinned() {
        let invalid = restore_proposals(b"{").unwrap_err();
        assert!(matches!(invalid, RestoreProposalsError::InvalidJson(_)));
        assert!(
            invalid
                .to_string()
                .starts_with("`proposals.json` 不是合法的提案段 JSON: ")
        );
        assert!(invalid.source().is_some());
        let version = restore_proposals(br#"{"version":99,"proposals":[]}"#).unwrap_err();
        assert_eq!(
            version.to_string(),
            "`proposals.json` 的版本 99 不被识别（期望 1），拒绝猜测性恢复"
        );
        assert!(version.source().is_none());
    }
}
