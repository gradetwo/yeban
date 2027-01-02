//! 导出区间寻址（ISS-MY9ZPVUY-F1C0BF）：`startTick`/`endTick` 与
//! `sectionId`/`sectionName` 的**唯一**解析点，`export_midi` /
//! `export_musicxml`（含 cue sheet）/ `export_stems` / `render_master`
//! 共用同一口径，⛔ 不各写一份。
//!
//! 语义：区间左闭右开 `[start, end)`；`sectionId`/`sectionName` 解析为
//! 该 section 的 `[start_tick, end_tick)` 并在回执里回显 section 身份；
//! section 与显式 `startTick`/`endTick` 混给响亮拒绝（不静默取一）。
//! MIDI/MusicXML/cue 导出经 [`slice_project`] 把工程克隆裁剪平移到
//! tick 0 起点再走既有共享映射；stems/render 只把解析出的 tick 注入
//! 既有区间参数。

use std::collections::BTreeMap;
use std::str::FromStr;

use serde_json::{Map, Value, json};

use yeban_model::EntityId;
use yeban_model::project::{ClipContent, YebanProjectV1};

use super::error::Fault;
use crate::locale::{Locale, Msg};

/// 一次已解析的导出区间。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportRange {
    /// 区间起点 tick（含）。
    pub start_tick: u64,
    /// 区间终点 tick（不含）；`None` = 到内容末端。
    pub end_tick: Option<u64>,
    /// section 寻址时的 `(id, name)`；纯 tick 区间为 `None`。
    pub section: Option<(EntityId, String)>,
}

impl ExportRange {
    /// 回执回显形状（各导出工具共用）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "startTick": self.start_tick,
            "endTick": self.end_tick,
        });
        if let Some((id, name)) = &self.section {
            value["sectionId"] = Value::from(id.to_canonical_string());
            value["sectionName"] = Value::from(name.clone());
        }
        value
    }
}

/// T-FIX-2020754: 导出内容末 tick 与时长（midi/musicxml 回执共用同一
/// 定义）：摆放末与段落末取最大；`durationSeconds` 为 endTick 经 tempo
/// map 积分（与 render 同口径）。区间导出时入参是切片后工程，口径不变。
#[must_use]
pub fn content_end_tick_and_seconds(project: &YebanProjectV1) -> (u64, f64) {
    let placement_end = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|placement| {
            let clip_end = placement
                .start_tick
                .saturating_add(placement.duration_ticks);
            // ISS-MYCRI7S9-BDE241: also include MIDI note ends extending past placement end.
            let note_end = project
                .clip_pool
                .get(&placement.clip_id)
                .and_then(|entry| match &entry.content {
                    ClipContent::Midi { notes } => notes
                        .values()
                        .map(|n| {
                            placement
                                .start_tick
                                .saturating_add(n.start_tick)
                                .saturating_add(n.duration_ticks)
                        })
                        .max(),
                    ClipContent::Audio { .. } => None,
                })
                .unwrap_or(0);
            clip_end.max(note_end)
        })
        .max()
        .unwrap_or(0);
    let section_end = project
        .sections
        .values()
        .map(|section| section.end_tick)
        .max()
        .unwrap_or(0);
    let end_tick = placement_end.max(section_end);
    let seconds = project
        .tempo()
        .micros_at_tick(end_tick, yeban_model::PPQ)
        .map_or(0.0, |micros| micros as f64 / 1_000_000.0);
    (end_tick, seconds)
}

fn parse_tick(arguments: &Map<String, Value>, name: &str) -> Result<Option<u64>, Fault> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
            Fault::invalid_param(
                format!("`{name}` 必须是 ≥ 0 的整数 tick，实际收到 {number}"),
                json!({ "field": name, "reason": "invalidRangeTick", "received": number }),
            )
        }),
        Some(other) => Err(Fault::invalid_param(
            format!("`{name}` 必须是 ≥ 0 的整数 tick，实际收到 {other}"),
            json!({ "field": name, "reason": "invalidRangeTick", "received": other }),
        )),
    }
}

