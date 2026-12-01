//! T-FIX-2003885 定向判据：轨道静音、独奏与第三混音开关（`solo_safe` /
//! 独奏安全）经公开保存入口落盘、再经公开打开入口读回后必须逐轨一致。
//!
//! 仓库没有名为 `listen` / `monitor` 的轨道字段；工程里与 `mute` / `solo`
//! 同族的第三档是 `TrackV3::solo_safe`（[ADR-0001 D43] 的“三个混音开关”）。
//! 本判据因此覆盖 `mute` / `solo` / `solo_safe` 三态，并同时核对 UI 投影层
//! `ViewState::track_mutes()` / `track_solos()` / `TrackView::solo_safe`
//! —— 保存重开不只是模型字段回来，界面拿到的开关读数也必须跟着回来。
//!
//! 夹具使用 `filled_project()`（含真实音频片段），因此走全保真归档入口
//! `save_archive_file`，与 `save_open_roundtrip.rs` 的 T-FIX-942 同一保存形态。

use std::collections::BTreeMap;
use std::path::PathBuf;

use yeban_app::bridge::ViewState;
use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};
use yeban_app::save::save_archive_file;
use yeban_model::container::ProjectArchive;
use yeban_model::project::{TrackKind, YebanProjectV1};

fn scratch_project_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2003885-{}-{}-{tag}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir.join("track-switches.yeban")
}

fn non_master_track_ids(project: &YebanProjectV1) -> Vec<yeban_model::EntityId> {
    project
        .tracks
        .values()
        .filter(|track| track.kind != TrackKind::Master)
        .map(|track| track.id)
        .collect()
}

#[test]
fn track_mute_solo_and_solo_safe_survive_save_and_reopen() {
    let mut project = yeban_model::samples::filled_project();
    let ids = non_master_track_ids(&project);
    assert!(
        ids.len() >= 3,
        "filled_project 必须至少有三条非主总线轨，实际 {}",
        ids.len()
    );

    // 三种非默认组合各占一条轨：单静音、单独奏、静音+独奏+独奏安全。
    // 最后一条同时把第三档置真，避免“三态全 false”的空心通过。
    let states = [
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ];
    for (track_id, (mute, solo, solo_safe)) in ids.iter().zip(states) {
        let track = project.tracks.get_mut(track_id).expect("轨存在");
        track.mute = mute;
        track.solo = solo;
        track.solo_safe = solo_safe;
    }
    assert_eq!(project.validate(), Ok(()), "三态夹具必须是合法工程");

    let path = scratch_project_path("roundtrip");
    let archive = ProjectArchive {
        project: project.clone(),
        history_dag: b"t2003885-history".to_vec(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let report = save_archive_file(&archive, &path).expect("公开保存入口必须成功");
    assert!(report.bytes > 0, "保存必须真的写出字节");

    let opened = open_project_archive_file(&path, &ProjectOpenOptions::default())
        .expect("公开打开入口必须读回刚保存的工程");
    // `writer_version` 是“谁写的”溯源标记：保存入口会把它盖成当前构建，
    // 不属于用户轨道状态。除这一格外，整份工程必须逐字段回来。
    let mut expected = project.clone();
    expected.writer_version = opened.project.writer_version.clone();
    assert_eq!(
        opened.project, expected,
        "保存→重开后工程除 writer_version 溯源格外必须整份相等（含三条轨道开关）"
    );

    // 逐轨点名：不只比整份 Eq，避免差异被别的字段掩盖后仍“碰巧相等”。
    for (track_id, expected) in ids.iter().zip(states) {
        let track = opened.project.tracks.get(track_id).expect("重开后轨必须在");
        assert_eq!(
            (track.mute, track.solo, track.solo_safe),
            expected,
            "轨 {track_id} 的 mute/solo/solo_safe 必须原样回来"
        );
    }

    // UI 投影层：打开后界面吃到的数组与第三档读数也要与工程一致。
    let view = ViewState::from_project(&opened.project).expect("重开工程必须可投影");
    let view_ids: BTreeMap<String, usize> = view
        .track_ids()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    let mutes = view.track_mutes();
    let solos = view.track_solos();
    for (track_id, expected) in ids.iter().zip(states) {
        let index = view_ids
            .get(&track_id.to_canonical_string())
            .copied()
            .unwrap_or_else(|| panic!("投影里找不到轨 {track_id}"));
        let track = &view.tracks[index];
        assert_eq!(
            (mutes[index], solos[index], track.solo_safe),
            expected,
            "投影轨 {track_id} 的静音/独奏/独奏安全必须与保存前一致"
        );
    }

    let _ = std::fs::remove_dir_all(path.parent().expect("临时目录"));
}
