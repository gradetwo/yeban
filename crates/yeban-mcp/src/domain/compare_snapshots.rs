//! `compare_song_snapshots` —— Songmap A/B 快照 Diff（设计稿 §8.3，Phase 2）。

use serde::Deserialize as _;
use std::collections::{BTreeMap, BTreeSet};

use crate::output_schema::{
    BarDiff, BarRow, BestMatch, Change, DetectedAnomaly, DiffSummary, MetaChanges, RepeatedPassage,
    RepetitionChanges, SongOverview, SongOverviewDiff, StructuralChanges,
};
use crate::tools::ToolCall;

use super::error::Fault;
use super::{Domain, PendingDisclosure, Plan, pending_proposals_value};

/// 快照形状非法时的 `data.reason`（缺字段、类型错、行键重复、小节号为 0）。
pub const INVALID_SNAPSHOT_REASON: &str = "invalidSnapshot";

/// 两版快照不可比时的 `data.reason`（版本不等、频段定义不等、拍级快照）。
pub const SNAPSHOT_MISMATCH_REASON: &str = "snapshotMismatch";

/// 读一份快照实参：缺失或形状非法 ⇒ `INVALID_PARAMETER_RANGE`。
fn arg_snapshot(call: &ToolCall, name: &str) -> Result<SongOverview, Fault> {
    let Some(value) = call.arguments.get(name) else {
        return Err(fault_json!(invalid_param, format!(
                "`{name}` 是必填参数：须给一份 `get_song_overview` 的 `data`（SongOverview，schema 1.1）"
            ), "reason": INVALID_SNAPSHOT_REASON,
                "snapshot": name,
                "detail": "missing required argument",));
    };
    SongOverview::deserialize(value).map_err(|error| {
        fault_json!(invalid_param, format!("`{name}` 不是一份合法的 SongOverview：{error}"), "reason": INVALID_SNAPSHOT_REASON,
                "snapshot": name,
                "detail": error.to_string(),)
    })
}

/// 单份快照的行键校验：小节号 ≥ 1、行键唯一。
fn validate_snapshot(overview: &SongOverview, name: &str) -> Result<(), Fault> {
    let mut seen = BTreeSet::new();
    for row in &overview.bar_series {
        if row.bar == 0 {
            return Err(
                fault_json!(invalid_param, "`bar_series` 里小节号必须 ≥ 1", "reason": INVALID_SNAPSHOT_REASON,
                    "snapshot": name,
                    "detail": "bar must be >= 1, got 0",),
            );
        }
        if !seen.insert(row.bar) {
            return Err(
                fault_json!(invalid_param, format!("`bar_series` 里小节号 {} 出现了两次", row.bar), "reason": INVALID_SNAPSHOT_REASON,
                    "snapshot": name,
                    "detail": format!("duplicate bar {}", row.bar),),
            );
        }
    }
    Ok(())
}

/// 两版快照的可比性检查：版本相等、频段定义相等、均为小节级。
fn check_compatible(a: &SongOverview, b: &SongOverview) -> Result<(), Fault> {
    match (&a.project_id, &b.project_id) {
        (Some(a_id), Some(b_id)) if a_id == b_id => {}
        (Some(a_id), Some(b_id)) => {
            return Err(
                fault_json!(invalid_param, format!("两版快照来自不同工程：A 是 {a_id:?}，B 是 {b_id:?}"), "reason": SNAPSHOT_MISMATCH_REASON,
                    "field": "project_id",
                    "detail": "snapshots come from different projects",
                    "snapshot_a": a_id,
                    "snapshot_b": b_id,),
            );
        }
        _ => {
            return Err(
                fault_json!(invalid_param, "快照缺少工程身份（project_id），无法证明两份快照来自同一工程；\
                 请用当前版本重新采集两份快照", "reason": SNAPSHOT_MISMATCH_REASON,
                    "field": "project_id",
                    "detail": "snapshot is missing project_id; cannot prove they belong to the same project",
                    "snapshot_a": a.project_id,
                    "snapshot_b": b.project_id,),
            );
        }
    }
    if a.schema_version != b.schema_version {
        return Err(fault_json!(invalid_param, format!(
                "两版快照的 schema_version 必须相等：A 是 {:?}，B 是 {:?}",
                a.schema_version, b.schema_version
            ), "reason": SNAPSHOT_MISMATCH_REASON,
                "field": "schema_version",
                "detail": format!(
                    "snapshot_a schema_version is {:?} but snapshot_b is {:?}",
                    a.schema_version, b.schema_version
                ),));
    }
    if a.band_definitions_hz != b.band_definitions_hz {
        return Err(
            fault_json!(invalid_param, "两版快照的 band_definitions_hz 必须相等（频段定义不同时 8 列的含义不同）", "reason": SNAPSHOT_MISMATCH_REASON,
                "field": "band_definitions_hz",
                "detail": "band definitions differ between snapshots",),
        );
    }
    let a_beat = a.bar_series.iter().any(|row| row.beat.is_some());
    let b_beat = b.bar_series.iter().any(|row| row.beat.is_some());
    if a_beat || b_beat {
        return Err(
            fault_json!(invalid_param, "Diff 只比小节级快照（设计稿 §11）：拍级快照请先取小节级总览再比", "reason": SNAPSHOT_MISMATCH_REASON,
                "field": "resolution",
                "detail": "beat-level snapshots are not diffed (design §11: bar-level Diff only)",),
        );
    }
    Ok(())
}

