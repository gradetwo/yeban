//! T-FIX-2003160：CC-only 轨（无音符、但有 MIDI CC 自动化泳道）的导入/导出判据。
//!
//! ## 导出侧量什么（红→绿）
//! * **E1**：工程里唯一携带 MIDI 的是一条 CC-only 轨 ⇒ 修复前 `export_from_project`
//!   在该轨 `notes.is_empty()` 处 `continue` ⇒ `tracks.is_empty()` ⇒ `NoMidiContent`（红）；
//!   修复后导出成功，回读的 `control_changes` 含该轨的 CC（绿）。
//! * **E2**：CC-only 轨与有音符轨共存 ⇒ 两条都导出，CC-only 轨的 CC 不丢、且不影响
//!   音符轨的通道分配（正对照 + 防回归）。
//!
//! ⚠ 只经公开 API（`export_from_project` → `to_smf_bytes` → `parse_smf`），形同
//!   `yeban-mcp` / `yeban-app` 视角。

use std::collections::BTreeMap;

use yeban_midi::export::export_from_project;
use yeban_midi::import::{MidiImportError, MidiImportOptions, plan_midi_import};
use yeban_midi::midi::{
    MidiAuxEventCounts, MidiFormat, ParsedControlChange, ParsedMidi, parse_smf,
};
use yeban_model::project::{
    AutomationLane, AutomationPoint, ClipPlacement, LoopConfig, YebanProjectV1,
};
use yeban_model::{AutomationTarget, AutomationWriteMode, CurveType, EntityId, Op};

/// 一条 `MidiCc` 自动化泳道，带两颗点（tick 0 / 96，值 40 / 100）。
fn cc_lane(track_id: EntityId, controller: u8) -> AutomationLane {
    let target = AutomationTarget::MidiCc {
        track_id,
        controller,
        channel: None,
    };
    let mut points = BTreeMap::new();
    for (tick, value) in [(0u64, 40.0f32), (96, 100.0)] {
        let id = EntityId::new();
        points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value,
                curve: CurveType::Linear,
            },
        );
    }
    AutomationLane {
        target,
        points,
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    }
}

/// 一个"只有 CC-only 轨携带 MIDI"的工程：清掉所有轨的 clips 与 lanes，
/// 再给第一条非 master 轨挂一条 CC 泳道。返回 `(工程, 该轨 id)`。
fn cc_only_project() -> (YebanProjectV1, EntityId) {
    let mut project = yeban_model::samples::demo_project();
    let master = project.master_bus_track_id;
    for track in project.tracks.values_mut() {
        track.mute = false;
        track.solo = false;
        track.solo_safe = false;
        track.clips.clear();
        track.automation_lanes.clear();
    }
    let cc_track = project
        .tracks
        .values()
        .find(|t| t.id != master)
        .expect("至少有一条非 master 轨")
        .id;
    let lane = cc_lane(cc_track, 74); // CC74 = brightness
    project
        .tracks
        .get_mut(&cc_track)
        .unwrap()
        .automation_lanes
        .insert(lane.target, lane);
    (project, cc_track)
}

/// E1：唯一携带 MIDI 的是 CC-only 轨 ⇒ 必须可导出，且 CC 回读不丢。
#[test]
fn e1_cc_only_track_exports_and_round_trips_its_cc() {
    let (project, cc_track) = cc_only_project();
    let lane = &project.tracks[&cc_track].automation_lanes;
    assert_eq!(lane.len(), 1, "夹具只有一条 CC 泳道");
    assert!(project.tracks[&cc_track].clips.is_empty(), "夹具无音符摆放");

    let export = match export_from_project(&project) {
        Ok(export) => export,
        Err(err) => panic!("⭐ CC-only 轨必须可导出（⛔ 不得 NoMidiContent）：{err:?}"),
    };
    assert_eq!(export.tracks.len(), 1, "恰好一条 CC-only 导出轨");
    assert!(export.tracks[0].notes.is_empty(), "CC-only 轨的 notes 为空");
    assert_eq!(
        export.tracks[0].control_changes.len(),
        2,
        "导出轨应携带 2 个 CC 事件"
    );

    let bytes = export.to_smf_bytes().expect("编码");
    let parsed = parse_smf(&bytes).expect("回读");
    let cc74: Vec<_> = parsed
        .control_changes
        .iter()
        .filter(|cc| cc.controller == 74)
        .collect();
    assert_eq!(cc74.len(), 2, "⭐ 回读必须有 2 个 CC74（⛔ 不静默丢失）");
    let values: Vec<u8> = cc74.iter().map(|cc| cc.value).collect();
    assert_eq!(values, vec![40, 100], "CC74 的值必须逐字回读");
}

