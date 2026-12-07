//! T-FIX-2014075：导入的通道 CC64 踏板泳道在调度投影里真的延长音符（import→hold 端到端）。
//!
//! 真实 SMF 字节 → `import_midi_bytes`（解析 → `plan_midi_import` → 一次带来源提交）
//! → `EngineSnapshot::from_project` → 目标轨调度表：音符 0..960 tick 的终点延到踏板抬起
//! 1920 tick。夹具：格式 0、960 PPQ、一条 MTrk；音符 C4（69）通道 0，0..960；
//! CC64 通道 2：0 踩下 127、1920 仍 127、1921 抬起 0（阶梯形——两点斜坡在松键处值已
//! 降到 63.5，交点会落在 1437 而非 1920，见 snapshot.rs P1 判据注）。
//! 栅格：测试把工程拍速统一成 120 BPM（清空 tempo_map）⇒ 1 tick = 25 样本，
//! 期望跨度 (0, 48_000)。

use std::collections::BTreeMap;

use yeban_app::import_midi::{MidiImportOptions, import_midi_bytes};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::AutomationTarget;

fn vlq(mut value: u32) -> Vec<u8> {
    let mut out = vec![u8::try_from(value & 0x7F).expect("7 bit")];
    value >>= 7;
    while value > 0 {
        out.push(0x80 | u8::try_from(value & 0x7F).expect("7 bit"));
        value >>= 7;
    }
    out.reverse();
    out
}

/// 格式 0、1 条 MTrk；音符 C4 通道 0（0..960），CC64 通道 2（阶梯形踏板）。
fn smf() -> Vec<u8> {
    let mut track: Vec<u8> = Vec::new();
    // tick 0：音符按下 + 踏板踩下。
    track.push(0x00);
    track.extend_from_slice(&[0x90, 0x45, 0x64]);
    track.push(0x00);
    track.extend_from_slice(&[0xB2, 0x40, 0x7F]);
    // tick 960：音符松键（踏板仍踩下，无 CC 事件）。
    track.extend(vlq(960));
    track.extend_from_slice(&[0x80, 0x45, 0x40]);
    // tick 1920：踏板仍踩下 127。
    track.extend(vlq(960));
    track.extend_from_slice(&[0xB2, 0x40, 0x7F]);
    // tick 1921：踏板抬起 0。
    track.extend(vlq(1));
    track.extend_from_slice(&[0xB2, 0x40, 0x00]);
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes()); // format 0
    bytes.extend_from_slice(&1u16.to_be_bytes()); // one MTrk
    bytes.extend_from_slice(&960u16.to_be_bytes());
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

fn open(project: yeban_model::YebanProjectV1) -> UndoPort {
    let session =
        UndoSession::open("<判据:T-FIX-2014075>", "yeban-app", project, 1).expect("打开会话");
    UndoPort::new(session)
}

#[test]
fn imported_channel_specific_cc64_pedal_lane_holds_the_note() {
    let project = yeban_model::samples::filled_project();
    let port = open(project);
    let report = import_midi_bytes(&port, &smf(), &MidiImportOptions::default(), 10)
        .expect("带踏板的单通道 SMF 必须能导入");
    assert_eq!(report.notes, 1, "一颗音符必须进来");

    let after = port.project();
    // 导入半边：目标轨上必须有一条 `MidiCc{64, channel:Some(2)}` 泳道，点位原样。
    let lane = after.tracks[&report.track_id]
        .automation_lanes
        .values()
        .find(|lane| match lane.target {
            AutomationTarget::MidiCc {
                controller: 64,
                channel: Some(2),
                track_id,
            } => track_id == report.track_id,
            _ => false,
        })
        .expect("导入的通道 2 CC64 必须落在 Some(2) 泳道");
    assert!(lane.read_enabled, "导入的踏板泳道必须读通");
    let mut points: Vec<(u64, f32)> = lane
        .points
        .values()
        .map(|point| (point.tick, point.value))
        .collect();
    points.sort_by_key(|row| row.0);
    assert_eq!(
        points,
        vec![(0, 127.0), (1920, 127.0), (1921, 0.0)],
        "踏板按下/保持/抬起原样进泳道"
    );

    // 保持半边：拍速统一成 120 BPM（1 tick = 25 样本），投影后该音符终点延到 1920 tick。
    let mut held = after.clone();
    held.bpm = 120.0;
    held.tempo_map = BTreeMap::new();
    let snapshot = EngineSnapshot::from_project(&held, 0).expect("导入后工程可投影");
    let schedule = snapshot
        .schedule(&report.track_id)
        .expect("目标轨必须有调度表");
    let spans: Vec<(u64, u64, u8)> = schedule
        .notes()
        .iter()
        .map(|note| (note.start_sample(), note.end_sample(), note.pitch()))
        .collect();
    assert!(
        spans.contains(&(0, 48_000, 69)),
        "导入的 C4 音符终点必须延到踏板抬起 1920 tick = 48000 样本，实得 {spans:?}"
    );
}
