//! T-FIX-2005567 / WIN-185 D-185-01：空工程必须能作为 MIDI 导入目标。
//!
//! Windows 实机报「没有可导入的目标」。当前 main 的 `import_midi_bytes` 已在
//! `NoDestination` 且没有显式 clip 时自建 MIDI 轨 + 空片段 + 摆放并连到 master，
//! 但这条兜底只住在本模块的单元判据里。本集成判据从公开 API 再钉一次，防止
//! 未来把空工程兜底删掉而单元判据仍绿（那是 GUI/CLI 共用的同一条路）。

use yeban_app::import_midi::{MidiImportOptions, import_midi_bytes};
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::{RoutingKind, TrackKind, YebanProjectV1};

/// 最小 SMF：format 0、960 PPQ、C4 一音，带一个 500 ms 的 tempo。
fn minimal_smf() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&960u16.to_be_bytes());
    let mut track = Vec::new();
    track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
    track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
    track.extend_from_slice(&[0x87, 0x40, 0x80, 0x3C, 0x40]);
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

/// 真空中工程：只留 master，零非 master 轨、零片段。
fn only_master() -> YebanProjectV1 {
    let mut project = yeban_model::samples::demo_project();
    let master = project.master_bus_track_id;
    project.tracks.retain(|id, _| *id == master);
    project.clip_pool.clear();
    project
}

#[test]
fn empty_project_import_creates_a_connected_midi_track_and_one_undo_takes_it_back() {
    let project = only_master();
    let master = project.master_bus_track_id;
    assert_eq!(project.tracks.len(), 1, "夹具必须只剩 master");
    let tracks_before = project.tracks.len();

    let session = UndoSession::open(
        "<判据:T-FIX-2005567-empty-project>",
        "yeban-app",
        project.clone(),
        1,
    )
    .expect("打开撤销会话");
    let port = UndoPort::new(session);

    let report = import_midi_bytes(&port, &minimal_smf(), &MidiImportOptions::default(), 10)
        .expect("空工程必须自建 MIDI 目标并导入，不能只报『没有可导入的目标』");

    assert_eq!(report.notes, 1, "SMF 里的音符必须进来");
    assert_eq!(report.audible_notes, 1, "自建落点后音符必须可听");
    assert_ne!(report.track_id, master, "落点必须是非 master 的新轨");

    let after = port.project();
    assert_eq!(after.tracks.len(), tracks_before + 1, "只许多一条新轨");
    let track = after.tracks.get(&report.track_id).expect("新轨必须进工程");
    assert_eq!(track.kind, TrackKind::Midi, "空工程兜底必须建 MIDI 轨");
    assert!(
        track.clips.values().any(|p| p.clip_id == report.clip_id),
        "自建摆放必须挂到新轨"
    );
    assert!(
        after.clip_pool.contains_key(&report.clip_id),
        "自建片段必须进片段池"
    );
    assert!(
        after.routing_graph.edges.values().any(|edge| {
            edge.source_node == report.track_id
                && edge.destination_node == master
                && edge.kind == RoutingKind::TrackToBus
        }),
        "新轨必须自动连到 master，否则音符可听但不可达"
    );

    port.perform(UiAction::Undo);
    let undone = port.project();
    assert_eq!(
        undone.tracks.len(),
        tracks_before,
        "一次撤销必须把自建轨一起收回"
    );
    assert!(
        !undone.clip_pool.contains_key(&report.clip_id),
        "一次撤销必须收回自建片段"
    );
    assert!(
        !undone
            .routing_graph
            .edges
            .values()
            .any(|edge| edge.source_node == report.track_id),
        "一次撤销必须收回自建路由"
    );
}