/// E2：CC-only 轨与有音符轨共存 ⇒ 两条都导出，CC 不丢、音符数不变。
#[test]
fn e2_cc_only_and_note_track_both_export() {
    let (mut project, cc_track) = cc_only_project();
    let master = project.master_bus_track_id;
    // 从**同一份** project 的 clip_pool 里找一条有音符的 MIDI clip（⛔ 不跨实例取 id）。
    let (midi_clip_id, expected_notes) = project
        .clip_pool
        .iter()
        .find_map(|(id, entry)| entry.content.notes().map(|notes| (*id, notes.len())))
        .filter(|(_, n)| *n > 0)
        .expect("clip_pool 里有一条带音符的 MIDI clip");
    // 给另一条非 master、非 cc 的轨放一个指向该 clip 的摆放。
    let note_track_id = project
        .tracks
        .values()
        .find(|t| t.id != master && t.id != cc_track)
        .expect("存在第二条非 master 轨")
        .id;
    let placement_id = EntityId::new();
    project
        .tracks
        .get_mut(&note_track_id)
        .unwrap()
        .clips
        .insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: midi_clip_id,
                start_tick: 0,
                duration_ticks: 1920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

    let export = export_from_project(&project).expect("两条轨都必须可导出");
    assert_eq!(export.tracks.len(), 2, "CC-only 轨 + 音符轨都要导出");
    let total_notes: usize = export.tracks.iter().map(|t| t.notes.len()).sum();
    let total_cc: usize = export.tracks.iter().map(|t| t.control_changes.len()).sum();
    assert_eq!(total_notes, expected_notes, "音符数不受 CC-only 轨影响");
    assert_eq!(total_cc, 2, "CC-only 轨的 2 个 CC 不丢");

    let bytes = export.to_smf_bytes().expect("编码");
    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(
        parsed
            .control_changes
            .iter()
            .filter(|cc| cc.controller == 74)
            .count(),
        2
    );
    assert_eq!(parsed.notes.len(), expected_notes);
}

/// 构造一个**纯 CC 文件**的解析结果：无音符、有 2 条 CC74 事件（MTrk 0）。
fn cc_only_parsed() -> ParsedMidi {
    ParsedMidi {
        format: MidiFormat::SingleTrack,
        ppq: 960,
        tracks: 1,
        aux_events: MidiAuxEventCounts::default(),
        tempos: Vec::new(),
        track_names: Vec::new(),
        copyrights: Vec::new(),
        texts: Vec::new(),
        instrument_names: Vec::new(),
        program_names: Vec::new(),
        markers: Vec::new(),
        end_tick: 96,
        notes: Vec::new(),
        lyrics: Vec::new(),
        non_utf8_lyrics: 0,
        empty_lyrics: 0,
        key_signatures: Vec::new(),
        pitch_bends: Vec::new(),
        control_changes: vec![
            ParsedControlChange {
                track: 0,
                channel: 0,
                tick: 0,
                controller: 74,
                value: 40,
            },
            ParsedControlChange {
                track: 0,
                channel: 0,
                tick: 96,
                controller: 74,
                value: 100,
            },
        ],
    }
}

/// I1：纯 CC 文件（无音符）不再被 Empty 拒绝，CC 落进目标轨的自动化泳道。
#[test]
fn i1_cc_only_file_imports_without_empty_rejection() {
    let project = yeban_model::samples::demo_project();
    let parsed = cc_only_parsed();
    let plan = match plan_midi_import(&project, &parsed, &MidiImportOptions::default()) {
        Ok(plan) => plan,
        Err(err) => panic!("⭐ 纯 CC 文件必须可导入（⛔ 不得 Empty 拒绝）：{err:?}"),
    };
    assert_eq!(plan.notes, 0, "纯 CC 文件音符数为 0");
    let lanes: Vec<_> = plan
        .ops
        .iter()
        .filter(|op| matches!(op, Op::SetAutomationLane { .. }))
        .collect();
    assert!(
        !lanes.is_empty(),
        "⭐ 纯 CC 文件的 CC 必须落成 SetAutomationLane（⛔ 不静默丢弃）"
    );
    // 恰好一条 CC74 泳道（两个 tick 的点合并在一条泳道里）。
    assert_eq!(lanes.len(), 1, "两个 CC74 事件合成一条泳道");
}

/// I2：完全空文件（无音符、无 CC）仍被 Empty 拒绝（⛔ 不许改成接受空导入）。
#[test]
fn i2_truly_empty_file_still_rejected() {
    let project = yeban_model::samples::demo_project();
    let mut parsed = cc_only_parsed();
    parsed.control_changes.clear();
    let err = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
        .expect_err("⭐ 既无音符又无 CC 的文件仍必须 Empty 拒绝");
    assert!(
        matches!(err, MidiImportError::Empty(_)),
        "⭐ 必须是 Empty，实得 {err:?}"
    );
}
