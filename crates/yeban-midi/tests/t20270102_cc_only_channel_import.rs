//! T-FIX-2020923：splitTracks=true 导入仅含 CC 的空轨/空通道时，必须明确披露
//! 丢弃及原因、不得把其他通道的 CC7 跨通道改写成目标轨 TrackVolume；同时覆盖
//! 单 MTrk 多通道与正常多通道 CC 归属不回退。
//!
//! 运行：`cargo test -p yeban-midi --test t20270102_cc_only_channel_import -- --nocapture`

use yeban_midi::import::{MidiImportOptions, plan_midi_import};
use yeban_midi::midi::{MidiAuxEventKind, parse_smf};
use yeban_model::{AutomationLane, AutomationTarget, Op, YebanProjectV1};

fn push_vlq(out: &mut Vec<u8>, mut value: u32) {
    let mut buf = [0u8; 5];
    let mut len = 0usize;
    buf[len] = (value & 0x7F) as u8;
    len += 1;
    value >>= 7;
    while value > 0 {
        buf[len] = ((value & 0x7F) | 0x80) as u8;
        len += 1;
        value >>= 7;
    }
    for i in (0..len).rev() {
        out.push(buf[i]);
    }
}

fn event(track: &mut Vec<u8>, delta: u32, bytes: &[u8]) {
    push_vlq(track, delta);
    track.extend_from_slice(bytes);
}

fn end_of_track(track: &mut Vec<u8>) {
    event(track, 0, &[0xFF, 0x2F, 0x00]);
}

fn smf(format: u16, tracks: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&format.to_be_bytes());
    out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&480u16.to_be_bytes());
    for track in tracks {
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(track.len() as u32).to_be_bytes());
        out.extend_from_slice(&track);
    }
    out
}

/// 无音符轨：只在 ch2 写 CC7=100、CC123=0。
fn cc_only_ch2_track() -> Vec<u8> {
    let mut t = Vec::new();
    event(&mut t, 0, &[0xB2, 7, 100]);
    event(&mut t, 0, &[0xB2, 123, 0]);
    end_of_track(&mut t);
    t
}

/// 同一 MTrk 内 ch0 + ch1 各一颗音符（0..960 文件 tick）。
fn notes_ch0_ch1() -> Vec<u8> {
    let mut t = Vec::new();
    event(&mut t, 0, &[0x90, 60, 100]);
    event(&mut t, 240, &[0x80, 60, 0]);
    event(&mut t, 0, &[0x91, 62, 100]);
    event(&mut t, 240, &[0x81, 62, 0]);
    end_of_track(&mut t);
    t
}

fn track_lanes(project: &YebanProjectV1, track_id: yeban_model::EntityId) -> Vec<AutomationTarget> {
    project
        .tracks
        .get(&track_id)
        .map(|track| track.automation_lanes.keys().copied().collect())
        .unwrap_or_default()
}

#[test]
fn multi_track_cc_only_track_is_disclosed_and_does_not_pollute_target_lanes() {
    let project = yeban_model::samples::filled_project();
    let parsed =
        parse_smf(&smf(1, vec![notes_ch0_ch1(), cc_only_ch2_track()])).expect("format 1 解析");
    assert_eq!(parsed.tracks, 2, "夹具应为 2 条 MTrk");
    assert_eq!(parsed.notes.len(), 2, "音符只在 ch0/ch1");
    assert_eq!(
        parsed.control_changes.len(),
        2,
        "第二条无音符轨只有 CC7/CC123"
    );

    let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
        .expect("splitTracks=true 必须能完成导入");
    for op in &plan.ops {
        if let Op::SetAutomationLane { target, .. } = op {
            assert!(
                !matches!(
                    target,
                    AutomationTarget::TrackVolume { .. }
                        | AutomationTarget::TrackPan { .. }
                        | AutomationTarget::MidiCc { .. }
                ),
                "CC-only 轨丢弃后不应留下任何自动化 lane op，实得 {target:?}"
            );
        }
    }
    let losses = &plan.losses;
    assert_eq!(
        losses.distinct_channels, 2,
        "distinct_channels 口径为音符通道（ch0/ch1）；CC-only ch2 不计入该读数"
    );
    assert_eq!(
        losses.aux_events[&MidiAuxEventKind::ControlChange],
        yeban_midi::import::MidiLossCount {
            read: 2,
            dropped: 2,
        },
        "CC-only 无音符轨上的 CC7/CC123 必须计入 dropped，而不是假称 read=2 dropped=0"
    );
    let reason = losses
        .aux_reasons
        .get(&MidiAuxEventKind::ControlChange)
        .expect("CC-only 轨被丢弃必须给出明确原因");
    assert!(
        reason.contains("splitTracks=true")
            && reason.contains("file track 1")
            && reason.contains("channel 2")
            && reason.contains("CC 7,123"),
        "原因必须点名无音符轨、ch2 与 CC7/CC123 且说明 splitTracks：{reason}"
    );
    assert!(
        !plan.ops.iter().any(|op| matches!(op, Op::AddTrack { .. })),
        "空 CC 轨不得凭空新建无音符轨，也不得回退污染目标轨"
    );

    let before = track_lanes(&project, plan.track_id);
    let mut doc = project.clone();
    for op in &plan.ops {
        op.apply(&mut doc).expect("导入 op 必须可应用");
    }
    assert_eq!(
        track_lanes(&doc, plan.track_id),
        before,
        "目标轨 automation 不得出现 ch2 CC7 换算的 TrackVolume 或 MidiCc(ch2,123)"
    );
    assert!(
        !doc.tracks[&plan.track_id]
            .automation_lanes
            .keys()
            .any(|target| matches!(
                target,
                AutomationTarget::MidiCc {
                    channel: Some(2),
                    ..
                }
            )),
        "目标轨不得残留任何 channel=2 的 MidiCc 泳道"
    );
}