/// Reject `startTick`/`endTick` beyond `MAX_TIMELINE_TICK` for MIDI/MusicXML export
/// (`ISS-MYBXA3SD-0083A8`), keeping `render_master`'s separate saturation-disclosure
/// contract (`t2020632_out_of_range_disclosure`) intact.
pub fn enforce_timeline_tick_bounds(range: &ExportRange) -> Result<(), Fault> {
    let max_tick = yeban_model::project::MAX_TIMELINE_TICK;
    for (field, tick) in [
        ("startTick", Some(range.start_tick)),
        ("endTick", range.end_tick),
    ] {
        if let Some(tick) = tick
            && tick > max_tick
        {
            return Err(Fault::invalid_param(
                format!("`{field}` 越界: {tick} > {max_tick}（工程时间轴上限）"),
                json!({
                    "field": field,
                    "reason": "rangeTickOutOfBounds",
                    "received": tick,
                    "max": max_tick,
                    "hint": format!("tick 须在 0..={max_tick} 内（960 PPQ）；省略 endTick 可导出到内容末端"),
                }),
            ));
        }
    }
    Ok(())
}

/// 当请求区间 `endTick` 超出工程内容末端时构造非阻断告警（`export_midi` /
/// `export_musicxml` 共用，与渲染侧 `renderRangeClampedToContentEnd` 同纪律：
/// 不静默截断，明示请求值与实际内容末端）。
#[must_use]
pub fn clamped_to_content_end_warning(range: &ExportRange, content_end_tick: u64) -> Option<Value> {
    let requested_end = range.end_tick?;
    if requested_end <= content_end_tick {
        return None;
    }
    Some(json!({
        "code": "exportRangeClampedToContentEnd",
        "severity": "warning",
        "blocking": false,
        "field": "endTick",
        "requestedEndTick": requested_end,
        "effectiveEndTick": content_end_tick,
        "clampedTicks": requested_end.saturating_sub(content_end_tick),
        "message": format!(
            "导出区间 endTick={requested_end} 超出工程内容末端 {content_end_tick}，实际只导出到内容末端 {content_end_tick}（裁减 {} tick）",
            requested_end.saturating_sub(content_end_tick)
        ),
    }))
}

