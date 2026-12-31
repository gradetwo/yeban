//! 提案（Musical PR）的领域表示与**可追溯记录** [MCP-TOOL-005/006/007/009/010]。

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use yeban_model::{AutomationTarget, EntityId, Op, StampedOp, YebanProjectV1};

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
        map.insert("title".to_owned(), Value::from(self.title.clone()));
        map.insert(
            "description".to_owned(),
            Value::from(self.description.clone()),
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
        // Deduplicate opKinds (unique kinds in first-seen order) to avoid inflating large note batches.
        let mut unique_kinds: Vec<&'static str> = Vec::new();
        for stamped in &self.ops {
            let name = stamped.op.name();
            if !unique_kinds.contains(&name) {
                unique_kinds.push(name);
            }
        }
        map.insert(
            "opKinds".to_owned(),
            Value::Array(unique_kinds.into_iter().map(Value::from).collect()),
        );
        const MAX_OP_SUMMARY: usize = 16;
        if self.ops.len() > MAX_OP_SUMMARY {
            map.insert("opSummaryTruncated".to_owned(), Value::Bool(true));
        }
        map.insert(
            "opSummary".to_owned(),
            Value::Array(
                self.ops
                    .iter()
                    .take(MAX_OP_SUMMARY)
                    .map(|stamped| Self::summarize_op(&stamped.op))
                    .collect(),
            ),
        );
        insert_removed_routing_edges(&mut map, self.ops.iter().map(|stamped| &stamped.op));
        Value::Object(map)
    }

    /// Direct compact op summary without full `serde_json::to_value(op)` serialization.
    fn summarize_op(op: &Op) -> Value {
        let mut map = Map::new();
        map.insert("op".to_owned(), Value::from(op.name()));
        match op {
            Op::AddNote {
                track_id,
                clip_id,
                note,
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert(
                    "clip_id".to_owned(),
                    Value::from(clip_id.to_canonical_string()),
                );
                map.insert(
                    "note_id".to_owned(),
                    Value::from(note.id.to_canonical_string()),
                );
            }
            Op::DeleteNote {
                clip_id, note_id, ..
            } => {
                map.insert(
                    "clip_id".to_owned(),
                    Value::from(clip_id.to_canonical_string()),
                );
                map.insert(
                    "note_id".to_owned(),
                    Value::from(note_id.to_canonical_string()),
                );
            }
            Op::SetNoteTiming {
                clip_id, note_id, ..
            }
            | Op::SetNoteExpression {
                clip_id, note_id, ..
            } => {
                map.insert(
                    "clip_id".to_owned(),
                    Value::from(clip_id.to_canonical_string()),
                );
                map.insert(
                    "note_id".to_owned(),
                    Value::from(note_id.to_canonical_string()),
                );
            }
            Op::AddClip { clip } => {
                map.insert(
                    "clip_id".to_owned(),
                    Value::from(clip.id.to_canonical_string()),
                );
                map.insert(
                    "note_count".to_owned(),
                    Value::from(clip.content.notes().map_or(0, |notes| notes.len())),
                );
            }
            Op::AddClipPlacement {
                track_id,
                placement,
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert(
                    "clip_id".to_owned(),
                    Value::from(placement.clip_id.to_canonical_string()),
                );
                map.insert(
                    "placement_id".to_owned(),
                    Value::from(placement.id.to_canonical_string()),
                );
            }
            Op::RemoveClipPlacement {
                track_id,
                placement_id,
                ..
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert(
                    "placement_id".to_owned(),
                    Value::from(placement_id.to_canonical_string()),
                );
            }
            Op::AddTrack { track, .. } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track.id.to_canonical_string()),
                );
            }
            Op::RemoveTrack { track_id, .. }
            | Op::SetTrackName { track_id, .. }
            | Op::SetTrackSolo { track_id, .. } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
            }
            Op::SetTrackMute {
                track_id,
                old_mute,
                new_mute,
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert("oldMute".to_owned(), Value::from(*old_mute));
                map.insert("newMute".to_owned(), Value::from(*new_mute));
            }
            Op::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                new_muted,
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert(
                    "placement_id".to_owned(),
                    Value::from(placement_id.to_canonical_string()),
                );
                map.insert("oldMuted".to_owned(), Value::from(*old_muted));
                map.insert("newMuted".to_owned(), Value::from(*new_muted));
            }
            Op::SetSection {
                section_id,
                old_section,
                new_section,
            } => {
                map.insert(
                    "section_id".to_owned(),
                    Value::from(section_id.to_canonical_string()),
                );
                map.insert("created".to_owned(), Value::from(old_section.is_none()));
                insert_bounded_text(&mut map, "name", &new_section.name);
                map.insert("startTick".to_owned(), Value::from(new_section.start_tick));
                map.insert("endTick".to_owned(), Value::from(new_section.end_tick));
                if let Some(old) = old_section {
                    insert_bounded_text(&mut map, "oldName", &old.name);
                    map.insert("oldStartTick".to_owned(), Value::from(old.start_tick));
                    map.insert("oldEndTick".to_owned(), Value::from(old.end_tick));
                }
            }
            Op::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => {
                map.insert(
                    "scene_id".to_owned(),
                    Value::from(scene_id.to_canonical_string()),
                );
                map.insert("created".to_owned(), Value::from(old_scene.is_none()));
                insert_bounded_text(&mut map, "name", &new_scene.name);
                map.insert(
                    "tempo".to_owned(),
                    new_scene.tempo.map_or(Value::Null, Value::from),
                );
                if let Some(old) = old_scene {
                    insert_bounded_text(&mut map, "oldName", &old.name);
                    map.insert(
                        "oldTempo".to_owned(),
                        old.tempo.map_or(Value::Null, Value::from),
                    );
                }
            }
            Op::SetLyrics {
                old_lines,
                new_lines,
                ..
            } => {
                const MAX_SUMMARY_LYRIC_LINES: usize = 8;
                map.insert("lineCount".to_owned(), Value::from(new_lines.len()));
                map.insert("oldLineCount".to_owned(), Value::from(old_lines.len()));
                if new_lines.len() > MAX_SUMMARY_LYRIC_LINES {
                    map.insert("linesTruncated".to_owned(), Value::Bool(true));
                }
                map.insert(
                    "lines".to_owned(),
                    Value::Array(
                        new_lines
                            .iter()
                            .take(MAX_SUMMARY_LYRIC_LINES)
                            .map(|line| {
                                let mut entry = Map::new();
                                entry.insert("startTick".to_owned(), Value::from(line.start_tick));
                                insert_bounded_text(&mut entry, "text", &line.text);
                                Value::Object(entry)
                            })
                            .collect(),
                    ),
                );
            }
            Op::InsertDevice {
                track_id, device, ..
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert(
                    "device_id".to_owned(),
                    Value::from(device.id.to_canonical_string()),
                );
            }
            Op::SetAutomationPoint {
                target, new_point, ..
            } => {
                map.insert("tick".to_owned(), Value::from(new_point.tick));
                map.insert("value".to_owned(), Value::from(new_point.value));
                let _ = target;
            }
            Op::SetTempo { new_bpm, .. } => {
                map.insert("bpm".to_owned(), Value::from(*new_bpm));
            }
            Op::DisconnectRouting { previous_edge, .. } => {
                // T-FIX-2020975: a destructive disconnect must name the
                // removed edge in opSummary, not a bare op name.
                for (key, value) in removed_routing_edge_fields(previous_edge) {
                    map.insert(key.to_owned(), value);
                }
            }
            Op::SetParam {
                target,
                old_val,
                new_val,
            } => {
                map.insert(
                    "track_id".to_owned(),
                    Value::from(target.track_id().to_canonical_string()),
                );
                map.insert(
                    "lane".to_owned(),
                    Value::from(automation_target_lane_name(*target)),
                );
                map.insert("oldValue".to_owned(), Value::from(*old_val));
                map.insert("newValue".to_owned(), Value::from(*new_val));
            }
            _ => {}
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