#[test]
fn single_track_cc_only_channel_is_disclosed_and_does_not_pollute_split_tracks() {
    let project = yeban_model::samples::filled_project();
    let mut t = Vec::new();
    event(&mut t, 0, &[0x90, 60, 100]);
    event(&mut t, 240, &[0x80, 60, 0]);
    event(&mut t, 0, &[0x91, 64, 100]);
    event(&mut t, 240, &[0x81, 64, 0]);
    event(&mut t, 0, &[0xB2, 7, 100]);
    event(&mut t, 0, &[0xB2, 123, 0]);
    end_of_track(&mut t);
    let parsed = parse_smf(&smf(0, vec![t])).expect("format 0 解析");
    assert_eq!(parsed.tracks, 1, "单 MTrk 夹具");
    assert_eq!(parsed.notes.len(), 2);
    assert_eq!(parsed.control_changes.len(), 2);

    let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
        .expect("单 MTrk 多通道 + CC-only ch2 必须能导入");
    let losses = &plan.losses;
    assert_eq!(losses.distinct_channels, 2, "音符通道为 ch0/ch1");
    assert_eq!(
        losses.aux_events[&MidiAuxEventKind::ControlChange],
        yeban_midi::import::MidiLossCount {
            read: 2,
            dropped: 2,
        },
        "ch2 仅含 CC 无音符，按通道拆分时没有归属轨，必须 dropped=2"
    );
    let reason = losses
        .aux_reasons
        .get(&MidiAuxEventKind::ControlChange)
        .expect("单 MTrk CC-only 通道丢弃必须披露原因");
    assert!(
        reason.contains("file track 0")
            && reason.contains("channel 2")
            && reason.contains("CC 7,123"),
        "原因需点名 file track/channel/CC：{reason}"
    );
    let added: Vec<_> = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::AddTrack { track, .. } => Some(track.id),
            _ => None,
        })
        .collect();
    assert_eq!(
        added.len(),
        1,
        "只应为 ch1 音符新建 1 条轨；ch2 仅 CC 不得建轨也不得回退"
    );
    assert!(
        !plan.ops.iter().any(|op| matches!(
            op,
            Op::SetAutomationLane {
                target: AutomationTarget::TrackVolume { .. }
                    | AutomationTarget::TrackPan { .. }
                    | AutomationTarget::MidiCc { .. },
                ..
            }
        )),
        "被丢弃的 ch2 CC 不得生成任何自动化 lane op"
    );

    let before_dest = track_lanes(&project, plan.track_id);
    let mut doc = project.clone();
    for op in &plan.ops {
        op.apply(&mut doc).expect("导入 op 必须可应用");
    }
    assert_eq!(
        track_lanes(&doc, plan.track_id),
        before_dest,
        "目标轨（ch0）不得被 ch2 的 CC7 改写 TrackVolume"
    );
    let new_track = added[0];
    assert!(
        doc.tracks[&new_track].automation_lanes.is_empty(),
        "ch1 新轨也不得接收 ch2 的 CC lane"
    );
}

