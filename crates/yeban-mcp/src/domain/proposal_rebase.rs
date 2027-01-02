//! 提案合并前的**三方 rebase**：把提案 op 重放到当前主线基线。
//!
//! 提案 op 携带创建时的旧值/整实体快照（撤销载荷），模型层前置条件按
//! 快照逐字校验。基线移动后直接重放会把正交编辑与「目标已被主线同值
//! 达成」误判为冲突（T-FIX-2020273 合并的 10 条 issue）。这里在合并
//! 入口按字段三方判定（当前值 / 提案旧值 / 提案新值）：提案没改的
//! 字段保留主线现值（正交编辑不冲突）；主线没动的字段施加提案新值；
//! 主线已同值达成的字段改写成 no-op 并丢弃（撤销也不回滚主线）；
//! 主线改到第三值的字段不碰 op，让模型层响亮冲突（真冲突）。
//! 同值提案（旧值 == 新值）在主线改反后目标未达成，同样保留 op
//! 走真冲突，绝不丢弃成 appliedOps=0 的假成功合并。
//! 删除类 op 按实体 id 刷新撤销快照为现值并披露目标已变更；目标已被
//! 主线删除的视为已达成并丢弃该 op（披露）。`RemoveAutomationLane` /
//! `RemoveAutomationPoint` 例外：主线新点/改值后删除会销毁新内容，
//! 维持真冲突，只处理「已被删除」的已达成情形。slot 寻址 op
//! （`SetParam` DeviceParam / 自动化泳道与点 / `MoveDevice` /
//! `SetDeviceParams`）按提案创建时捕获的设备链身份改指回原设备并
//! 披露；原设备已被主线移除或身份未知时记真冲突，绝不静默落到
//! 现在占据该 slot 的另一台设备（ISS-MYA9E3OO-1DBE37）。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use yeban_model::display_name::normalize_display_name;
use yeban_model::{
    AutomationTarget, ClipContent, EntityId, MidiNote, Op, PlacementCue, RoutingEdge,
    YebanProjectV1,
};

use super::proposal::Proposal;

/// 三方字段判定：返回合并后的新值；`None` = 主线改到第三值（真冲突）。
fn three_way<T: PartialEq + Clone>(current: &T, old: &T, new: &T) -> Option<T> {
    if new == old || current == new {
        // 提案没改此字段（保留主线现值），或主线已同值达成。
        Some(current.clone())
    } else if current == old {
        Some(new.clone())
    } else {
        None
    }
}

/// 单字段 op 的已达成改写：现值已等于新值且不同于旧值时旧值 := 现值。
/// 返回 `true` 表示发生了已达成改写。
fn achieved<T: PartialEq + Clone>(current: &T, old: &mut T, new: &T) -> bool {
    if current == new && current != old {
        *old = current.clone();
        true
    } else {
        false
    }
}

fn already_applied_warning(op: &Op, detail: &str) -> Value {
    serde_json::json!({
        "code": "proposalAlreadyApplied",
        "op": op.name(),
        "hint": format!(
            "提案的 {detail} 已被主线同值达成：合并按幂等 no-op 处理，不重复施加，撤销合并也不会回滚主线编辑"
        ),
    })
}

fn remove_target_changed_warning(op: &Op, detail: &str) -> Value {
    serde_json::json!({
        "code": "proposalRemoveTargetChanged",
        "op": op.name(),
        "hint": format!(
            "提案创建后主线修改过待删除的{detail}：合并删除的是当前状态（含主线修改），撤销可恢复到合并前状态；若不该删请撤销本次合并"
        ),
    })
}

/// 一条 op 的 rebase 结果。
enum Rebased {
    /// 施加这条（可能是改写过的）op。
    Apply(Op),
    /// 目标已达成，丢弃该 op（警告已记录）。
    Drop,
    /// 真冲突：原样保留，让模型层前置条件响亮拒绝。
    Conflict(Op),
}

/// invertClip 展开的 DeleteNote+AddNote 对：删除时算出的合并音符。
struct NotePair {
    /// 提案删除前的音符（意图 diff 的旧值）。
    previous: MidiNote,
    /// 提案加回的音符（意图 diff 的新值）。
    added: MidiNote,
    /// 删除步算出的合并音符（`None` = 尚未处理删除步或真冲突）。
    merged: Option<MidiNote>,
    /// 删除步判定真冲突：加回步也原样保留。
    conflict: bool,
}

/// 一次 rebase 的结果：施加的 op、披露警告，以及真冲突详情（slot
/// 寻址目标已消失/身份未知，或合并终态音轨重名；`Some` 时调用方
/// 不得施加 ops）。
pub(super) struct RebaseOutcome {
    pub ops: Vec<Op>,
    pub warnings: Vec<Value>,
    pub conflict: Option<Value>,
}

/// 把提案 op 重放到**当前**主线基线（`base_moved` 时）。
pub(super) fn rebase_merge_ops(
    current: &YebanProjectV1,
    snapshot: &Proposal,
    base_moved: bool,
) -> RebaseOutcome {
    let raw: Vec<Op> = snapshot
        .ops
        .iter()
        .map(|stamped| stamped.op.clone())
        .collect();
    if !base_moved {
        let conflict = duplicate_set_track_name_conflict(&raw)
            .or_else(|| merge_final_uniqueness_conflict(current, &raw));
        return RebaseOutcome {
            ops: raw,
            warnings: Vec::new(),
            conflict,
        };
    }
    // invertClip 的 Delete+Add 对预扫描（顶层相邻展开）。
    let mut pairs: BTreeMap<(EntityId, EntityId), NotePair> = BTreeMap::new();
    for window in raw.windows(2) {
        if let (
            Op::DeleteNote {
                clip_id,
                note_id,
                previous_note,
                ..
            },
            Op::AddNote { note, .. },
        ) = (&window[0], &window[1])
            && note.id == *note_id
        {
            pairs.insert(
                (*clip_id, *note_id),
                NotePair {
                    previous: previous_note.clone(),
                    added: note.clone(),
                    merged: None,
                    conflict: false,
                },
            );
        }
    }
    let mut sim = current.clone();
    let mut warnings = Vec::new();
    // 作者时设备链：随提案 op 顺序推进，slot 寻址按身份解析回原设备。
    let mut chains = snapshot.base_device_chains.clone();
    let mut conflict = None;
    let skipped_new_notes = skipped_transform_new_notes(current, snapshot);
    let duplicate_rename = duplicate_set_track_name_conflict(&raw);
    let ops = rebase_list(
        &mut sim,
        raw,
        &mut pairs,
        &mut warnings,
        &mut chains,
        &snapshot.base_routing_edges,
        &mut conflict,
    );
    if conflict.is_none() {
        conflict = duplicate_rename.or_else(|| merge_final_uniqueness_conflict(current, &ops));
        if !ops.is_empty() && conflict.is_none() {
            for (clip_id, added) in skipped_new_notes {
                let count = added.len();
                let sample: Vec<String> = added
                    .iter()
                    .take(8)
                    .map(EntityId::to_canonical_string)
                    .collect();
                warnings.push(serde_json::json!({
                    "code": "proposalClipTransformSkippedNewNotes",
                    "clipId": clip_id.to_canonical_string(),
                    "skippedNoteCount": count,
                    "skippedNoteIdsSample": sample,
                    "skippedNoteIdsTruncated": count > 8,
                    "hint": "提案的整片段/选区音符变换在创建时按当时的音符集合展开；主线随后在该片段新增的音符不会跟随变换（部分生效）。合并后请核对新音符并按需补一次变换，或撤销本次合并后重新提案",
                }));
            }
        }
    }
    RebaseOutcome {
        ops,
        warnings,
        conflict,
    }
}

/// 同一提案内同一音轨两次改名（T-FIX-2021221）：编译期守卫上线前
/// 落盘的旧提案仍可能携带两条同轨 `SetTrackName`，合并会静默
/// last-wins 覆盖第一条。与编译期守卫同口径在合并入口响亮拒绝，
/// list/dryRun 披露共用同一判定；两条轨互换名字不在此列。
fn duplicate_set_track_name_conflict(ops: &[Op]) -> Option<Value> {
    fn flatten<'a>(ops: &'a [Op], out: &mut Vec<&'a Op>) {
        for op in ops {
            match op {
                Op::Batch { ops, .. } => flatten(ops, out),
                other => out.push(other),
            }
        }
    }
    let mut flat = Vec::new();
    flatten(ops, &mut flat);
    let mut renamed: BTreeMap<EntityId, (usize, &str)> = BTreeMap::new();
    for (index, op) in flat.iter().enumerate() {
        let Op::SetTrackName {
            track_id, new_name, ..
        } = op
        else {
            continue;
        };
        if let Some(&(first_index, first_name)) = renamed.get(track_id) {
            return Some(serde_json::json!({
                "code": "duplicateSetTrackNameTarget",
                "trackId": track_id.to_canonical_string(),
                "firstOpIndex": first_index,
                "opIndex": index,
                "firstName": first_name,
                "name": new_name,
                "hint": "该提案对同一音轨改名两次，合并会静默覆盖第一条：拒绝该提案，只保留一条 setTrackName（最终名字）重新提案",
            }));
        }
        renamed.insert(*track_id, (index, new_name.as_str()));
    }
    None
}

/// 合并终态的音轨名唯一性（T-FIX-2021344）：直接编辑的
/// `duplicateTrackName` 守卫只在 NoteOp 编译期跑，提案 op 是已编译的
/// 模型 op，合并重放不经该守卫——提案创建后主线占用了提案的目标名
/// （改名或 addTrack）时，合并会静默造出重名轨，且 list/dryRun 探针
/// （模型层 apply 不查名唯一）报 clean。与直接守卫同口径按**合并后
/// 终态**判定：只拦本提案引入的名字与终态另一轨撞名（trim 后 NFC
/// 规范形，空名不参与）；存量重名不追溯，同提案内互换名字、删轨
/// 腾位后改名终态无重名则合法。返回真冲突详情，调用方据此响亮拒绝
/// 合并，list/dryRun/pending 披露共用同一判定。
fn duplicate_track_name_conflict(current: &YebanProjectV1, ops: &[Op]) -> Option<Value> {
    fn flatten<'a>(ops: &'a [Op], out: &mut Vec<&'a Op>) {
        for op in ops {
            match op {
                Op::Batch { ops, .. } => flatten(ops, out),
                other => out.push(other),
            }
        }
    }
    let mut flat = Vec::new();
    flatten(ops, &mut flat);
    if !flat.iter().any(|op| {
        matches!(
            op,
            Op::AddTrack { .. } | Op::SetTrackName { .. } | Op::RemoveTrack { .. }
        )
    }) {
        return None;
    }
    let mut final_names: BTreeMap<EntityId, &str> = current
        .tracks
        .values()
        .map(|track| (track.id, track.name.as_str()))
        .collect();
    let mut introduced: BTreeMap<EntityId, (usize, &str)> = BTreeMap::new();
    for (index, op) in flat.iter().enumerate() {
        match op {
            Op::AddTrack { track, .. } => {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    final_names.entry(track.id)
                {
                    entry.insert(track.name.as_str());
                    introduced.insert(track.id, (index, track.name.as_str()));
                }
            }
            Op::SetTrackName {
                track_id, new_name, ..
            } => {
                if let std::collections::btree_map::Entry::Occupied(mut entry) =
                    final_names.entry(*track_id)
                {
                    // 同值改名不引入新名（目标已被主线同值达成时 rebase
                    // 本就丢弃该 op；基线未动时也不因存量重名误拦）。
                    if *entry.get() != new_name.as_str() {
                        introduced.insert(*track_id, (index, new_name.as_str()));
                    }
                    entry.insert(new_name.as_str());
                }
            }
            Op::RemoveTrack { track_id, .. } => {
                final_names.remove(track_id);
                introduced.remove(track_id);
            }
            _ => {}
        }
    }
    let mut seen: BTreeMap<String, EntityId> = BTreeMap::new();
    for (&track_id, &name) in &final_names {
        let key = normalize_display_name(name.trim());
        if key.is_empty() {
            continue;
        }
        let Some(&existing) = seen.get(&key) else {
            seen.insert(key, track_id);
            continue;
        };
        // 双存量重名不追溯，只拦本提案新造重名；撞名点名取引入 op
        // 中序号最大者为引入方（与直接守卫同口径）。
        let (introduced_id, existing_id, op_index, display_name) =
            match (introduced.get(&existing), introduced.get(&track_id)) {
                (Some(&(existing_op, existing_name)), Some(&(op, name))) => {
                    if op >= existing_op {
                        (track_id, existing, op, name)
                    } else {
                        (existing, track_id, existing_op, existing_name)
                    }
                }
                (Some(&(op, name)), None) => (existing, track_id, op, name),
                (None, Some(&(op, name))) => (track_id, existing, op, name),
                (None, None) => continue,
            };
        return Some(serde_json::json!({
            "code": "duplicateTrackName",
            "name": display_name,
            "trackId": introduced_id.to_canonical_string(),
            "existingTrackId": existing_id.to_canonical_string(),
            "opIndex": op_index,
            "hint": "提案引入的音轨名在合并终态与既有音轨重名：先改掉占用该名字的音轨名后重试合并，或拒绝该提案并换一个未被占用的名字重新提案",
        }));
    }
    None
}