/// Insert summary text bounded to a compact preview length, flagging
/// truncation as `<key>Truncated` so a shortened value is never silent.
fn insert_bounded_text(map: &mut Map<String, Value>, key: &str, text: &str) {
    const MAX_SUMMARY_TEXT_CHARS: usize = 80;
    let bounded: String = text.chars().take(MAX_SUMMARY_TEXT_CHARS).collect();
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

/// 一条**未合并**提案的落盘形状（[`Proposal`] 的持久化镜像）。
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
    /// 生命周期状态（写出时恒为 `open`；恢复时非 `open` 响亮拒绝）。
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
}

/// 提案段信封：`{version, proposals}`。
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedProposals {
    /// 模式版本（[`PROPOSALS_SEGMENT_VERSION`]）。
    version: u32,
    /// 未合并提案（创建序，见 [`creation_order`]）。
    proposals: Vec<PersistedProposal>,
}

/// 把当前**未合并**提案集序列化成容器提案段（`proposals.json`）的字节。
pub fn proposals_segment(
    proposals: &BTreeMap<EntityId, Proposal>,
) -> Result<Option<Vec<u8>>, serde_json::Error> {
    let mut open_records: Vec<&Proposal> = proposals
        .values()
        .filter(|record| record.status == ProposalStatus::Open)
        .collect();
    open_records.sort_by(|left, right| creation_order(left, right));
    let open: Vec<PersistedProposal> = open_records
        .into_iter()
        .map(|record| PersistedProposal {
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
        })
        .collect();
    if open.is_empty() {
        return Ok(None);
    }
    let envelope = PersistedProposals {
        version: PROPOSALS_SEGMENT_VERSION,
        proposals: open,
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

/// 从容器提案段字节恢复未合并提案集（打开工程的落点）。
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
        };
        if restored.insert(proposal.id, proposal).is_some() {
            return Err(RestoreProposalsError::DuplicateId { id: record.id });
        }
    }
    Ok(restored)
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