#[test]
fn normal_multi_channel_cc_import_keeps_channel_ownership_without_regression() {
    let project = yeban_model::samples::filled_project();
    let mut t = Vec::new();
    event(&mut t, 0, &[0x90, 60, 100]);
    event(&mut t, 0, &[0x91, 64, 100]);
    event(&mut t, 0, &[0xB0, 7, 127]);
    event(&mut t, 0, &[0xB1, 7, 64]);
    event(&mut t, 0, &[0xB1, 123, 1]);
    event(&mut t, 480, &[0xB0, 7, 100]);
    event(&mut t, 0, &[0x80, 60, 0]);
    event(&mut t, 0, &[0x81, 64, 0]);
    end_of_track(&mut t);
    let parsed = parse_smf(&smf(0, vec![t])).expect("format 0 解析");
    assert_eq!(parsed.notes.len(), 2);
    assert_eq!(parsed.control_changes.len(), 4);

    let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
        .expect("正常多通道多 CC 导入必须成功");
    assert_eq!(
        plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
        yeban_midi::import::MidiLossCount {
            read: 4,
            dropped: 0,
        },
        "正常多通道音符轨上的 CC7/CC123 应全部落地，不得回退成丢弃"
    );
    assert!(
        !plan
            .losses
            .aux_reasons
            .contains_key(&MidiAuxEventKind::ControlChange),
        "无丢弃不得编造 control-change 丢失原因"
    );
    let added: Vec<_> = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::AddTrack { track, .. } => Some(track.id),
            _ => None,
        })
        .collect();
    assert_eq!(added.len(), 1, "ch1 应新建 1 条轨");
    let ch1_track = added[0];
    let dest_track = plan.track_id;

    let mut dest_volume: Option<&AutomationLane> = None;
    let mut ch1_volume: Option<&AutomationLane> = None;
    let mut ch1_cc123: Option<&AutomationLane> = None;
    for op in &plan.ops {
        let Op::SetAutomationLane {
            target, new_lane, ..
        } = op
        else {
            continue;
        };
        match *target {
            AutomationTarget::TrackVolume { track_id } if track_id == dest_track => {
                dest_volume = Some(new_lane);
            }
            AutomationTarget::TrackVolume { track_id } if track_id == ch1_track => {
                ch1_volume = Some(new_lane);
            }
            AutomationTarget::MidiCc {
                track_id,
                controller: 123,
                channel: Some(1),
            } if track_id == ch1_track => {
                ch1_cc123 = Some(new_lane);
            }
            other => panic!("出现意外的自动化目标：{other:?}"),
        }
    }
    let ticks_values = |lane: &AutomationLane| {
        let mut values = lane
            .points
            .values()
            .map(|point| (point.tick, point.value))
            .collect::<Vec<_>>();
        values.sort_by_key(|&(tick, _)| tick);
        values
    };
    let dest_points = ticks_values(dest_volume.expect("目标轨应有 ch0 CC7 音量点"));
    assert_eq!(dest_points[0].0, 0);
    assert_eq!(dest_points[0].1, 0.0, "ch0 CC7=127 ⇒ 0 dB，留在目标轨");
    assert!(
        dest_points
            .iter()
            .any(|&(tick, value)| tick == 960 && (value - (-4.152_148_7)).abs() < 1e-3),
        "ch0 CC7=100 第二个点应落在目标轨：{dest_points:?}"
    );
    let ch1_points = ticks_values(ch1_volume.expect("ch1 新轨应有 ch1 CC7 音量点"));
    assert_eq!(ch1_points[0].0, 0);
    assert!(
        (ch1_points[0].1 - yeban_midi::import::cc7_to_decibels(64)).abs() < 1e-4,
        "ch1 CC7=64 只落在 ch1 新轨，不得覆盖目标轨：{ch1_points:?}"
    );
    assert!(
        !dest_points
            .iter()
            .any(|&(_, value)| (value - ch1_points[0].1).abs() < 1e-4 && ch1_points[0].1 != 0.0)
    );
    let cc_points = ticks_values(ch1_cc123.expect("ch1 新轨应有 MidiCc(123,ch1) 泳道"));
    assert_eq!(cc_points, vec![(0, 1.0)], "ch1 CC123 原样落在新轨 Ch1 泳道");

    let mut doc = project.clone();
    for op in &plan.ops {
        op.apply(&mut doc).expect("正常多通道导入 op 必须可应用");
    }
    assert_eq!(doc.tracks[&ch1_track].automation_lanes.len(), 2);
    assert!(doc.tracks[&dest_track].automation_lanes.contains_key(
        &AutomationTarget::TrackVolume {
            track_id: dest_track
        }
    ));
}