/// 合并终态唯一性真冲突：音轨名与 placement cue 编号/名称共用同一入口，
/// list/dryRun/pending 披露与合并拒绝同口径。
fn merge_final_uniqueness_conflict(current: &YebanProjectV1, ops: &[Op]) -> Option<Value> {
    duplicate_track_name_conflict(current, ops)
        .or_else(|| duplicate_placement_cue_conflict(current, ops))
}

/// 合并终态的 placement cue 编号/名称唯一性（编号 T-FIX-2021236、名称
/// T-FIX-2021253）：直接编辑的 `duplicatePlacementCueNumber` /
/// `duplicatePlacementCueName` 守卫只在 NoteOp 编译期跑，提案 op 是
/// 已编译的模型 op，合并重放不经该守卫——提案创建后主线（或先合并的
/// 兄弟提案）占用了提案的目标编号/名称时，合并会静默造出重复编号/
/// 名称，且后续 name-only cue 编辑被存量冲突楔死。与直接守卫同口径按
/// **合并后终态**判定：只拦本提案引入的编号/名称与终态另一摆放撞号/
/// 撞名（trim 后 ASCII 大小写不敏感，名称再叠 NFC 规范形，空编号/空名
/// 不参与）；存量重复不追溯，同提案内互换编号/名称、删摆放/删轨腾位
/// 后改号/改名终态无重复则合法。编号先判、名称后判（与直接守卫同序）。
fn duplicate_placement_cue_conflict(current: &YebanProjectV1, ops: &[Op]) -> Option<Value> {
    fn flatten<'a>(ops: &'a [Op], out: &mut Vec<&'a Op>) {
        for op in ops {
            match op {
                Op::Batch { ops, .. } => flatten(ops, out),
                other => out.push(other),
            }
        }
    }
    let mut flat = Vec::new();
    flatten(ops, &mut flat);
    if !flat
        .iter()
        .any(|op| matches!(op, Op::SetClipPlacementCue { .. }))
    {
        return None;
    }
    // 终态表：placement -> (编号, 名称)。
    let mut final_cues: BTreeMap<EntityId, (String, String)> = current
        .placement_cues
        .iter()
        .map(|(id, cue)| (*id, (cue.number.clone(), cue.name.clone())))
        .collect();
    let mut introduced: BTreeMap<EntityId, (usize, String, String)> = BTreeMap::new();
    let mut introduced_name: BTreeMap<EntityId, (usize, String, String)> = BTreeMap::new();
    for (index, op) in flat.iter().enumerate() {
        match op {
            Op::SetClipPlacementCue {
                placement_id,
                new_cue,
                ..
            } => match new_cue {
                Some(cue) if !cue.is_empty() => {
                    // 同值改写不引入新编号（只改名时不因存量重复误拦）。
                    let same_number = final_cues
                        .get(placement_id)
                        .is_some_and(|(number, _)| number == &cue.number);
                    if !same_number {
                        introduced
                            .insert(*placement_id, (index, cue.number.clone(), cue.name.clone()));
                    }
                    // 同值改写不引入新名称（只改号时不因存量重名误拦）。
                    let same_name = final_cues
                        .get(placement_id)
                        .is_some_and(|(_, name)| name == &cue.name);
                    if !same_name {
                        introduced_name
                            .insert(*placement_id, (index, cue.number.clone(), cue.name.clone()));
                    }
                    final_cues.insert(*placement_id, (cue.number.clone(), cue.name.clone()));
                }
                _ => {
                    final_cues.remove(placement_id);
                    introduced.remove(placement_id);
                    introduced_name.remove(placement_id);
                }
            },
            Op::RemoveClipPlacement { placement_id, .. } => {
                final_cues.remove(placement_id);
                introduced.remove(placement_id);
                introduced_name.remove(placement_id);
            }
            Op::MergeClipPlacements { old_placements, .. } => {
                for placement in old_placements {
                    final_cues.remove(&placement.id);
                    introduced.remove(&placement.id);
                    introduced_name.remove(&placement.id);
                }
            }
            Op::RemoveTrack {
                track_id,
                previous_track,
                ..
            } => {
                let mut placement_ids: Vec<EntityId> =
                    previous_track.clips.keys().copied().collect();
                if let Some(track) = current.tracks.get(track_id) {
                    placement_ids.extend(track.clips.keys().copied());
                }
                for placement_id in placement_ids {
                    final_cues.remove(&placement_id);
                    introduced.remove(&placement_id);
                    introduced_name.remove(&placement_id);
                }
            }
            _ => {}
        }
    }
    let mut seen: BTreeMap<String, EntityId> = BTreeMap::new();
    for (&placement_id, (number, _name)) in &final_cues {
        let Some(key) = PlacementCue::number_uniqueness_key(number) else {
            continue;
        };
        let Some(&existing) = seen.get(&key) else {
            seen.insert(key, placement_id);
            continue;
        };
        // 双存量重复不追溯，只拦本提案新造重复；撞号点名取引入 op
        // 中序号最大者为引入方（与直接守卫同口径）。
        let (introduced_id, existing_id, op_index, display_number, display_name) =
            match (introduced.get(&existing), introduced.get(&placement_id)) {
                (
                    Some(&(existing_op, ref existing_number, ref existing_name)),
                    Some(&(op, ref number, ref name)),
                ) => {
                    if op >= existing_op {
                        (placement_id, existing, op, number.clone(), name.clone())
                    } else {
                        (
                            existing,
                            placement_id,
                            existing_op,
                            existing_number.clone(),
                            existing_name.clone(),
                        )
                    }
                }
                (Some(&(op, ref number, ref name)), None) => {
                    (existing, placement_id, op, number.clone(), name.clone())
                }
                (None, Some(&(op, ref number, ref name))) => {
                    (placement_id, existing, op, number.clone(), name.clone())
                }
                (None, None) => continue,
            };
        let (existing_number, existing_name) =
            final_cues.get(&existing_id).cloned().unwrap_or_default();
        return Some(serde_json::json!({
            "code": "duplicatePlacementCueNumber",
            "number": display_number,
            "numberKey": PlacementCue::number_uniqueness_key(&display_number),
            "placementId": introduced_id.to_canonical_string(),
            "conflictingPlacementId": existing_id.to_canonical_string(),
            "existingNumber": existing_number,
            "existingName": existing_name,
            "proposedName": display_name,
            "opIndex": op_index,
            "hint": "提案引入的 placement cue 编号在合并终态与既有摆放重复：先给占用该编号的摆放改号后重试合并，或拒绝该提案并换一个未被占用的编号重新提案",
        }));
    }
    let mut seen_names: BTreeMap<String, EntityId> = BTreeMap::new();
    for (&placement_id, (_number, name)) in &final_cues {
        let key = super::notes::placement_cue_name_key(name);
        if key.is_empty() {
            continue;
        }
        let Some(&existing) = seen_names.get(&key) else {
            seen_names.insert(key, placement_id);
            continue;
        };
        // 与编号同口径：双存量重名不追溯，只拦本提案新造重名；撞名
        // 点名取引入 op 中序号最大者为引入方。
        let (introduced_id, existing_id, op_index, display_number, display_name) = match (
            introduced_name.get(&existing),
            introduced_name.get(&placement_id),
        ) {
            (
                Some(&(existing_op, ref existing_number, ref existing_name)),
                Some(&(op, ref number, ref name)),
            ) => {
                if op >= existing_op {
                    (placement_id, existing, op, number.clone(), name.clone())
                } else {
                    (
                        existing,
                        placement_id,
                        existing_op,
                        existing_number.clone(),
                        existing_name.clone(),
                    )
                }
            }
            (Some(&(op, ref number, ref name)), None) => {
                (existing, placement_id, op, number.clone(), name.clone())
            }
            (None, Some(&(op, ref number, ref name))) => {
                (placement_id, existing, op, number.clone(), name.clone())
            }
            (None, None) => continue,
        };
        let (existing_number, existing_name) =
            final_cues.get(&existing_id).cloned().unwrap_or_default();
        return Some(serde_json::json!({
            "code": "duplicatePlacementCueName",
            "name": display_name.clone(),
            "nameKey": super::notes::placement_cue_name_key(&display_name),
            "placementId": introduced_id.to_canonical_string(),
            "conflictingPlacementId": existing_id.to_canonical_string(),
            "existingName": existing_name,
            "existingNumber": existing_number,
            "proposedName": display_name,
            "proposedNumber": display_number,
            "opIndex": op_index,
            "hint": "提案引入的 placement cue 名称在合并终态与既有摆放重复：先给占用该名称的摆放改名后重试合并，或拒绝该提案并换一个未被占用的名称重新提案",
        }));
    }
    None
}

/// 记录首个 slot 真冲突（后续同类冲突不再重复点名）。
fn note_slot_conflict(conflict: &mut Option<Value>, detail: Value) {
    if conflict.is_none() {
        *conflict = Some(detail);
    }
}

/// 把作者时 slot 解析为当前模拟文档里原设备所在的 slot。
/// 设备已不在链上、或作者时身份未知（旧存档提案）时记真冲突并原样
/// 返回旧 slot——调用方据 `conflict` 响亮拒绝合并，绝不静默改指到
/// 现在占据该 slot 的另一台设备（ISS-MYA9E3OO-1DBE37）。
fn resolve_slot(
    sim: &YebanProjectV1,
    chains: &BTreeMap<EntityId, Vec<EntityId>>,
    warnings: &mut Vec<Value>,
    conflict: &mut Option<Value>,
    op_name: &str,
    track_id: EntityId,
    slot: usize,
) -> usize {
    let Some(device_id) = chains.get(&track_id).and_then(|chain| chain.get(slot)) else {
        note_slot_conflict(
            conflict,
            serde_json::json!({
                "code": "proposalSlotIdentityUnknown",
                "op": op_name,
                "trackId": track_id.to_canonical_string(),
                "proposalSlot": slot,
                "hint": "提案创建时的设备链身份未知（旧存档恢复的提案），主线已移动时无法证明该 slot 仍指向原设备：拒绝合并，请拒绝该提案后按当前设备链重新提案（setParam 优先用 deviceId 稳定寻址）",
            }),
        );
        return slot;
    };
    let device_id = *device_id;
    let found = sim.tracks.get(&track_id).and_then(|track| {
        track
            .devices
            .iter()
            .position(|device| device.id == device_id)
    });
    match found {
        Some(applied) => {
            if applied != slot {
                warnings.push(serde_json::json!({
                    "code": "proposalSlotRetargeted",
                    "op": op_name,
                    "trackId": track_id.to_canonical_string(),
                    "deviceId": device_id.to_canonical_string(),
                    "proposalSlot": slot,
                    "appliedSlot": applied,
                    "hint": "提案创建后主线插入/移动了设备：该 slot 寻址已按设备身份改指回原设备当前所在的 slot，不是按旧下标落到另一台设备上",
                }));
            }
            applied
        }
        None => {
            note_slot_conflict(
                conflict,
                serde_json::json!({
                    "code": "proposalSlotTargetGone",
                    "op": op_name,
                    "trackId": track_id.to_canonical_string(),
                    "deviceId": device_id.to_canonical_string(),
                    "proposalSlot": slot,
                    "hint": "提案 slot 寻址的原设备已被主线移除：拒绝把编辑落到现在占据该 slot 的另一台设备上，请拒绝该提案后按当前设备链重新提案",
                }),
            );
            slot
        }
    }
}