/// 解析区间选择器；四键全缺 ⇒ `Ok(None)`（全工程导出，旧行为逐位不变）。
pub fn resolve(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    locale: Locale,
) -> Result<Option<ExportRange>, Fault> {
    let start = parse_tick(arguments, "startTick")?;
    let end = parse_tick(arguments, "endTick")?;
    let section_id_raw = match arguments.get("sectionId") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
        Some(other) => {
            return Err(Fault::invalid_param(
                "`sectionId` 必须是非空 ULID 字符串".to_owned(),
                json!({ "field": "sectionId", "reason": "invalidSectionId", "received": other }),
            ));
        }
    };
    let section_name_raw = match arguments.get("sectionName") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
        Some(other) => {
            return Err(Fault::invalid_param(
                "`sectionName` 必须是非空字符串".to_owned(),
                json!({ "field": "sectionName", "reason": "invalidSectionName", "received": other }),
            ));
        }
    };
    if section_id_raw.is_none() && section_name_raw.is_none() {
        if start.is_none() && end.is_none() {
            return Ok(None);
        }
        let start_tick = start.unwrap_or(0);
        if let Some(end_tick) = end
            && start_tick >= end_tick
        {
            let start_text = start_tick.to_string();
            let end_text = end_tick.to_string();
            return Err(Fault::invalid_param(
                locale.render(Msg::RangeStartLessEnd, &[&start_text, &end_text]),
                json!({
                    "field": "startTick",
                    "reason": "invalidExportRange",
                    "startTick": start_tick,
                    "endTick": end_tick,
                }),
            ));
        }
        return Ok(Some(ExportRange {
            start_tick,
            end_tick: end,
            section: None,
        }));
    }
    if start.is_some() || end.is_some() {
        return Err(Fault::invalid_param(
            "section 寻址（`sectionId`/`sectionName`）不能与显式 `startTick`/`endTick` 混给：二选一，避免区间歧义".to_owned(),
            json!({
                "field": "sectionId",
                "reason": "rangeSelectorConflict",
                "hint": "删掉 startTick/endTick 只给 section，或删掉 section 只给 tick 区间",
            }),
        ));
    }
    let by_id = match &section_id_raw {
        None => None,
        Some(raw) => {
            let id = EntityId::from_str(raw).map_err(|error| {
                Fault::invalid_param(
                    format!("`sectionId` 不是合法 ULID：{error}"),
                    json!({ "field": "sectionId", "reason": "invalidSectionId", "received": raw }),
                )
            })?;
            Some(project.sections.get(&id).ok_or_else(|| {
                Fault::invalid_param(
                    format!("section `{raw}` 不存在"),
                    json!({
                        "field": "sectionId",
                        "reason": "sectionNotFound",
                        "sectionId": raw,
                        "availableSections": available_sections(project),
                    }),
                )
            })?)
        }
    };
    let by_name = match &section_name_raw {
        None => None,
        Some(name) => {
            let matches: Vec<_> = project
                .sections
                .values()
                .filter(|section| &section.name == name)
                .collect();
            match matches.len() {
                0 => {
                    return Err(Fault::invalid_param(
                        format!("名为 `{name}` 的 section 不存在"),
                        json!({
                            "field": "sectionName",
                            "reason": "sectionNotFound",
                            "sectionName": name,
                            "availableSections": available_sections(project),
                        }),
                    ));
                }
                1 => Some(matches[0]),
                _ => {
                    return Err(Fault::invalid_param(
                        format!(
                            "名为 `{name}` 的 section 有 {} 个，请改用 `sectionId` 精确寻址",
                            matches.len()
                        ),
                        json!({
                            "field": "sectionName",
                            "reason": "sectionNameAmbiguous",
                            "sectionName": name,
                            "candidates": matches.iter().map(|s| json!({
                                "sectionId": s.id.to_canonical_string(),
                                "startTick": s.start_tick,
                                "endTick": s.end_tick,
                            })).collect::<Vec<_>>(),
                        }),
                    ));
                }
            }
        }
    };
    let section = match (by_id, by_name) {
        (Some(a), Some(b)) if a.id != b.id => {
            return Err(Fault::invalid_param(
                "`sectionId` 与 `sectionName` 指向不同 section".to_owned(),
                json!({
                    "field": "sectionName",
                    "reason": "rangeSelectorConflict",
                    "sectionId": a.id.to_canonical_string(),
                    "sectionName": b.name,
                }),
            ));
        }
        (Some(a), _) => a,
        (None, Some(b)) => b,
        (None, None) => unreachable!("section 选择器已确认至少一个"),
    };
    if section.start_tick >= section.end_tick {
        return Err(Fault::invalid_param(
            format!(
                "section `{}` 区间为空（{}..{}），无可导出内容",
                section.name, section.start_tick, section.end_tick
            ),
            json!({
                "field": "sectionId",
                "reason": "sectionRangeEmpty",
                "sectionId": section.id.to_canonical_string(),
                "sectionName": section.name,
                "startTick": section.start_tick,
                "endTick": section.end_tick,
            }),
        ));
    }
    Ok(Some(ExportRange {
        start_tick: section.start_tick,
        end_tick: Some(section.end_tick),
        section: Some((section.id, section.name.clone())),
    }))
}

fn available_sections(project: &YebanProjectV1) -> Vec<Value> {
    let mut sections: Vec<_> = project.sections.values().collect();
    sections.sort_by_key(|section| (section.start_tick, section.id));
    sections
        .iter()
        .take(32)
        .map(|section| {
            json!({
                "sectionId": section.id.to_canonical_string(),
                "sectionName": section.name,
                "startTick": section.start_tick,
                "endTick": section.end_tick,
            })
        })
        .collect()
}

/// 切片统计（回执披露：区间外内容不是静默丢弃）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SliceStats {
    /// 与区间重叠而保留的摆放数。
    pub placements_kept: u64,
    /// 完全在区间外而排除的摆放数。
    pub placements_excluded: u64,
    /// 被区间边界裁剪（起点提前/时长缩短）的摆放数。
    pub placements_clipped: u64,
    /// 区间外排除的音符数（保留摆放内）。
    pub notes_excluded: u64,
    /// 被终点裁短时值的音符数。
    pub notes_clipped: u64,
}