/// 两值不等时给出一对 `Change`，相等时给 `None`（`meta_changes` 只含变化项）。
fn change_if_diff<T: PartialEq>(from: T, to: T) -> Option<Change<T>> {
    if from == to {
        None
    } else {
        Some(Change { from, to })
    }
}

/// 集合三分：`(只在 B 里的， 只在 A 里的， 两版都有的)`（预计算键免去 O(N log N) 比较期重复分配）。
fn partition_by<T: Clone, K: Ord>(
    a: &[T],
    b: &[T],
    key: impl Fn(&T) -> K,
) -> (Vec<T>, Vec<T>, Vec<T>) {
    let mut a_sorted: Vec<(K, &T)> = a.iter().map(|x| (key(x), x)).collect();
    let mut b_sorted: Vec<(K, &T)> = b.iter().map(|x| (key(x), x)).collect();
    a_sorted.sort_by(|left, right| left.0.cmp(&right.0));
    b_sorted.sort_by(|left, right| left.0.cmp(&right.0));
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut unchanged = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < a_sorted.len() && j < b_sorted.len() {
        match a_sorted[i].0.cmp(&b_sorted[j].0) {
            std::cmp::Ordering::Less => {
                removed.push(a_sorted[i].1.clone());
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                added.push(b_sorted[j].1.clone());
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                unchanged.push(a_sorted[i].1.clone());
                i += 1;
                j += 1;
            }
        }
    }
    while i < a_sorted.len() {
        removed.push(a_sorted[i].1.clone());
        i += 1;
    }
    while j < b_sorted.len() {
        added.push(b_sorted[j].1.clone());
        j += 1;
    }
    (added, removed, unchanged)
}

/// 两版都有的某一小节的差值（Δ = B − A；全精度，与 `get_song_overview` 同口径，T-70）。
fn diff_row(a: &BarRow, b: &BarRow) -> BarDiff {
    let tension_delta = b.tension - a.tension;
    let valence_hue_delta = b.valence_hue - a.valence_hue;
    let lufs_short_delta = b.lufs_short - a.lufs_short;
    let lufs_momentary_max_delta = b.lufs_momentary_max - a.lufs_momentary_max;
    let score_dyn_delta = b.score_dyn - a.score_dyn;
    let envelope_lo_delta = match (a.envelope_lo, b.envelope_lo) {
        (Some(x), Some(y)) => Some(y - x),
        _ => None,
    };
    let envelope_hi_delta = match (a.envelope_hi, b.envelope_hi) {
        (Some(x), Some(y)) => Some(y - x),
        _ => None,
    };
    let target_deviation_delta = b.target_deviation - a.target_deviation;
    let density_pitched_onsets_per_beat_delta =
        b.density_pitched_onsets_per_beat - a.density_pitched_onsets_per_beat;
    let density_pitched_duty_delta = b.density_pitched_duty - a.density_pitched_duty;
    let density_perc_onsets_per_beat_delta =
        b.density_perc_onsets_per_beat - a.density_perc_onsets_per_beat;
    let mut bands_tilted_db_delta = [0.0; 8];
    for (index, slot) in bands_tilted_db_delta.iter_mut().enumerate() {
        *slot = b.bands_tilted_db[index] - a.bands_tilted_db[index];
    }
    let section_changed = a.section != b.section;
    let changed = section_changed
        || tension_delta != 0.0
        || valence_hue_delta != 0.0
        || lufs_short_delta != 0.0
        || lufs_momentary_max_delta != 0.0
        || score_dyn_delta != 0.0
        || envelope_lo_delta.is_some_and(|delta| delta != 0.0)
        || envelope_hi_delta.is_some_and(|delta| delta != 0.0)
        || a.envelope_lo.is_some() != b.envelope_lo.is_some()
        || a.envelope_hi.is_some() != b.envelope_hi.is_some()
        || target_deviation_delta != 0.0
        || density_pitched_onsets_per_beat_delta != 0.0
        || density_pitched_duty_delta != 0.0
        || density_perc_onsets_per_beat_delta != 0.0
        || bands_tilted_db_delta.iter().any(|delta| *delta != 0.0);
    BarDiff {
        bar: b.bar,
        beat: b.beat,
        section: b.section.clone(),
        section_from: if section_changed {
            Some(a.section.clone())
        } else {
            None
        },
        tension_delta,
        valence_hue_delta,
        lufs_short_delta,
        lufs_momentary_max_delta,
        score_dyn_delta,
        envelope_lo_delta,
        envelope_lo_present: [a.envelope_lo.is_some(), b.envelope_lo.is_some()],
        envelope_hi_delta,
        envelope_hi_present: [a.envelope_hi.is_some(), b.envelope_hi.is_some()],
        target_deviation_delta,
        density_pitched_onsets_per_beat_delta,
        density_pitched_duty_delta,
        density_perc_onsets_per_beat_delta,
        bands_tilted_db_delta,
        changed,
    }
}