/// `DeviceParam` 目标的 slot 按身份改指；其余目标原样返回。
fn resolve_target(
    sim: &YebanProjectV1,
    chains: &BTreeMap<EntityId, Vec<EntityId>>,
    warnings: &mut Vec<Value>,
    conflict: &mut Option<Value>,
    op_name: &str,
    target: AutomationTarget,
) -> AutomationTarget {
    match target {
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => AutomationTarget::DeviceParam {
            track_id,
            slot_index: resolve_slot(
                sim, chains, warnings, conflict, op_name, track_id, slot_index,
            ),
            param_index,
        },
        other => other,
    }
}

/// 整片段变换提案（按创建时音符集合展开）合并到已新增音符的主线时，
/// 列出那些不会跟随变换的新音符（ISS-MY7LCO2C-61F3AD）。只统计提案创建
/// 时被展开型整片段变换覆盖的片段；紧凑 `ShiftClipNotes` 会在施加时读取
/// 当前全部音符（新音符跟随），不在此列。
fn skipped_transform_new_notes(
    current: &YebanProjectV1,
    snapshot: &Proposal,
) -> Vec<(EntityId, Vec<EntityId>)> {
    let mut skipped = Vec::new();
    for clip_id in &snapshot.base_transform_clip_ids {
        let Some(base_ids) = snapshot.base_clip_note_ids.get(clip_id) else {
            continue;
        };
        let base_set: BTreeSet<EntityId> = base_ids.iter().copied().collect();
        let Some(current_notes) = current
            .clip_pool
            .get(clip_id)
            .and_then(|entry| entry.content.notes())
        else {
            continue;
        };
        let added: Vec<EntityId> = current_notes
            .keys()
            .copied()
            .filter(|note_id| !base_set.contains(note_id))
            .collect();
        if !added.is_empty() {
            skipped.push((*clip_id, added));
        }
    }
    skipped
}

/// 顺序 rebase 一列 op：每条对模拟文档判定并施加，后续 op 看到前序结果。
/// 某条施加失败（真冲突）后其余 op 原样保留——合并探针会响亮报同一错误。
fn rebase_list(
    sim: &mut YebanProjectV1,
    raw: Vec<Op>,
    pairs: &mut BTreeMap<(EntityId, EntityId), NotePair>,
    warnings: &mut Vec<Value>,
    chains: &mut BTreeMap<EntityId, Vec<EntityId>>,
    base_routing_edges: &BTreeMap<EntityId, RoutingEdge>,
    conflict: &mut Option<Value>,
) -> Vec<Op> {
    let mut out = Vec::with_capacity(raw.len());
    let mut simulating = true;
    for op in raw {
        if !simulating {
            out.push(op);
            continue;
        }
        let warnings_before = warnings.len();
        match rebase_op(
            sim,
            op,
            pairs,
            warnings,
            chains,
            base_routing_edges,
            conflict,
        ) {
            Rebased::Drop => {}
            // 已达成改写成的 no-op（旧值 == 新值）可安全丢弃：留在合并
            // 提交里会让 undo/redo 游标推导误判（cursorProjectMismatch）。
            // 但条件仍要在当前主线状态上成立：旧存档里同值提案（旧值 ==
            // 新值）遇到主线改到第三值/相反值时，直接丢弃会得到
            // merged:true / appliedOps:0 / warnings:[] 的假成功
            // （ISS-MYC4RLK6-9E359E）；precheck 失败时保留该 op，落入下方
            // 分支走真冲突路径，由模型层响亮拒绝（list/dryRun 共用本
            // rebase，conflict 披露随之如实）。precheck 通过时安全丢弃并
            // 披露已达成，不静默。
            Rebased::Apply(rebased) if is_noop(&rebased) && rebased.precheck(sim).is_ok() => {
                if warnings.len() == warnings_before {
                    warnings.push(already_applied_warning(&rebased, "目标状态"));
                }
            }
            Rebased::Apply(rebased) | Rebased::Conflict(rebased) => {
                if rebased.apply(sim).is_err() || conflict.is_some() {
                    simulating = false;
                }
                out.push(rebased);
            }
        }
    }
    out
}

/// 音符字段级三方合并（invert 对）：意图字段取提案新值，正交字段保留现值。
fn merge_note(current: &MidiNote, previous: &MidiNote, added: &MidiNote) -> Option<MidiNote> {
    Some(MidiNote {
        id: current.id,
        start_tick: three_way(&current.start_tick, &previous.start_tick, &added.start_tick)?,
        duration_ticks: three_way(
            &current.duration_ticks,
            &previous.duration_ticks,
            &added.duration_ticks,
        )?,
        pitch: three_way(&current.pitch, &previous.pitch, &added.pitch)?,
        velocity: three_way(&current.velocity, &previous.velocity, &added.velocity)?,
        channel: three_way(&current.channel, &previous.channel, &added.channel)?,
        probability: three_way(
            &current.probability,
            &previous.probability,
            &added.probability,
        )?,
        ratchet: three_way(&current.ratchet, &previous.ratchet, &added.ratchet)?,
        micro_timing_ticks: three_way(
            &current.micro_timing_ticks,
            &previous.micro_timing_ticks,
            &added.micro_timing_ticks,
        )?,
        slide: three_way(&current.slide, &previous.slide, &added.slide)?,
        pitch_bend_curve: three_way(
            &current.pitch_bend_curve,
            &previous.pitch_bend_curve,
            &added.pitch_bend_curve,
        )?,
        syllable: three_way(&current.syllable, &previous.syllable, &added.syllable)?,
        phonemes: three_way(&current.phonemes, &previous.phonemes, &added.phonemes)?,
        detune_cents: three_way(
            &current.detune_cents,
            &previous.detune_cents,
            &added.detune_cents,
        )?,
    })
}

/// 既有泳道随原设备迁移：文档里的泳道仍键在作者时 slot（主线插入/
/// 移动不挪泳道键），合并把合并后的泳道搬到原设备当前 slot 并删旧键，
/// 避免泳道继续驱动现在占据旧 slot 的另一台设备。目标键已有别的
/// 泳道时不覆盖，维持真冲突。
fn relocate_lane(
    authored: AutomationTarget,
    resolved: AutomationTarget,
    current_authored: yeban_model::AutomationLane,
    merged: yeban_model::AutomationLane,
) -> Rebased {
    if authored == resolved {
        return Rebased::Apply(Op::SetAutomationLane {
            target: resolved,
            old_lane: Some(current_authored),
            new_lane: merged,
        });
    }
    Rebased::Apply(Op::Batch {
        ops: vec![
            Op::RemoveAutomationLane {
                target: authored,
                previous_lane: current_authored,
            },
            Op::SetAutomationLane {
                target: resolved,
                old_lane: None,
                new_lane: merged,
            },
        ],
        description: "relocate automation lane to authored device".to_owned(),
    })
}