impl SliceStats {
    /// 回执回显形状。
    #[must_use]
    pub fn to_value(self) -> Value {
        json!({
            "placementsKept": self.placements_kept,
            "placementsExcluded": self.placements_excluded,
            "placementsClipped": self.placements_clipped,
            "notesExcluded": self.notes_excluded,
            "notesClipped": self.notes_clipped,
        })
    }
}

/// 把工程克隆裁剪到区间并平移到 tick 0：与区间重叠的摆放保留并裁剪，
/// MIDI 音符按绝对 tick 过滤/裁短（每摆放独立克隆池条目，共享片段
/// 不互相污染）；sections/markers/lyrics/automation 点/tempo 与拍号图
/// 同步过滤平移，区间起点的生效 bpm/拍号成为新工程基线。
#[must_use]
pub fn slice_project(
    project: &YebanProjectV1,
    range: &ExportRange,
) -> (YebanProjectV1, SliceStats) {
    let start = range.start_tick;
    let end = range.end_tick.unwrap_or(u64::MAX);
    let mut sliced = project.clone();
    let mut stats = SliceStats::default();

    // 基线 bpm / 拍号 = 区间起点生效值；图内点只留 (start, end) 并平移。
    if let Some((_, bpm)) = project.tempo_map.range(..=start).next_back() {
        sliced.bpm = *bpm;
    }
    sliced.tempo_map = project
        .tempo_map
        .range(start.saturating_add(1)..end)
        .map(|(tick, bpm)| (tick - start, *bpm))
        .collect();
    if let Some((_, signature)) = project.time_signature_map.range(..=start).next_back() {
        sliced.time_signature = *signature;
    }
    sliced.time_signature_map = project
        .time_signature_map
        .range(start.saturating_add(1)..end)
        .map(|(tick, signature)| (tick - start, *signature))
        .collect();

    sliced.sections = project
        .sections
        .values()
        .filter(|section| section.start_tick < end && section.end_tick > start)
        .map(|section| {
            let mut section = section.clone();
            section.start_tick = section.start_tick.max(start) - start;
            section.end_tick = section.end_tick.min(end) - start;
            (section.id, section)
        })
        .collect();
    sliced.markers = project
        .markers
        .iter()
        .filter(|marker| marker.tick >= start && marker.tick < end)
        .map(|marker| {
            let mut marker = marker.clone();
            marker.tick -= start;
            marker
        })
        .collect();
    sliced.lyrics = project
        .lyrics
        .iter()
        .filter(|line| line.start_tick >= start && line.start_tick < end)
        .map(|line| {
            let mut line = line.clone();
            line.start_tick -= start;
            line
        })
        .collect();

    // 摆放裁剪 + 每摆放独立池条目（新 id 由摆放 id 派生不了，沿用原
    // clip_id 但池里只留一份裁剪结果会串扰共享摆放——故池条目按摆放
    // 克隆并改键为摆放 id，摆放 clip_id 同步改指）。
    let mut new_pool = BTreeMap::new();
    let mut kept_placement_ids = Vec::new();
    for track in sliced.tracks.values_mut() {
        for lane in track.automation_lanes.values_mut() {
            lane.points = lane
                .points
                .values()
                .filter(|point| point.tick >= start && point.tick < end)
                .map(|point| {
                    let mut point = *point;
                    point.tick -= start;
                    (point.id, point)
                })
                .collect();
        }
        let placements: Vec<_> = track.clips.values().cloned().collect();
        track.clips.clear();
        for mut placement in placements {
            let placement_end = placement
                .start_tick
                .saturating_add(placement.duration_ticks);
            if placement.start_tick >= end || placement_end <= start {
                stats.placements_excluded += 1;
                continue;
            }
            stats.placements_kept += 1;
            kept_placement_ids.push(placement.id);
            let clipped_start = placement.start_tick.max(start);
            let clipped_end = placement_end.min(end);
            if clipped_start != placement.start_tick || clipped_end != placement_end {
                stats.placements_clipped += 1;
            }
            if let Some(entry) = project.clip_pool.get(&placement.clip_id) {
                let mut entry = entry.clone();
                if let ClipContent::Midi { notes } = &mut entry.content {
                    let original_start = placement.start_tick;
                    let mut kept = BTreeMap::new();
                    for note in notes.values() {
                        let note_start = original_start.saturating_add(note.start_tick);
                        let note_end = note_start.saturating_add(note.duration_ticks);
                        if note_start >= end || note_end <= start {
                            stats.notes_excluded += 1;
                            continue;
                        }
                        let mut note = note.clone();
                        let new_start = note_start.max(start);
                        let new_end = note_end.min(end);
                        if new_end != note_end {
                            stats.notes_clipped += 1;
                        }
                        note.start_tick = new_start - clipped_start;
                        note.duration_ticks = new_end - new_start;
                        kept.insert(note.id, note);
                    }
                    *notes = kept;
                }
                entry.id = placement.id;
                new_pool.insert(placement.id, entry);
                placement.clip_id = placement.id;
            }
            placement.start_tick = clipped_start - start;
            placement.duration_ticks = clipped_end - clipped_start;
            if placement.loop_config.enabled {
                placement.loop_config.start_tick = placement
                    .loop_config
                    .start_tick
                    .min(placement.duration_ticks);
                placement.loop_config.end_tick =
                    placement.loop_config.end_tick.min(placement.duration_ticks);
                if placement.loop_config.end_tick <= placement.loop_config.start_tick {
                    placement.loop_config.enabled = false;
                }
            }
            track.clips.insert(placement.id, placement);
        }
    }
    sliced.clip_pool = new_pool;
    sliced
        .placement_cues
        .retain(|placement_id, _| kept_placement_ids.contains(placement_id));
    sliced
        .take_groups
        .retain(|placement_id, _| kept_placement_ids.contains(placement_id));
    (sliced, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    #[test]
    fn section_and_tick_selectors_resolve_and_conflict_loudly() {
        let project = yeban_model::samples::filled_project();
        assert!(
            resolve(&project, &args(&[]), Locale::ZhCn)
                .expect("empty")
                .is_none()
        );
        let tick = resolve(
            &project,
            &args(&[("startTick", json!(1920)), ("endTick", json!(3840))]),
            Locale::ZhCn,
        )
        .expect("tick range")
        .expect("some");
        assert_eq!((tick.start_tick, tick.end_tick), (1920, Some(3840)));
        assert!(
            resolve(
                &project,
                &args(&[("startTick", json!(3840)), ("endTick", json!(1920))]),
                Locale::ZhCn,
            )
            .is_err(),
            "reversed range must reject"
        );
        if let Some(section) = project.sections.values().next() {
            let by_name = resolve(
                &project,
                &args(&[("sectionName", json!(section.name))]),
                Locale::ZhCn,
            )
            .expect("section by name")
            .expect("some");
            assert_eq!(by_name.start_tick, section.start_tick);
            assert_eq!(by_name.end_tick, Some(section.end_tick));
            assert!(
                resolve(
                    &project,
                    &args(&[
                        ("sectionName", json!(section.name)),
                        ("startTick", json!(0)),
                    ]),
                    Locale::ZhCn,
                )
                .is_err(),
                "section + tick must conflict"
            );
        }
        assert!(
            resolve(
                &project,
                &args(&[("sectionName", json!("no-such-section"))]),
                Locale::ZhCn,
            )
            .is_err(),
            "unknown section must reject with candidates"
        );
    }

    #[test]
    fn slice_shifts_and_clips_to_range() {
        let mut project = yeban_model::samples::filled_project();
        // 把全部摆放移到 tick 1920 起，区间 [1920, 2880) 应平移到 0。
        for track in project.tracks.values_mut() {
            for placement in track.clips.values_mut() {
                placement.start_tick = 1920;
                placement.duration_ticks = 1920;
            }
        }
        let range = ExportRange {
            start_tick: 1920,
            end_tick: Some(2880),
            section: None,
        };
        let (sliced, stats) = slice_project(&project, &range);
        assert!(stats.placements_kept > 0);
        for track in sliced.tracks.values() {
            for placement in track.clips.values() {
                assert_eq!(placement.start_tick, 0);
                assert_eq!(placement.duration_ticks, 960);
            }
        }
        // 区间外区间：全部排除。
        let empty = ExportRange {
            start_tick: 100_000,
            end_tick: Some(101_000),
            section: None,
        };
        let (_, stats) = slice_project(&project, &empty);
        assert_eq!(stats.placements_kept, 0);
        assert!(stats.placements_excluded > 0);
    }
}