/// 两版快照的 Diff（纯函数：调用前须先过 `validate_snapshot` +
#[must_use]
pub fn diff_overviews(a: &SongOverview, b: &SongOverview) -> SongOverviewDiff {
    let meta_changes = MetaChanges {
        total_bars: change_if_diff(a.song_meta.total_bars, b.song_meta.total_bars),
        duration_sec: change_if_diff(a.song_meta.duration_sec, b.song_meta.duration_sec),
        base_bpm: change_if_diff(a.song_meta.base_bpm, b.song_meta.base_bpm),
        key_signature: change_if_diff(
            a.song_meta.key_signature.clone(),
            b.song_meta.key_signature.clone(),
        ),
        time_signature: change_if_diff(
            a.song_meta.time_signature.clone(),
            b.song_meta.time_signature.clone(),
        ),
        profile: change_if_diff(a.song_meta.profile.clone(), b.song_meta.profile.clone()),
    };
    let map_a: BTreeMap<u64, &BarRow> = a.bar_series.iter().map(|row| (row.bar, row)).collect();
    let map_b: BTreeMap<u64, &BarRow> = b.bar_series.iter().map(|row| (row.bar, row)).collect();
    let mut bar_diffs = Vec::new();
    let mut bars_added = Vec::new();
    let mut bars_removed = Vec::new();
    let mut bars_changed = 0u64;
    let mut max_abs_tension_delta = 0.0f64;
    let mut max_abs_lufs_delta = 0.0f64;
    let mut max_abs_band_delta_db = 0.0f64;
    for (&bar, row_b) in &map_b {
        match map_a.get(&bar) {
            Some(row_a) => {
                let diff = diff_row(row_a, row_b);
                if diff.changed {
                    bars_changed += 1;
                }
                max_abs_tension_delta = max_abs_tension_delta.max(diff.tension_delta.abs());
                max_abs_lufs_delta = max_abs_lufs_delta.max(diff.lufs_short_delta.abs());
                max_abs_band_delta_db = max_abs_band_delta_db.max(
                    diff.bands_tilted_db_delta
                        .iter()
                        .fold(0.0f64, |max, delta| max.max(delta.abs())),
                );
                bar_diffs.push(diff);
            }
            None => bars_added.push(bar),
        }
    }
    for &bar in map_a.keys() {
        if !map_b.contains_key(&bar) {
            bars_removed.push(bar);
        }
    }
    let (anomalies_added, anomalies_removed, anomalies_unchanged) = partition_by(
        &a.structural_summary.detected_anomalies,
        &b.structural_summary.detected_anomalies,
        |anomaly: &DetectedAnomaly| {
            (
                anomaly.bars,
                anomaly.anomaly_type.clone(),
                anomaly.description.clone(),
            )
        },
    );
    let (best_matches_added, best_matches_removed, best_matches_unchanged) = partition_by(
        &a.repetition.best_matches,
        &b.repetition.best_matches,
        |best: &BestMatch| (best.bar_a, best.bar_b, best.similarity.to_bits()),
    );
    let (repeated_passages_added, repeated_passages_removed, repeated_passages_unchanged) =
        partition_by(
            &a.repetition.repeated_passages,
            &b.repetition.repeated_passages,
            |passage: &RepeatedPassage| {
                (
                    passage.bars,
                    passage.source_bars,
                    passage.mean_similarity.to_bits(),
                )
            },
        );
    SongOverviewDiff {
        schema_version: b.schema_version.clone(),
        snapshot_a: a.song_meta.clone(),
        snapshot_b: b.song_meta.clone(),
        meta_changes,
        summary: DiffSummary {
            bars_compared: bar_diffs.len() as u64,
            bars_added: bars_added.len() as u64,
            bars_removed: bars_removed.len() as u64,
            bars_changed,
            max_abs_tension_delta,
            max_abs_lufs_delta,
            max_abs_band_delta_db,
        },
        bar_diffs,
        bars_added,
        bars_removed,
        anomalies_added,
        anomalies_removed,
        anomalies_unchanged,
        repetition_changes: RepetitionChanges {
            mechanical_index_delta: b.repetition.mechanical_index - a.repetition.mechanical_index,
            best_matches_added,
            best_matches_removed,
            best_matches_unchanged,
            repeated_passages_added,
            repeated_passages_removed,
            repeated_passages_unchanged,
        },
        structural_changes: StructuralChanges {
            climax_bar: change_if_diff(
                a.structural_summary.climax_bar,
                b.structural_summary.climax_bar,
            ),
            climax_tension_delta: b.structural_summary.climax_tension
                - a.structural_summary.climax_tension,
            dynamic_range_lu_delta: b.structural_summary.dynamic_range_lu
                - a.structural_summary.dynamic_range_lu,
        },
        project_state_change: if a.project_state != b.project_state {
            Some(Change {
                from: a.project_state.clone(),
                to: b.project_state.clone(),
            })
        } else {
            None
        },
    }
}