#[allow(clippy::too_many_lines)]
fn rebase_op(
    sim: &mut YebanProjectV1,
    op: Op,
    pairs: &mut BTreeMap<(EntityId, EntityId), NotePair>,
    warnings: &mut Vec<Value>,
    chains: &mut BTreeMap<EntityId, Vec<EntityId>>,
    base_routing_edges: &BTreeMap<EntityId, RoutingEdge>,
    conflict: &mut Option<Value>,
) -> Rebased {
    match op {
        Op::Batch { ops, description } => {
            // 内层 rebase 需要推进 sim 判定后续 op；但外层 rebase_list
            // 还会把重组后的 Batch 施加一次，故先快照、判定后还原，
            // 由外层统一推进，避免重复施加。
            let snapshot = sim.clone();
            let inner = rebase_list(
                sim,
                ops,
                pairs,
                warnings,
                chains,
                base_routing_edges,
                conflict,
            );
            *sim = snapshot;
            if inner.is_empty() {
                Rebased::Drop
            } else {
                Rebased::Apply(Op::Batch {
                    ops: inner,
                    description,
                })
            }
        }
        // ---- 整对象三方合并 ----
        Op::SetTransportConfig {
            old_config,
            new_config,
        } => {
            let current = sim.transport;
            let merged = (|| {
                Some(yeban_model::TransportConfig {
                    metronome_enabled: three_way(
                        &current.metronome_enabled,
                        &old_config.metronome_enabled,
                        &new_config.metronome_enabled,
                    )?,
                    metronome_volume: three_way(
                        &current.metronome_volume,
                        &old_config.metronome_volume,
                        &new_config.metronome_volume,
                    )?,
                    count_in_bars: three_way(
                        &current.count_in_bars,
                        &old_config.count_in_bars,
                        &new_config.count_in_bars,
                    )?,
                    launch_quantization: three_way(
                        &current.launch_quantization,
                        &old_config.launch_quantization,
                        &new_config.launch_quantization,
                    )?,
                    punch_in_tick: three_way(
                        &current.punch_in_tick,
                        &old_config.punch_in_tick,
                        &new_config.punch_in_tick,
                    )?,
                    punch_out_tick: three_way(
                        &current.punch_out_tick,
                        &old_config.punch_out_tick,
                        &new_config.punch_out_tick,
                    )?,
                    cycle_start_tick: three_way(
                        &current.cycle_start_tick,
                        &old_config.cycle_start_tick,
                        &new_config.cycle_start_tick,
                    )?,
                    cycle_end_tick: three_way(
                        &current.cycle_end_tick,
                        &old_config.cycle_end_tick,
                        &new_config.cycle_end_tick,
                    )?,
                    cycle_enabled: three_way(
                        &current.cycle_enabled,
                        &old_config.cycle_enabled,
                        &new_config.cycle_enabled,
                    )?,
                    playhead_ticks: three_way(
                        &current.playhead_ticks,
                        &old_config.playhead_ticks,
                        &new_config.playhead_ticks,
                    )?,
                })
            })();
            match merged {
                Some(merged) => {
                    let op = Op::SetTransportConfig {
                        old_config: current,
                        new_config: merged,
                    };
                    if merged == current && new_config != old_config {
                        warnings.push(already_applied_warning(&op, "走带配置目标"));
                    }
                    Rebased::Apply(op)
                }
                None => Rebased::Conflict(Op::SetTransportConfig {
                    old_config,
                    new_config,
                }),
            }
        }
        Op::SetAudioConfig {
            old_config,
            new_config,
        } => {
            let current = sim.audio_config;
            let merged = (|| {
                Some(yeban_model::ProjectAudioConfig {
                    sample_rate: three_way(
                        &current.sample_rate,
                        &old_config.sample_rate,
                        &new_config.sample_rate,
                    )?,
                    block_size: three_way(
                        &current.block_size,
                        &old_config.block_size,
                        &new_config.block_size,
                    )?,
                    bit_depth: three_way(
                        &current.bit_depth,
                        &old_config.bit_depth,
                        &new_config.bit_depth,
                    )?,
                    pan_law: three_way(&current.pan_law, &old_config.pan_law, &new_config.pan_law)?,
                })
            })();
            match merged {
                Some(merged) => Rebased::Apply(Op::SetAudioConfig {
                    old_config: current,
                    new_config: merged,
                }),
                None => Rebased::Conflict(Op::SetAudioConfig {
                    old_config,
                    new_config,
                }),
            }
        }
        Op::SetAutomationLane {
            target: authored,
            old_lane,
            mut new_lane,
        } => {
            let target = resolve_target(
                sim,
                chains,
                warnings,
                conflict,
                "SetAutomationLane",
                authored,
            );
            new_lane.target = target;
            let current_authored = sim.automation_lane(&authored).cloned();
            let current_resolved = if target == authored {
                current_authored.clone()
            } else {
                sim.automation_lane(&target).cloned()
            };
            match (old_lane, current_authored, current_resolved) {
                (None, _, None) => Rebased::Apply(Op::SetAutomationLane {
                    target,
                    old_lane: None,
                    new_lane,
                }),
                (None, _, Some(current)) if current == new_lane => {
                    let op = Op::SetAutomationLane {
                        target,
                        old_lane: Some(current.clone()),
                        new_lane: current,
                    };
                    warnings.push(already_applied_warning(&op, "自动化泳道目标"));
                    Rebased::Apply(op)
                }
                (Some(old), Some(current), resolved_lane)
                    if target == authored || resolved_lane.is_none() =>
                {
                    let merged = (|| {
                        Some(yeban_model::AutomationLane {
                            target,
                            points: three_way(&current.points, &old.points, &new_lane.points)?,
                            read_enabled: three_way(
                                &current.read_enabled,
                                &old.read_enabled,
                                &new_lane.read_enabled,
                            )?,
                            write_mode: three_way(
                                &current.write_mode,
                                &old.write_mode,
                                &new_lane.write_mode,
                            )?,
                            domain: three_way(&current.domain, &old.domain, &new_lane.domain)?,
                            bound_device_id: three_way(
                                &current.bound_device_id,
                                &old.bound_device_id,
                                &new_lane.bound_device_id,
                            )?,
                        })
                    })();
                    match merged {
                        Some(merged) => {
                            if target == authored && merged == current && new_lane != old {
                                warnings.push(already_applied_warning(
                                    &Op::SetAutomationLane {
                                        target,
                                        old_lane: Some(current.clone()),
                                        new_lane: merged.clone(),
                                    },
                                    "自动化泳道目标",
                                ));
                            }
                            relocate_lane(authored, target, current, merged)
                        }
                        None => Rebased::Conflict(Op::SetAutomationLane {
                            target: authored,
                            old_lane: Some(old),
                            new_lane: {
                                let mut lane = new_lane;
                                lane.target = authored;
                                lane
                            },
                        }),
                    }
                }
                (Some(old), None, Some(current)) if target != authored => {
                    let merged = (|| {
                        Some(yeban_model::AutomationLane {
                            target,
                            points: three_way(&current.points, &old.points, &new_lane.points)?,
                            read_enabled: three_way(
                                &current.read_enabled,
                                &old.read_enabled,
                                &new_lane.read_enabled,
                            )?,
                            write_mode: three_way(
                                &current.write_mode,
                                &old.write_mode,
                                &new_lane.write_mode,
                            )?,
                            domain: three_way(&current.domain, &old.domain, &new_lane.domain)?,
                            bound_device_id: three_way(
                                &current.bound_device_id,
                                &old.bound_device_id,
                                &new_lane.bound_device_id,
                            )?,
                        })
                    })();
                    match merged {
                        Some(merged) => {
                            if merged == current && new_lane != old {
                                warnings.push(already_applied_warning(
                                    &Op::SetAutomationLane {
                                        target,
                                        old_lane: Some(current.clone()),
                                        new_lane: merged.clone(),
                                    },
                                    "自动化泳道目标",
                                ));
                            }
                            Rebased::Apply(Op::SetAutomationLane {
                                target,
                                old_lane: Some(current),
                                new_lane: merged,
                            })
                        }
                        None => Rebased::Conflict(Op::SetAutomationLane {
                            target: authored,
                            old_lane: Some(old),
                            new_lane: {
                                let mut lane = new_lane;
                                lane.target = authored;
                                lane
                            },
                        }),
                    }
                }
                (old_lane, _, _) => Rebased::Conflict(Op::SetAutomationLane {
                    target: authored,
                    old_lane,
                    new_lane: {
                        let mut lane = new_lane;
                        lane.target = authored;
                        lane
                    },
                }),
            }
        }
        Op::SetSection {
            section_id,
            old_section,
            new_section,
        } => {
            let current = sim.sections.get(&section_id).cloned();
            match (old_section, current) {
                (None, None) => Rebased::Apply(Op::SetSection {
                    section_id,
                    old_section: None,
                    new_section,
                }),
                (None, Some(current)) if current == new_section => {
                    let op = Op::SetSection {
                        section_id,
                        old_section: Some(current.clone()),
                        new_section: current,
                    };
                    warnings.push(already_applied_warning(&op, "段落目标"));
                    Rebased::Apply(op)
                }
                (Some(old), Some(current)) => {
                    let merged = (|| {
                        Some(yeban_model::SectionV3 {
                            id: section_id,
                            name: three_way(&current.name, &old.name, &new_section.name)?,
                            start_tick: three_way(
                                &current.start_tick,
                                &old.start_tick,
                                &new_section.start_tick,
                            )?,
                            end_tick: three_way(
                                &current.end_tick,
                                &old.end_tick,
                                &new_section.end_tick,
                            )?,
                            color: three_way(&current.color, &old.color, &new_section.color)?,
                        })
                    })();
                    match merged {
                        Some(merged) => {
                            let op = Op::SetSection {
                                section_id,
                                old_section: Some(current.clone()),
                                new_section: merged.clone(),
                            };
                            if merged == current && new_section != old {
                                warnings.push(already_applied_warning(&op, "段落目标"));
                            }
                            Rebased::Apply(op)
                        }
                        None => Rebased::Conflict(Op::SetSection {
                            section_id,
                            old_section: Some(old),
                            new_section,
                        }),
                    }
                }
                (old_section, _) => Rebased::Conflict(Op::SetSection {
                    section_id,
                    old_section,
                    new_section,
                }),
            }
        }
        Op::SetScene {
            scene_id,
            old_scene,
            new_scene,
        } => {
            let current = sim.scenes.get(&scene_id).cloned();
            match (old_scene, current) {
                (None, None) => Rebased::Apply(Op::SetScene {
                    scene_id,
                    old_scene: None,
                    new_scene,
                }),
                (None, Some(current)) if current == new_scene => {
                    let op = Op::SetScene {
                        scene_id,
                        old_scene: Some(current.clone()),
                        new_scene: current,
                    };
                    warnings.push(already_applied_warning(&op, "场景目标"));
                    Rebased::Apply(op)
                }
                (Some(old), Some(current)) => {
                    let merged = (|| {
                        Some(yeban_model::SceneV3 {
                            id: scene_id,
                            name: three_way(&current.name, &old.name, &new_scene.name)?,
                            tempo: three_way(&current.tempo, &old.tempo, &new_scene.tempo)?,
                            color: three_way(&current.color, &old.color, &new_scene.color)?,
                            slots: three_way(&current.slots, &old.slots, &new_scene.slots)?,
                        })
                    })();
                    match merged {
                        Some(merged) => {
                            let op = Op::SetScene {
                                scene_id,
                                old_scene: Some(current.clone()),
                                new_scene: merged.clone(),
                            };
                            if merged == current && new_scene != old {
                                warnings.push(already_applied_warning(&op, "场景目标"));
                            }
                            Rebased::Apply(op)
                        }
                        None => Rebased::Conflict(Op::SetScene {
                            scene_id,
                            old_scene: Some(old),
                            new_scene,
                        }),
                    }
                }
                (old_scene, _) => Rebased::Conflict(Op::SetScene {
                    scene_id,
                    old_scene,
                    new_scene,
                }),
            }
        }
        Op::SetAutomationPoint {
            target: authored,
            point_id,
            old_point,
            new_point,
        } => {
            let target = resolve_target(
                sim,
                chains,
                warnings,
                conflict,
                "SetAutomationPoint",
                authored,
            );
            let lane_authored = sim.automation_lane(&authored).cloned();
            let lane_resolved = if target == authored {
                lane_authored.clone()
            } else {
                sim.automation_lane(&target).cloned()
            };
            let current = lane_authored
                .as_ref()
                .and_then(|lane| lane.points.get(&point_id))
                .cloned();
            match (old_point, current) {
                (None, None) if lane_authored.is_none() => Rebased::Apply(Op::SetAutomationPoint {
                    target,
                    point_id,
                    old_point: None,
                    new_point,
                }),
                (None, Some(current)) if current == new_point && target == authored => {
                    let op = Op::SetAutomationPoint {
                        target,
                        point_id,
                        old_point: Some(current),
                        new_point: current,
                    };
                    warnings.push(already_applied_warning(&op, "自动化点目标"));
                    Rebased::Apply(op)
                }
                (old_point, current) => {
                    let merged_point = match (&old_point, &current) {
                        (Some(old), Some(current)) => (|| {
                            Some(yeban_model::AutomationPoint {
                                id: point_id,
                                tick: three_way(&current.tick, &old.tick, &new_point.tick)?,
                                value: three_way(&current.value, &old.value, &new_point.value)?,
                                curve: three_way(&current.curve, &old.curve, &new_point.curve)?,
                            })
                        })(),
                        (None, None) => Some(new_point),
                        (None, Some(current)) if *current == new_point => Some(new_point),
                        _ => None,
                    };
                    match (merged_point, lane_authored) {
                        (Some(merged_point), Some(mut lane))
                            if target == authored || lane_resolved.is_none() =>
                        {
                            let current_lane = lane.clone();
                            lane.target = target;
                            lane.points.insert(point_id, merged_point);
                            relocate_lane(authored, target, current_lane, lane)
                        }
                        _ => Rebased::Conflict(Op::SetAutomationPoint {
                            target: authored,
                            point_id,
                            old_point,
                            new_point,
                        }),
                    }
                }
            }
        }
        // ---- 删除类：按 id 刷新快照 / 已删则已达成 ----
        Op::RemoveTrack {
            track_id,
            previous_track,
            previous_index,
            previous_routing_node,
            previous_routing_edges,
            previous_child_track_ids,
            previous_cues,
            previous_send_gain_lanes,
        } => {
            chains.remove(&track_id);
            match sim.tracks.get(&track_id).cloned() {
                None => {
                    warnings.push(already_applied_warning(
                        &Op::RemoveTrack {
                            track_id,
                            previous_track: previous_track.clone(),
                            previous_index,
                            previous_routing_node,
                            previous_routing_edges: previous_routing_edges.clone(),
                            previous_child_track_ids: previous_child_track_ids.clone(),
                            previous_cues: previous_cues.clone(),
                            previous_send_gain_lanes: previous_send_gain_lanes.clone(),
                        },
                        "删除音轨目标",
                    ));
                    Rebased::Drop
                }
                Some(current) => {
                    let index = sim
                        .display_track_ids()
                        .iter()
                        .position(|id| *id == track_id);
                    let (routing_node, routing_edges) = sim.routing_removal_snapshot(&track_id);
                    let child_ids = sim.child_track_ids(&track_id);
                    let cues = sim.placement_cues_on_track(&track_id);
                    let send_gain_lanes = sim.send_gain_lanes_orphaned_by_track_removal(&track_id);
                    let op = Op::RemoveTrack {
                        track_id,
                        previous_track: current.clone(),
                        previous_index: index,
                        previous_routing_node: routing_node,
                        previous_routing_edges: routing_edges.clone(),
                        previous_child_track_ids: child_ids.clone(),
                        previous_cues: cues.clone(),
                        previous_send_gain_lanes: send_gain_lanes.clone(),
                    };
                    if current != previous_track
                        || routing_edges != previous_routing_edges
                        || child_ids != previous_child_track_ids
                        || cues != previous_cues
                        || send_gain_lanes != previous_send_gain_lanes
                    {
                        warnings.push(remove_target_changed_warning(&op, "音轨"));
                    }
                    Rebased::Apply(op)
                }
            }
        }
        Op::RemoveDevice {
            track_id,
            slot_index,
            previous_device,
        } => {
            if let Some(chain) = chains.get_mut(&track_id) {
                chain.retain(|id| *id != previous_device.id);
            }
            let found = sim.tracks.get(&track_id).and_then(|track| {
                track
                    .devices
                    .iter()
                    .position(|device| device.id == previous_device.id)
                    .map(|slot| (slot, track.devices[slot].clone()))
            });
            match found {
                None => {
                    warnings.push(already_applied_warning(
                        &Op::RemoveDevice {
                            track_id,
                            slot_index,
                            previous_device,
                        },
                        "删除设备目标",
                    ));
                    Rebased::Drop
                }
                Some((slot, current)) => {
                    let op = Op::RemoveDevice {
                        track_id,
                        slot_index: slot,
                        previous_device: current.clone(),
                    };
                    if current != previous_device {
                        warnings.push(remove_target_changed_warning(&op, "设备"));
                    }
                    Rebased::Apply(op)
                }
            }
        }
        Op::DisconnectRouting {
            edge_id,
            previous_edge,
        } => match sim.routing_graph.edges.get(&edge_id).cloned() {
            None => {
                warnings.push(already_applied_warning(
                    &Op::DisconnectRouting {
                        edge_id,
                        previous_edge,
                    },
                    "断开路由目标",
                ));
                Rebased::Drop
            }
            Some(current) => {
                let op = Op::DisconnectRouting {
                    edge_id,
                    previous_edge: current,
                };
                if current != previous_edge {
                    warnings.push(remove_target_changed_warning(&op, "路由边"));
                }
                Rebased::Apply(op)
            }
        },
        Op::RemoveSection {
            section_id,
            previous_section,
        } => match sim.sections.get(&section_id).cloned() {
            None => {
                warnings.push(already_applied_warning(
                    &Op::RemoveSection {
                        section_id,
                        previous_section,
                    },
                    "删除段落目标",
                ));
                Rebased::Drop
            }
            Some(current) => {
                let op = Op::RemoveSection {
                    section_id,
                    previous_section: current.clone(),
                };
                if current != previous_section {
                    warnings.push(remove_target_changed_warning(&op, "段落"));
                }
                Rebased::Apply(op)
            }
        },
        Op::RemoveScene {
            scene_id,
            previous_scene,
        } => match sim.scenes.get(&scene_id).cloned() {
            None => {
                warnings.push(already_applied_warning(
                    &Op::RemoveScene {
                        scene_id,
                        previous_scene,
                    },
                    "删除场景目标",
                ));
                Rebased::Drop
            }
            Some(current) => {
                let op = Op::RemoveScene {
                    scene_id,
                    previous_scene: current.clone(),
                };
                if current != previous_scene {
                    warnings.push(remove_target_changed_warning(&op, "场景"));
                }
                Rebased::Apply(op)
            }
        },
        Op::RemoveClip {
            clip_id,
            previous_clip,
        } => match sim.clip_pool.get(&clip_id).cloned() {
            None => {
                warnings.push(already_applied_warning(
                    &Op::RemoveClip {
                        clip_id,
                        previous_clip,
                    },
                    "删除片段目标",
                ));
                Rebased::Drop
            }
            Some(current) => {
                let op = Op::RemoveClip {
                    clip_id,
                    previous_clip: current.clone(),
                };
                if current != previous_clip {
                    warnings.push(remove_target_changed_warning(&op, "片段"));
                }
                Rebased::Apply(op)
            }
        },
        Op::RemoveClipPlacement {
            track_id,
            placement_id,
            previous_placement,
            previous_cue,
        } => {
            let current = sim
                .tracks
                .get(&track_id)
                .and_then(|track| track.clips.get(&placement_id))
                .copied();
            match current {
                None => {
                    warnings.push(already_applied_warning(
                        &Op::RemoveClipPlacement {
                            track_id,
                            placement_id,
                            previous_placement,
                            previous_cue: previous_cue.clone(),
                        },
                        "移除摆放目标",
                    ));
                    Rebased::Drop
                }
                Some(current) => {
                    let cue = sim.placement_cues.get(&placement_id).cloned();
                    let op = Op::RemoveClipPlacement {
                        track_id,
                        placement_id,
                        previous_placement: current,
                        previous_cue: cue.clone(),
                    };
                    if current != previous_placement || cue != previous_cue {
                        warnings.push(remove_target_changed_warning(&op, "摆放"));
                    }
                    Rebased::Apply(op)
                }
            }
        }
        Op::RemoveAsset {
            asset_hash,
            previous_asset,
        } => match sim.assets.get(&asset_hash).cloned() {
            None => {
                warnings.push(already_applied_warning(
                    &Op::RemoveAsset {
                        asset_hash,
                        previous_asset,
                    },
                    "删除资产目标",
                ));
                Rebased::Drop
            }
            Some(current) => {
                let op = Op::RemoveAsset {
                    asset_hash,
                    previous_asset: current.clone(),
                };
                if current != previous_asset {
                    warnings.push(remove_target_changed_warning(&op, "资产索引"));
                }
                Rebased::Apply(op)
            }
        },
        Op::DeletePlaybackMarker { marker } => {
            match sim.markers.iter().find(|m| m.id == marker.id).cloned() {
                None => {
                    warnings.push(already_applied_warning(
                        &Op::DeletePlaybackMarker { marker },
                        "删除标记目标",
                    ));
                    Rebased::Drop
                }
                Some(current) => {
                    let op = Op::DeletePlaybackMarker {
                        marker: current.clone(),
                    };
                    if current != marker {
                        warnings.push(remove_target_changed_warning(&op, "播放标记"));
                    }
                    Rebased::Apply(op)
                }
            }
        }
        Op::RemoveModRoute {
            route_id,
            old_route,
        } => match sim.mod_routes.iter().find(|r| r.id == route_id).cloned() {
            None => {
                warnings.push(already_applied_warning(
                    &Op::RemoveModRoute {
                        route_id,
                        old_route,
                    },
                    "删除调制路由目标",
                ));
                Rebased::Drop
            }
            Some(current) => {
                let op = Op::RemoveModRoute {
                    route_id,
                    old_route: current.clone(),
                };
                if current != old_route {
                    warnings.push(remove_target_changed_warning(&op, "调制路由"));
                }
                Rebased::Apply(op)
            }
        },
        // 删除泳道/点：主线新内容后删除维持真冲突，仅已删算已达成。
        Op::RemoveAutomationLane {
            target: authored,
            mut previous_lane,
        } => {
            // 删除认作者时泳道键（主线插入/移动不挪泳道键）；同提案前序
            // op 已迁移泳道时改认迁移后的键。
            let resolved = resolve_target(
                sim,
                chains,
                warnings,
                conflict,
                "RemoveAutomationLane",
                authored,
            );
            let target = if sim.automation_lane(&authored).is_some() {
                authored
            } else {
                resolved
            };
            previous_lane.target = target;
            if sim.automation_lane(&target).is_none() {
                warnings.push(already_applied_warning(
                    &Op::RemoveAutomationLane {
                        target,
                        previous_lane,
                    },
                    "删除泳道目标",
                ));
                Rebased::Drop
            } else {
                Rebased::Conflict(Op::RemoveAutomationLane {
                    target,
                    previous_lane,
                })
            }
        }
        Op::RemoveAutomationPoint {
            target: authored,
            point_id,
            previous_point,
        } => {
            let resolved = resolve_target(
                sim,
                chains,
                warnings,
                conflict,
                "RemoveAutomationPoint",
                authored,
            );
            let target = if sim.automation_lane(&authored).is_some() {
                authored
            } else {
                resolved
            };
            let exists = sim
                .automation_lane(&target)
                .is_some_and(|lane| lane.points.contains_key(&point_id));
            if exists {
                Rebased::Conflict(Op::RemoveAutomationPoint {
                    target,
                    point_id,
                    previous_point,
                })
            } else {
                warnings.push(already_applied_warning(
                    &Op::RemoveAutomationPoint {
                        target,
                        point_id,
                        previous_point,
                    },
                    "删除自动化点目标",
                ));
                Rebased::Drop
            }
        }
        Op::DeleteNote {
            track_id,
            clip_id,
            note_id,
            previous_note,
        } => {
            let current = sim.note(&clip_id, &note_id).ok().cloned();
            match current {
                None => {
                    if let Some(pair) = pairs.get_mut(&(clip_id, note_id)) {
                        // 配对音符已被主线删除：整对已达成，加回步一并丢弃。
                        pair.merged = None;
                        pair.conflict = false;
                        pair.previous = previous_note.clone();
                        pair.added = previous_note.clone();
                    }
                    warnings.push(already_applied_warning(
                        &Op::DeleteNote {
                            track_id,
                            clip_id,
                            note_id,
                            previous_note,
                        },
                        "删除音符目标",
                    ));
                    Rebased::Drop
                }
                Some(current) => {
                    if let Some(pair) = pairs.get_mut(&(clip_id, note_id)) {
                        match merge_note(&current, &pair.previous, &pair.added) {
                            Some(merged) => pair.merged = Some(merged),
                            None => pair.conflict = true,
                        }
                        if pair.conflict {
                            return Rebased::Conflict(Op::DeleteNote {
                                track_id,
                                clip_id,
                                note_id,
                                previous_note,
                            });
                        }
                    }
                    let op = Op::DeleteNote {
                        track_id,
                        clip_id,
                        note_id,
                        previous_note: current.clone(),
                    };
                    if current != previous_note && !pairs.contains_key(&(clip_id, note_id)) {
                        warnings.push(remove_target_changed_warning(&op, "音符"));
                    }
                    Rebased::Apply(op)
                }
            }
        }
        Op::AddNote {
            track_id,
            clip_id,
            note,
        } => {
            if let Some(pair) = pairs.get_mut(&(clip_id, note.id)) {
                if pair.conflict {
                    return Rebased::Conflict(Op::AddNote {
                        track_id,
                        clip_id,
                        note,
                    });
                }
                if let Some(merged) = pair.merged.take() {
                    return Rebased::Apply(Op::AddNote {
                        track_id,
                        clip_id,
                        note: merged,
                    });
                }
                // 删除步已丢弃（音符已被主线删除）：加回步一并丢弃。
                return Rebased::Drop;
            }
            match sim.note(&clip_id, &note.id) {
                Ok(current) if *current == note => {
                    warnings.push(already_applied_warning(
                        &Op::AddNote {
                            track_id,
                            clip_id,
                            note,
                        },
                        "新增音符目标",
                    ));
                    Rebased::Drop
                }
                _ => Rebased::Apply(Op::AddNote {
                    track_id,
                    clip_id,
                    note,
                }),
            }
        }
        // ---- 插入类既有口径 + 已达成 ----
        Op::InsertDevice {
            track_id,
            slot_index,
            device,
        } => {
            // 作者链按提案原 slot 推进（合并施加可能追加链尾，两者分开记）。
            let chain = chains.entry(track_id).or_default();
            if !chain.contains(&device.id) {
                let at = slot_index.min(chain.len());
                chain.insert(at, device.id);
            }
            let track = sim.tracks.get(&track_id);
            let existing = track.and_then(|track| {
                track
                    .devices
                    .iter()
                    .find(|existing| existing.id == device.id)
                    .cloned()
            });
            match existing {
                Some(current) if current == device => {
                    warnings.push(already_applied_warning(
                        &Op::InsertDevice {
                            track_id,
                            slot_index,
                            device,
                        },
                        "插入设备目标",
                    ));
                    Rebased::Drop
                }
                Some(_) => Rebased::Conflict(Op::InsertDevice {
                    track_id,
                    slot_index,
                    device,
                }),
                None => {
                    // 基线已移动：旧 slot 会挤开主线新设备，改为追加链尾并披露
                    // （ISS-MY7QNZO0-6ECF04 既有口径）。
                    let applied_slot = track.map_or(slot_index, |track| track.devices.len());
                    if applied_slot != slot_index {
                        warnings.push(serde_json::json!({
                            "code": "proposalInsertDeviceAppended",
                            "trackId": track_id.to_canonical_string(),
                            "deviceId": device.id.to_canonical_string(),
                            "deviceName": device.name,
                            "proposalSlot": slot_index,
                            "appliedSlot": applied_slot,
                            "hint": "提案创建后主线设备链已变化：合并时该设备追加到当前链尾，不再按旧 slot 插入并挤开主线新增设备；若必须放在特定位置请撤销后按当前链重提提案",
                        }));
                    }
                    Rebased::Apply(Op::InsertDevice {
                        track_id,
                        slot_index: applied_slot,
                        device,
                    })
                }
            }
        }
        Op::SetTrackPreset {
            track_id,
            old_preset,
            mut new_preset,
        } => {
            // 基线移动后主线可能新绑 sampler：把当前绑定补进 previous 快照，
            // preset_bypass 才不会静默清掉它（ISS-MY7TDE22-3FE98A 既有口径）。
            if let Some(track) = sim.tracks.get(&track_id)
                && let Some(state) = new_preset.as_mut()
                && let Some(previous) = state.previous.as_mut()
                && previous.sampler != track.sampler
            {
                let old_sampler = previous.sampler.clone();
                previous.sampler = track.sampler.clone();
                warnings.push(serde_json::json!({
                    "code": "presetSnapshotSamplerUpdated",
                    "trackId": track_id.to_canonical_string(),
                    "oldSnapshotSampler": old_sampler,
                    "mergeTimeSampler": track.sampler,
                    "hint": "提案创建后主线变更了该轨 sampler 绑定：合并已把当前绑定补进 previous 快照，preset_bypass 会保留/恢复它而不会静默清掉",
                }));
            }
            // 同值达成：现值已等于新预制状态。
            let mut old_preset = old_preset;
            if let Some(track) = sim.tracks.get(&track_id) {
                let current = track.preset.as_deref().cloned();
                if achieved(&current, &mut old_preset, &new_preset) {
                    let op = Op::SetTrackPreset {
                        track_id,
                        old_preset: old_preset.clone(),
                        new_preset: new_preset.clone(),
                    };
                    warnings.push(already_applied_warning(&op, "预制目标"));
                }
            }
            Rebased::Apply(Op::SetTrackPreset {
                track_id,
                old_preset,
                new_preset,
            })
        }
        // ---- 单字段已达成改写 ----
        Op::SetTempo {
            mut old_bpm,
            new_bpm,
        } => {
            if achieved(&sim.bpm, &mut old_bpm, &new_bpm) {
                warnings.push(already_applied_warning(
                    &Op::SetTempo { old_bpm, new_bpm },
                    "速度目标",
                ));
            }
            Rebased::Apply(Op::SetTempo { old_bpm, new_bpm })
        }
        Op::SetTempoPoint {
            tick,
            mut old_bpm,
            new_bpm,
        } => {
            let current = sim.tempo_map.get(&tick).copied();
            if achieved(&current, &mut old_bpm, &new_bpm) {
                warnings.push(already_applied_warning(
                    &Op::SetTempoPoint {
                        tick,
                        old_bpm,
                        new_bpm,
                    },
                    "速度点目标",
                ));
            }
            Rebased::Apply(Op::SetTempoPoint {
                tick,
                old_bpm,
                new_bpm,
            })
        }
        Op::SetClipName {
            clip_id,
            mut old_name,
            new_name,
        } => {
            if let Some(clip) = sim.clip_pool.get(&clip_id)
                && achieved(&clip.name, &mut old_name, &new_name)
            {
                warnings.push(already_applied_warning(
                    &Op::SetClipName {
                        clip_id,
                        old_name: old_name.clone(),
                        new_name: new_name.clone(),
                    },
                    "片段名目标",
                ));
            }
            Rebased::Apply(Op::SetClipName {
                clip_id,
                old_name,
                new_name,
            })
        }
        Op::SetTrackName {
            track_id,
            mut old_name,
            new_name,
        } => {
            if let Some(track) = sim.tracks.get(&track_id)
                && achieved(&track.name, &mut old_name, &new_name)
            {
                warnings.push(already_applied_warning(
                    &Op::SetTrackName {
                        track_id,
                        old_name: old_name.clone(),
                        new_name: new_name.clone(),
                    },
                    "音轨名目标",
                ));
            }
            Rebased::Apply(Op::SetTrackName {
                track_id,
                old_name,
                new_name,
            })
        }
        Op::SetTrackMute {
            track_id,
            mut old_mute,
            new_mute,
        } => {
            if let Some(track) = sim.tracks.get(&track_id)
                && achieved(&track.mute, &mut old_mute, &new_mute)
            {
                warnings.push(already_applied_warning(
                    &Op::SetTrackMute {
                        track_id,
                        old_mute,
                        new_mute,
                    },
                    "音轨静音目标",
                ));
            }
            Rebased::Apply(Op::SetTrackMute {
                track_id,
                old_mute,
                new_mute,
            })
        }
        Op::SetTrackSolo {
            track_id,
            mut old_solo,
            new_solo,
        } => {
            if let Some(track) = sim.tracks.get(&track_id)
                && achieved(&track.solo, &mut old_solo, &new_solo)
            {
                warnings.push(already_applied_warning(
                    &Op::SetTrackSolo {
                        track_id,
                        old_solo,
                        new_solo,
                    },
                    "音轨独奏目标",
                ));
            }
            Rebased::Apply(Op::SetTrackSolo {
                track_id,
                old_solo,
                new_solo,
            })
        }
        Op::SetTrackColor {
            track_id,
            mut old_color,
            new_color,
        } => {
            if let Some(track) = sim.tracks.get(&track_id)
                && achieved(&track.color, &mut old_color, &new_color)
            {
                warnings.push(already_applied_warning(
                    &Op::SetTrackColor {
                        track_id,
                        old_color: old_color.clone(),
                        new_color: new_color.clone(),
                    },
                    "音轨色标目标",
                ));
            }
            Rebased::Apply(Op::SetTrackColor {
                track_id,
                old_color,
                new_color,
            })
        }
        Op::SetClipPlacementDuration {
            track_id,
            placement_id,
            mut old_duration_ticks,
            new_duration_ticks,
        } => {
            let current = sim
                .tracks
                .get(&track_id)
                .and_then(|track| track.clips.get(&placement_id))
                .map(|placement| placement.duration_ticks);
            if let Some(current) = current
                && achieved(&current, &mut old_duration_ticks, &new_duration_ticks)
            {
                warnings.push(already_applied_warning(
                    &Op::SetClipPlacementDuration {
                        track_id,
                        placement_id,
                        old_duration_ticks,
                        new_duration_ticks,
                    },
                    "摆放时长目标",
                ));
            }
            Rebased::Apply(Op::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            })
        }
        Op::SetClipPlacementMuted {
            track_id,
            placement_id,
            mut old_muted,
            new_muted,
        } => {
            let current = sim
                .tracks
                .get(&track_id)
                .and_then(|track| track.clips.get(&placement_id))
                .map(|placement| placement.muted);
            if let Some(current) = current
                && achieved(&current, &mut old_muted, &new_muted)
            {
                warnings.push(already_applied_warning(
                    &Op::SetClipPlacementMuted {
                        track_id,
                        placement_id,
                        old_muted,
                        new_muted,
                    },
                    "摆放静音目标",
                ));
            }
            Rebased::Apply(Op::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                new_muted,
            })
        }
        Op::SetClipPlacementSourceStart {
            track_id,
            placement_id,
            mut old_source_start_samples,
            new_source_start_samples,
        } => {
            let current = sim
                .tracks
                .get(&track_id)
                .and_then(|track| track.clips.get(&placement_id))
                .map(|placement| placement.source_start_samples);
            if let Some(current) = current
                && achieved(
                    &current,
                    &mut old_source_start_samples,
                    &new_source_start_samples,
                )
            {
                warnings.push(already_applied_warning(
                    &Op::SetClipPlacementSourceStart {
                        track_id,
                        placement_id,
                        old_source_start_samples,
                        new_source_start_samples,
                    },
                    "摆放素材内起点目标",
                ));
            }
            Rebased::Apply(Op::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples,
                new_source_start_samples,
            })
        }
        Op::SetClipPlacementSolo {
            track_id,
            placement_id,
            mut old_solo,
            new_solo,
        } => {
            let current = sim
                .tracks
                .get(&track_id)
                .and_then(|track| track.clips.get(&placement_id))
                .map(|placement| placement.solo);
            if let Some(current) = current
                && achieved(&current, &mut old_solo, &new_solo)
            {
                warnings.push(already_applied_warning(
                    &Op::SetClipPlacementSolo {
                        track_id,
                        placement_id,
                        old_solo,
                        new_solo,
                    },
                    "摆放独奏目标",
                ));
            }
            Rebased::Apply(Op::SetClipPlacementSolo {
                track_id,
                placement_id,
                old_solo,
                new_solo,
            })
        }
        Op::MoveNote {
            track_id,
            clip_id,
            note_id,
            mut delta_tick,
            mut delta_pitch,
            mut from_start_tick,
            mut from_pitch,
        } => {
            // 分量三方：无意图分量刷新锚点；已达成位移分量归零；
            // 主线改到第三位置的分量维持冲突。
            if let Ok(current) = sim.note(&clip_id, &note_id) {
                let mut conflict = false;
                let mut achieved_any = false;
                if let Some(from) = from_start_tick {
                    let target = i128::from(from) + i128::from(delta_tick);
                    if delta_tick == 0 {
                        from_start_tick = Some(current.start_tick);
                    } else if i128::from(current.start_tick) == target {
                        delta_tick = 0;
                        from_start_tick = Some(current.start_tick);
                        achieved_any = true;
                    } else if current.start_tick != from {
                        conflict = true;
                    }
                }
                if let Some(from) = from_pitch {
                    let target = i16::from(from) + i16::from(delta_pitch);
                    if delta_pitch == 0 {
                        from_pitch = Some(current.pitch);
                    } else if i16::from(current.pitch) == target {
                        delta_pitch = 0;
                        from_pitch = Some(current.pitch);
                        achieved_any = true;
                    } else if current.pitch != from {
                        conflict = true;
                    }
                }
                let op = Op::MoveNote {
                    track_id,
                    clip_id,
                    note_id,
                    delta_tick,
                    delta_pitch,
                    from_start_tick,
                    from_pitch,
                };
                if conflict {
                    return Rebased::Conflict(op);
                }
                if achieved_any && delta_tick == 0 && delta_pitch == 0 {
                    warnings.push(already_applied_warning(&op, "音符位移目标"));
                }
                return Rebased::Apply(op);
            }
            Rebased::Apply(Op::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                from_start_tick,
                from_pitch,
            })
        }
        Op::ShiftClipNotes {
            track_id,
            clip_id,
            mut delta_tick,
            mut delta_pitch,
            mut from_min_start_tick,
            mut from_min_pitch,
        } => {
            // 与 MoveNote 同口径的分量三方（锚点 = 片段最小 start/pitch）：
            // 主线已达成同量平移的分量归零，改到第三位置维持冲突。
            let current = sim
                .clip_pool
                .get(&clip_id)
                .and_then(|clip| clip.content.notes())
                .filter(|notes| !notes.is_empty())
                .map(|notes| {
                    (
                        notes
                            .values()
                            .map(|note| note.start_tick)
                            .min()
                            .expect("non-empty"),
                        notes
                            .values()
                            .map(|note| note.pitch)
                            .min()
                            .expect("non-empty"),
                    )
                });
            if let Some((cur_start, cur_pitch)) = current {
                let mut conflict = false;
                let mut achieved_any = false;
                if let Some(from) = from_min_start_tick {
                    let target = i128::from(from) + i128::from(delta_tick);
                    if delta_tick == 0 {
                        from_min_start_tick = Some(cur_start);
                    } else if i128::from(cur_start) == target {
                        delta_tick = 0;
                        from_min_start_tick = Some(cur_start);
                        achieved_any = true;
                    } else if cur_start != from {
                        conflict = true;
                    }
                }
                if let Some(from) = from_min_pitch {
                    let target = i16::from(from) + delta_pitch;
                    if delta_pitch == 0 {
                        from_min_pitch = Some(cur_pitch);
                    } else if i16::from(cur_pitch) == target {
                        delta_pitch = 0;
                        from_min_pitch = Some(cur_pitch);
                        achieved_any = true;
                    } else if cur_pitch != from {
                        conflict = true;
                    }
                }
                let op = Op::ShiftClipNotes {
                    track_id,
                    clip_id,
                    delta_tick,
                    delta_pitch,
                    from_min_start_tick,
                    from_min_pitch,
                };
                if conflict {
                    return Rebased::Conflict(op);
                }
                if achieved_any && delta_tick == 0 && delta_pitch == 0 {
                    warnings.push(already_applied_warning(&op, "整片段平移目标"));
                }
                return Rebased::Apply(op);
            }
            Rebased::Apply(Op::ShiftClipNotes {
                track_id,
                clip_id,
                delta_tick,
                delta_pitch,
                from_min_start_tick,
                from_min_pitch,
            })
        }
        Op::ModifyNoteVelocity {
            track_id,
            clip_id,
            note_id,
            mut old_vel,
            new_vel,
        } => {
            if let Ok(current) = sim.note(&clip_id, &note_id)
                && achieved(&current.velocity, &mut old_vel, &new_vel)
            {
                warnings.push(already_applied_warning(
                    &Op::ModifyNoteVelocity {
                        track_id,
                        clip_id,
                        note_id,
                        old_vel,
                        new_vel,
                    },
                    "音符力度目标",
                ));
            }
            Rebased::Apply(Op::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id,
                old_vel,
                new_vel,
            })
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
            if let Ok(current) = sim.note(&clip_id, &note_id) {
                let merged = (
                    three_way(&current.start_tick, &old_start_tick, &new_start_tick),
                    three_way(
                        &current.duration_ticks,
                        &old_duration_ticks,
                        &new_duration_ticks,
                    ),
                );
                if let (Some(start), Some(duration)) = merged {
                    let op = Op::SetNoteTiming {
                        track_id,
                        clip_id,
                        note_id,
                        old_start_tick: current.start_tick,
                        old_duration_ticks: current.duration_ticks,
                        new_start_tick: start,
                        new_duration_ticks: duration,
                    };
                    if start == current.start_tick
                        && duration == current.duration_ticks
                        && (new_start_tick != old_start_tick
                            || new_duration_ticks != old_duration_ticks)
                    {
                        warnings.push(already_applied_warning(&op, "音符时序目标"));
                    }
                    return Rebased::Apply(op);
                }
                return Rebased::Conflict(Op::SetNoteTiming {
                    track_id,
                    clip_id,
                    note_id,
                    old_start_tick,
                    old_duration_ticks,
                    new_start_tick,
                    new_duration_ticks,
                });
            }
            Rebased::Apply(Op::SetNoteTiming {
                track_id,
                clip_id,
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_start_tick,
                new_duration_ticks,
            })
        }
        Op::SetRoutingGain {
            edge_id,
            mut old_gain_db,
            new_gain_db,
        } => {
            if let Some(original) = base_routing_edges.get(&edge_id)
                && let Some(current) = sim.routing_graph.edges.get(&edge_id)
                && (current.source_node != original.source_node
                    || current.destination_node != original.destination_node
                    || current.kind != original.kind
                    || current.source_lane != original.source_lane
                    || current.dest_lane != original.dest_lane)
            {
                note_slot_conflict(
                    conflict,
                    serde_json::json!({
                        "code": "proposalRoutingEdgeRetargeted",
                        "op": "SetRoutingGain",
                        "edgeId": edge_id.to_canonical_string(),
                        "sourceNode": current.source_node.to_canonical_string(),
                        "destinationNode": current.destination_node.to_canonical_string(),
                        "proposalSourceNode": original.source_node.to_canonical_string(),
                        "proposalDestinationNode": original.destination_node.to_canonical_string(),
                        "hint": "提案创建后主线把同一路由边身份改连到了别的端点/类型：拒绝把旧提案的增益静默落到新边上，请核对后重新提案",
                    }),
                );
                return Rebased::Conflict(Op::SetRoutingGain {
                    edge_id,
                    old_gain_db,
                    new_gain_db,
                });
            }
            if let Some(edge) = sim.routing_graph.edges.get(&edge_id)
                && achieved(&edge.gain_db, &mut old_gain_db, &new_gain_db)
            {
                warnings.push(already_applied_warning(
                    &Op::SetRoutingGain {
                        edge_id,
                        old_gain_db,
                        new_gain_db,
                    },
                    "路由增益目标",
                ));
            }
            Rebased::Apply(Op::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db,
            })
        }
        Op::SetDeviceName {
            track_id,
            device_id,
            mut old_name,
            new_name,
        } => {
            let current = sim.tracks.get(&track_id).and_then(|track| {
                track
                    .devices
                    .iter()
                    .find(|device| device.id == device_id)
                    .map(|device| device.name.clone())
            });
            if let Some(current) = current
                && achieved(&current, &mut old_name, &new_name)
            {
                warnings.push(already_applied_warning(
                    &Op::SetDeviceName {
                        track_id,
                        device_id,
                        old_name: old_name.clone(),
                        new_name: new_name.clone(),
                    },
                    "设备名目标",
                ));
            }
            Rebased::Apply(Op::SetDeviceName {
                track_id,
                device_id,
                old_name,
                new_name,
            })
        }
        Op::SetDeviceBypassed {
            track_id,
            device_id,
            mut old_bypassed,
            new_bypassed,
        } => {
            let current = sim.tracks.get(&track_id).and_then(|track| {
                track
                    .devices
                    .iter()
                    .find(|device| device.id == device_id)
                    .map(|device| device.bypassed)
            });
            if let Some(current) = current
                && achieved(&current, &mut old_bypassed, &new_bypassed)
            {
                warnings.push(already_applied_warning(
                    &Op::SetDeviceBypassed {
                        track_id,
                        device_id,
                        old_bypassed,
                        new_bypassed,
                    },
                    "设备旁通目标",
                ));
            }
            Rebased::Apply(Op::SetDeviceBypassed {
                track_id,
                device_id,
                old_bypassed,
                new_bypassed,
            })
        }
        Op::SetClipGain {
            clip_id,
            mut old_gain_db,
            new_gain_db,
        } => {
            let current = sim
                .clip_pool
                .get(&clip_id)
                .and_then(|clip| match &clip.content {
                    ClipContent::Audio { gain_db, .. } => Some(*gain_db),
                    _ => None,
                });
            if let Some(current) = current
                && achieved(&current, &mut old_gain_db, &new_gain_db)
            {
                warnings.push(already_applied_warning(
                    &Op::SetClipGain {
                        clip_id,
                        old_gain_db,
                        new_gain_db,
                    },
                    "片段增益目标",
                ));
            }
            Rebased::Apply(Op::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            })
        }
        Op::SetTimeSignature {
            mut old_time_signature,
            new_time_signature,
        } => {
            if achieved(
                &sim.time_signature,
                &mut old_time_signature,
                &new_time_signature,
            ) {
                warnings.push(already_applied_warning(
                    &Op::SetTimeSignature {
                        old_time_signature,
                        new_time_signature,
                    },
                    "拍号目标",
                ));
            }
            Rebased::Apply(Op::SetTimeSignature {
                old_time_signature,
                new_time_signature,
            })
        }
        Op::SetKeySignature {
            mut old_key_signature,
            new_key_signature,
        } => {
            if achieved(
                &sim.key_signature,
                &mut old_key_signature,
                &new_key_signature,
            ) {
                warnings.push(already_applied_warning(
                    &Op::SetKeySignature {
                        old_key_signature,
                        new_key_signature,
                    },
                    "调号目标",
                ));
            }
            Rebased::Apply(Op::SetKeySignature {
                old_key_signature,
                new_key_signature,
            })
        }
        Op::SetLyrics {
            old_lines,
            new_lines,
            lrc_text,
        } => {
            // LRC 形态是墙钟意图：按合并时（sim 当前）速度图重算 tick，
            // 保持歌词绝对时间；lines 形态是 tick 意图，原样落下（T-83）。
            // 重算失败（极端速度下 tick 溢出/不升序）不静默冻结：原样
            // 保留为冲突，模型层一致性校验会响亮拒绝合并。
            let retimed = match &lrc_text {
                Some(text) => match yeban_model::lyrics::parse_lrc(
                    text,
                    &sim.tempo(),
                    sim.audio_config.sample_rate.hz(),
                ) {
                    Ok(lines) if yeban_model::lyrics::validate_lyrics(&lines).is_ok() => lines,
                    _ => {
                        return Rebased::Conflict(Op::SetLyrics {
                            old_lines,
                            new_lines,
                            lrc_text,
                        });
                    }
                },
                None => new_lines.clone(),
            };
            let current = sim.lyrics.clone();
            if current == retimed && current != old_lines {
                // 主线已同值达成（含按新速度重算后的同值）。
                let op = Op::SetLyrics {
                    old_lines: current,
                    new_lines: retimed,
                    lrc_text,
                };
                warnings.push(already_applied_warning(&op, "歌词时间轴目标"));
                return Rebased::Apply(op);
            }
            if current != old_lines && current != retimed {
                // 主线把歌词改到第三值：真冲突，原样保留响亮拒绝。
                return Rebased::Conflict(Op::SetLyrics {
                    old_lines,
                    new_lines,
                    lrc_text,
                });
            }
            if retimed != new_lines {
                let ticks = |lines: &[yeban_model::lyrics::LyricLine]| {
                    lines
                        .iter()
                        .take(16)
                        .map(|line| line.start_tick)
                        .collect::<Vec<_>>()
                };
                warnings.push(serde_json::json!({
                    "code": "proposalLyricsRetimed",
                    "op": "SetLyrics",
                    "lineCount": retimed.len(),
                    "proposalTicks": ticks(&new_lines),
                    "appliedTicks": ticks(&retimed),
                    "ticksTruncated": retimed.len() > 16,
                    "hint": "提案的 lrcText 歌词按墙钟秒保持绝对时间：主线速度已变更，合并已按当前速度图重算歌词 tick（proposalTicks → appliedTicks），不是按提案时速度冻结落下；若本意是固定 tick 请改用 lines 形态重提",
                }));
            }
            Rebased::Apply(Op::SetLyrics {
                old_lines: current,
                new_lines: retimed,
                lrc_text,
            })
        }
        // ---- slot 寻址：按作者时设备身份改指（ISS-MYA9E3OO-1DBE37） ----
        Op::SetParam {
            target,
            mut old_val,
            new_val,
        } => {
            let target = resolve_target(sim, chains, warnings, conflict, "SetParam", target);
            if let AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } = target
            {
                let current = sim
                    .tracks
                    .get(&track_id)
                    .and_then(|track| track.devices.get(slot_index))
                    .and_then(|device| device.params.get(param_index))
                    .map(|param| param.value);
                if let Some(current) = current
                    && achieved(&current, &mut old_val, &new_val)
                {
                    warnings.push(already_applied_warning(
                        &Op::SetParam {
                            target,
                            old_val,
                            new_val,
                        },
                        "设备参数目标",
                    ));
                }
            }
            Rebased::Apply(Op::SetParam {
                target,
                old_val,
                new_val,
            })
        }
        Op::MoveDevice {
            track_id,
            from_slot,
            to_slot,
        } => {
            let applied_from = resolve_slot(
                sim,
                chains,
                warnings,
                conflict,
                "MoveDevice",
                track_id,
                from_slot,
            );
            if let Some(chain) = chains.get_mut(&track_id)
                && from_slot < chain.len()
                && to_slot < chain.len()
            {
                let moved = chain.remove(from_slot);
                chain.insert(to_slot, moved);
            }
            Rebased::Apply(Op::MoveDevice {
                track_id,
                from_slot: applied_from,
                to_slot,
            })
        }
        Op::SetDeviceParams {
            track_id,
            slot_index,
            device_id,
            old_params,
            new_params,
        } => {
            let found = sim.tracks.get(&track_id).and_then(|track| {
                track
                    .devices
                    .iter()
                    .position(|device| device.id == device_id)
            });
            let applied_slot = match found {
                Some(applied) => {
                    if applied != slot_index {
                        warnings.push(serde_json::json!({
                            "code": "proposalSlotRetargeted",
                            "op": "SetDeviceParams",
                            "trackId": track_id.to_canonical_string(),
                            "deviceId": device_id.to_canonical_string(),
                            "proposalSlot": slot_index,
                            "appliedSlot": applied,
                            "hint": "提案创建后主线插入/移动了设备：该 slot 寻址已按设备身份改指回原设备当前所在的 slot，不是按旧下标落到另一台设备上",
                        }));
                    }
                    applied
                }
                None => {
                    note_slot_conflict(
                        conflict,
                        serde_json::json!({
                            "code": "proposalSlotTargetGone",
                            "op": "SetDeviceParams",
                            "trackId": track_id.to_canonical_string(),
                            "deviceId": device_id.to_canonical_string(),
                            "proposalSlot": slot_index,
                            "hint": "提案 slot 寻址的原设备已被主线移除：拒绝把编辑落到现在占据该 slot 的另一台设备上，请拒绝该提案后按当前设备链重新提案",
                        }),
                    );
                    slot_index
                }
            };
            Rebased::Apply(Op::SetDeviceParams {
                track_id,
                slot_index: applied_slot,
                device_id,
                old_params,
                new_params,
            })
        }
        Op::AddTrack { track, index } => {
            chains.insert(
                track.id,
                track.devices.iter().map(|device| device.id).collect(),
            );
            Rebased::Apply(Op::AddTrack { track, index })
        }
        other => Rebased::Apply(other),
    }
}

