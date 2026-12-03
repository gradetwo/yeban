//! T-FIX-2003884：采样库/SFZ 缺失时装载与导出报告响亮化 —— 必须写明**缺哪个文件、影响哪条轨**。
//!
//! 覆盖三条路径：
//! 1. `sfz_load::arm_pending_sfz`：离线/快照装载缺失 SFZ 时报错带受影响轨道身份与缺失路径；
//! 2. `EngineHost::reload`（`arm_precheck` / `arm_sfz_cached`）：实时宿主装载缺失 SFZ 时报错带轨名 + ULID 与缺失路径；
//! 3. `host.rs` GUI 导出 SFZ 缺样本告警与回执接线：写明 `sfz_missing_tracks` 与 `sfz_missing_files`（不再只报总数）。

use std::collections::BTreeMap;
use std::path::PathBuf;

use yeban_app::engine_host::{EditMark, EngineHost, EngineHostError};
use yeban_app::sfz_load::{SfzLoadError, SfzRoots, arm_pending_sfz, with_track_context};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::samples::demo_project;
use yeban_model::{EntityId, SamplerBinding, TrackKind};

const HOST_RS: &str = include_str!("../src/host.rs");
const ENGINE_HOST_RS: &str = include_str!("../src/engine_host.rs");

#[test]
fn with_track_context_names_track_and_is_idempotent() {
    let track = EntityId::new();
    let id_str = track.to_canonical_string();
    let raw = SfzLoadError::Read("找不到文件 `missing.sfz`".to_owned());

    let named = with_track_context(raw.clone(), track, Some("Lead Piano"));
    let text = named.to_string();
    assert!(text.contains("Lead Piano"), "应包含轨名: {text}");
    assert!(text.contains(&id_str), "应包含轨道 ULID: {text}");
    assert!(text.contains("missing.sfz"), "应保留缺失文件名: {text}");

    // 幂等：再次包装不得重复出现两次 `轨道 ` 前缀。
    let twice = with_track_context(named.clone(), track, Some("Lead Piano"));
    assert_eq!(twice, named, "重复包装必须幂等");

    let unnamed = with_track_context(raw, track, None).to_string();
    assert!(unnamed.contains(&format!("轨道 {id_str}:")), "{unnamed}");
}

#[test]
fn arm_pending_sfz_names_both_missing_file_and_affected_track() {
    let mut project = demo_project();
    let target_track_id = project
        .tracks
        .values()
        .find(|t| t.kind == TrackKind::Midi)
        .expect("演示工程必有 MIDI 轨")
        .id;
    let missing_path = "assets/samples/nonexistent-2003884/missing-kit.sfz";
    project
        .track_mut(&target_track_id)
        .expect("目标轨存在")
        .sampler = Some(SamplerBinding {
        path: missing_path.to_owned(),
        note_octave_override: None,
    });

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("构建快照");
    let err = arm_pending_sfz(snapshot, 44_100.0, BTreeMap::new(), SfzRoots::none())
        .expect_err("缺失 SFZ 必须响亮失败");
    let text = err.to_string();
    assert!(
        text.contains("missing-kit.sfz"),
        "错误必须写明缺失的 SFZ 文件名: {text}"
    );
    assert!(
        text.contains(&target_track_id.to_canonical_string()),
        "错误必须写明受影响的轨道 ULID: {text}"
    );
}

#[test]
fn engine_host_publish_missing_sfz_names_track_name_id_and_missing_file() {
    let mut project = demo_project();
    let target_track_id = project
        .tracks
        .values()
        .find(|t| t.kind == TrackKind::Midi)
        .expect("演示工程必有 MIDI 轨")
        .id;
    let track = project.track_mut(&target_track_id).expect("目标轨存在");
    track.name = "Lead Piano 2003884".to_owned();
    let missing_abs = PathBuf::from("/tmp/yeban-nonexistent-2003884/ghost-piano.sfz");
    track.sampler = Some(SamplerBinding {
        path: missing_abs.display().to_string(),
        note_octave_override: None,
    });

    let mut host = EngineHost::new();
    host.reload(&demo_project(), 1).expect("装载基线演示工程");
    let err = host
        .publish_project(
            &project,
            EditMark {
                head: Some(EntityId::new()),
                undone: 0,
            },
        )
        .expect_err("缺失 SFZ 在 publish_project 时必须响亮失败");
    match &err {
        EngineHostError::Sfz(_) => {}
        other => panic!("期望 EngineHostError::Sfz，实得: {other:?}"),
    }
    let text = err.to_string();
    assert!(
        text.contains("ghost-piano.sfz"),
        "错误必须写明缺失的文件名: {text}"
    );
    assert!(
        text.contains("Lead Piano 2003884"),
        "错误必须写明受影响的轨名: {text}"
    );
    assert!(
        text.contains(&target_track_id.to_canonical_string()),
        "错误必须写明受影响的轨道 ULID: {text}"
    );
}

#[test]
fn host_and_engine_host_wire_track_and_file_details_for_missing_sfz() {
    let normalized = HOST_RS.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        normalized
            .contains("sfz_export_warning_with_details( &report.sfz_decoded, &sfz_track_names"),
        "GUI export-wav 告警必须使用带轨道与文件名明细的 sfz_export_warning_with_details"
    );
    assert!(
        HOST_RS.contains("sfz_export_missing_detail_fields("),
        "GUI export-wav 回执必须接入 sfz_export_missing_detail_fields"
    );
    assert!(
        HOST_RS.contains("sfz_missing_tracks=") && HOST_RS.contains("sfz_missing_files="),
        "GUI export-wav 回执必须提供 sfz_missing_tracks 与 sfz_missing_files 字段"
    );
    assert!(
        ENGINE_HOST_RS.contains("crate::sfz_load::with_track_context("),
        "EngineHost 装载 SFZ 失败必须附加轨道上下文"
    );
}