/// 校验两份快照并按同一口径求 Diff（GUI 与 `compare_song_snapshots` 共用）。
pub fn compare_snapshots(a: &SongOverview, b: &SongOverview) -> Result<SongOverviewDiff, Fault> {
    validate_snapshot(a, "snapshot_a")?;
    validate_snapshot(b, "snapshot_b")?;
    check_compatible(a, b)?;
    Ok(diff_overviews(a, b))
}

/// 快照自带的 `pendingProposals` 披露（`get_song_overview` 附加）：
/// 只认 count > 0 的对象形状，其余视为无披露。
fn snapshot_pending(call: &ToolCall, name: &str) -> Option<serde_json::Value> {
    let pending = call.arguments.get(name)?.get("pendingProposals")?;
    let count = pending.get("count")?.as_u64()?;
    (count > 0).then(|| pending.clone())
}

/// `compare_song_snapshots` 的只读规划（不要求活跃工程、不调 provider）。
/// ISS-MY7VJDTQ-D6E3D5: Diff 只比主分支快照，未合并提案不在数值里——
/// 快照自带披露与当前会话未合并提案任一存在时，顶层附
/// `pendingProposals {snapshotA?, snapshotB?, current?, note}`，无则缺席
/// （与 query/export/save 的「有才披露」同口径）。
pub fn plan_compare_song_snapshots(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let a = arg_snapshot(call, "snapshot_a")?;
    let b = arg_snapshot(call, "snapshot_b")?;
    let diff = compare_snapshots(&a, &b)?;
    let mut data = serde_json::to_value(diff).map_err(|error| {
        Fault::io_msg(format!("Diff 序列化失败（实现级状况，不应发生）: {error}"))
    })?;
    let snapshot_a = snapshot_pending(call, "snapshot_a");
    let snapshot_b = snapshot_pending(call, "snapshot_b");
    let current = pending_proposals_value(domain, PendingDisclosure::NoSave);
    if snapshot_a.is_some() || snapshot_b.is_some() || current.is_some() {
        let mut pending = serde_json::Map::new();
        if let Some(value) = snapshot_a {
            pending.insert("snapshotA".to_owned(), value);
        }
        if let Some(value) = snapshot_b {
            pending.insert("snapshotB".to_owned(), value);
        }
        if let Some(value) = current {
            pending.insert("current".to_owned(), value);
        }
        pending.insert(
            "note".to_owned(),
            serde_json::Value::from(
                "本 Diff 只比两份主分支快照，未合并提案未计入数值；\
                 snapshotA/snapshotB 为采集快照时的披露，current 为当前会话未合并提案。",
            ),
        );
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "pendingProposals".to_owned(),
                serde_json::Value::Object(pending),
            );
        }
    }
    Ok(Plan::CompareSongSnapshots { data })
}