/// rebase 后旧值 == 新值的 op（目标已被主线达成）：施加与否无区别，
/// 丢弃以免污染合并提交的撤销游标推导。
pub(crate) fn is_noop(op: &Op) -> bool {
    match op {
        Op::SetTempo { old_bpm, new_bpm } => old_bpm == new_bpm,
        Op::SetTempoPoint {
            old_bpm, new_bpm, ..
        } => old_bpm == new_bpm,
        Op::SetClipName {
            old_name, new_name, ..
        }
        | Op::SetTrackName {
            old_name, new_name, ..
        }
        | Op::SetDeviceName {
            old_name, new_name, ..
        } => old_name == new_name,
        Op::SetTrackMute {
            old_mute, new_mute, ..
        } => old_mute == new_mute,
        Op::SetTrackSolo {
            old_solo, new_solo, ..
        }
        | Op::SetClipPlacementSolo {
            old_solo, new_solo, ..
        } => old_solo == new_solo,
        Op::SetTrackColor {
            old_color,
            new_color,
            ..
        } => old_color == new_color,
        Op::SetClipPlacementDuration {
            old_duration_ticks,
            new_duration_ticks,
            ..
        } => old_duration_ticks == new_duration_ticks,
        Op::SetClipPlacementMuted {
            old_muted,
            new_muted,
            ..
        } => old_muted == new_muted,
        Op::SetClipPlacementSourceStart {
            old_source_start_samples,
            new_source_start_samples,
            ..
        } => old_source_start_samples == new_source_start_samples,
        Op::MoveNote {
            delta_tick,
            delta_pitch,
            ..
        } => *delta_tick == 0 && *delta_pitch == 0,
        Op::ModifyNoteVelocity {
            old_vel, new_vel, ..
        } => old_vel == new_vel,
        Op::SetNoteTiming {
            old_start_tick,
            old_duration_ticks,
            new_start_tick,
            new_duration_ticks,
            ..
        } => old_start_tick == new_start_tick && old_duration_ticks == new_duration_ticks,
        Op::SetRoutingGain {
            old_gain_db,
            new_gain_db,
            ..
        } => old_gain_db == new_gain_db,
        Op::SetDeviceBypassed {
            old_bypassed,
            new_bypassed,
            ..
        } => old_bypassed == new_bypassed,
        Op::SetClipGain {
            old_gain_db,
            new_gain_db,
            ..
        } => old_gain_db == new_gain_db,
        Op::SetTimeSignature {
            old_time_signature,
            new_time_signature,
        } => old_time_signature == new_time_signature,
        Op::SetKeySignature {
            old_key_signature,
            new_key_signature,
        } => old_key_signature == new_key_signature,
        Op::SetTransportConfig {
            old_config,
            new_config,
        } => old_config == new_config,
        Op::SetAudioConfig {
            old_config,
            new_config,
        } => old_config == new_config,
        Op::SetAutomationLane {
            old_lane, new_lane, ..
        } => old_lane.as_ref() == Some(new_lane),
        Op::SetSection {
            old_section,
            new_section,
            ..
        } => old_section.as_ref() == Some(new_section),
        Op::SetScene {
            old_scene,
            new_scene,
            ..
        } => old_scene.as_ref() == Some(new_scene),
        Op::SetAutomationPoint {
            old_point,
            new_point,
            ..
        } => old_point.as_ref() == Some(new_point),
        Op::SetTrackPreset {
            old_preset,
            new_preset,
            ..
        } => old_preset == new_preset,
        Op::SetLyrics {
            old_lines,
            new_lines,
            ..
        } => old_lines == new_lines,
        Op::SetParam {
            old_val, new_val, ..
        } => old_val == new_val,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::{OpOrigin, StampedOp, TrackKind};

    use crate::domain::proposal::ProposalStatus;

    fn snapshot_with_op(proposal_id: EntityId, op: Op) -> Proposal {
        Proposal {
            id: proposal_id,
            branch: "ai/proposal-rebase-test".to_owned(),
            kind: "notes",
            title: "test".to_owned(),
            description: "test".to_owned(),
            status: ProposalStatus::Open,
            base_commit: EntityId::new(),
            base_undone: 0,
            head_commit: EntityId::new(),
            merge_commit: None,
            ops: vec![StampedOp {
                origin: OpOrigin::McpProposal {
                    proposal_id,
                    agent_name: "test".to_owned(),
                },
                timestamp: 0,
                op,
            }],
            created_at: 0,
            created_seq: 0,
            resolved_at: None,
            resolution: None,
            base_device_chains: BTreeMap::new(),
            base_routing_edges: BTreeMap::new(),
            base_clip_note_ids: BTreeMap::new(),
            base_transform_clip_ids: BTreeSet::new(),
            target_disclosures: Vec::new(),
        }
    }

    #[test]
    fn stale_same_value_proposal_conflicts_instead_of_false_success() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = {
            let master = project.master_bus_track_id;
            let track = project
                .tracks
                .values_mut()
                .find(|track| track.id != master && track.kind == TrackKind::Midi)
                .expect("midi track");
            track.mute = false;
            track.id
        };
        let proposal_id = EntityId::new();
        // 旧存档/同值提案：作者时就是 no-op（true -> true），主线随后改反为 false。
        let stale = snapshot_with_op(
            proposal_id,
            Op::SetTrackMute {
                track_id,
                old_mute: true,
                new_mute: true,
            },
        );
        let outcome = rebase_merge_ops(&project, &stale, true);
        assert_eq!(
            outcome.ops.len(),
            1,
            "stale no-op must be kept so merge probe rejects loudly: {:?}",
            outcome.warnings
        );
        let mut probe = project.clone();
        assert!(
            outcome.ops[0].apply(&mut probe).is_err(),
            "kept stale no-op must fail current-state precondition"
        );

        // 主线仍等于新值时同值提案是安全 no-op：丢弃并披露，不静默。
        project.tracks.get_mut(&track_id).expect("track").mute = true;
        let satisfied = rebase_merge_ops(&project, &stale, true);
        assert!(satisfied.ops.is_empty(), "{:?}", satisfied.warnings);
        assert!(
            satisfied
                .warnings
                .iter()
                .any(|warning| warning["code"] == "proposalAlreadyApplied"),
            "safe no-op drop must disclose: {:?}",
            satisfied.warnings
        );
    }

    #[test]
    fn achieved_mainline_value_still_drops_with_warning() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = {
            let master = project.master_bus_track_id;
            let track = project
                .tracks
                .values_mut()
                .find(|track| track.id != master && track.kind == TrackKind::Midi)
                .expect("midi track");
            track.solo = true;
            track.id
        };
        let proposal_id = EntityId::new();
        let achieved = snapshot_with_op(
            proposal_id,
            Op::SetTrackSolo {
                track_id,
                old_solo: false,
                new_solo: true,
            },
        );
        let outcome = rebase_merge_ops(&project, &achieved, true);
        assert!(outcome.ops.is_empty(), "{:?}", outcome.warnings);
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning["code"] == "proposalAlreadyApplied"),
            "achieved drop must disclose: {:?}",
            outcome.warnings
        );
    }
}

#[cfg(test)]
mod duplicate_set_track_name_tests {
    use super::duplicate_set_track_name_conflict;
    use yeban_model::{EntityId, Op};

    fn rename(track_id: EntityId, old_name: &str, new_name: &str) -> Op {
        Op::SetTrackName {
            track_id,
            old_name: old_name.to_owned(),
            new_name: new_name.to_owned(),
        }
    }

    #[test]
    fn same_track_double_rename_in_proposal_conflicts() {
        let track = EntityId::new();
        let other = EntityId::new();
        // Legacy proposal shape from the issue: chained old/new names.
        let conflict = duplicate_set_track_name_conflict(&[
            rename(track, "Alpha", "First"),
            rename(track, "First", "Second"),
        ])
        .expect("same-track double rename must conflict at merge");
        assert_eq!(conflict["code"], "duplicateSetTrackNameTarget");
        assert_eq!(conflict["trackId"], track.to_canonical_string());
        assert_eq!(conflict["firstOpIndex"], 0);
        assert_eq!(conflict["opIndex"], 1);
        assert_eq!(conflict["firstName"], "First");
        assert_eq!(conflict["name"], "Second");

        // Nested batches are flattened before judging.
        let nested = duplicate_set_track_name_conflict(&[Op::Batch {
            ops: vec![
                rename(track, "Alpha", "First"),
                rename(track, "First", "Second"),
            ],
            description: "legacy".to_owned(),
        }]);
        assert!(nested.is_some(), "nested double rename must conflict");

        // Two tracks swapping names stays legal.
        assert!(
            duplicate_set_track_name_conflict(&[
                rename(track, "Alpha", "Beta"),
                rename(other, "Beta", "Alpha"),
            ])
            .is_none()
        );
    }
}
