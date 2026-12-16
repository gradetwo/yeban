//! 冻结守卫文案与主总线拒绝（T-FIX-2017665，审计 549 R3/R4）。
//!
//! - R4：守卫拒绝文案不得低估允许面——volume/pan/send-gain 参数目标与
//!   rename/colour/folder/arm 实际都放行，文案必须点名；且这些操作真能过。
//! - R3 主总线一路：`SetTrackFrozen` 冻结主总线被模型响亮拒绝并带原因
//!   （Aether 入口据此 toast，不再静默）。

use yeban_model::error::ModelError;
use yeban_model::ops::Op;
use yeban_model::project::TrackKind;
use yeban_model::samples::demo_project;

fn freeze_first_source_track(project: &mut yeban_model::YebanProjectV1) -> yeban_model::EntityId {
    let track_id = project
        .tracks
        .values()
        .find(|track| track.kind != TrackKind::Master && !track.is_frozen())
        .expect("演示工程必须有未冻结的非主总线轨")
        .id;
    Op::SetTrackFrozen {
        track_id,
        old_frozen: false,
        new_frozen: true,
    }
    .apply(project)
    .expect("冻结普通轨必须成功");
    track_id
}

#[test]
fn frozen_guard_detail_names_the_full_allowed_surface() {
    let mut project = demo_project();
    let track_id = freeze_first_source_track(&mut project);

    // 内容操作（调律）被守卫拒绝，文案点名全部允许面。
    let error = Op::SetTrackTune {
        track_id,
        old_tune_cents: 0.0,
        new_tune_cents: 10.0,
    }
    .apply(&mut project)
    .expect_err("冻结轨的内容操作必须被拒绝");
    let ModelError::FrozenTrack { detail, .. } = &error else {
        panic!("期望 FrozenTrack，实得 {error:?}");
    };
    for token in [
        "mute/solo",
        "volume/pan/send-gain",
        "rename/colour/folder/arm",
        "MoveTrack/SetTrackDelay/SetTrackPolarity",
        "SetTrackFrozen",
    ] {
        assert!(detail.contains(token), "守卫文案必须点名 {token}：{detail}");
    }

    // 文案点名的允许面真能过：改名（rename 一路）。
    let old_name = project.tracks[&track_id].name.clone();
    Op::SetTrackName {
        track_id,
        old_name,
        new_name: "Frozen Renamed".to_owned(),
    }
    .apply(&mut project)
    .expect("冻结轨改名必须放行（文案与守卫一致）");
}

#[test]
fn freezing_the_master_bus_is_rejected_with_a_reason() {
    let mut project = demo_project();
    let master_id = project.master_bus_track_id;
    let error = Op::SetTrackFrozen {
        track_id: master_id,
        old_frozen: false,
        new_frozen: true,
    }
    .apply(&mut project)
    .expect_err("主总线不得冻结，必须响亮拒绝");
    let message = error.to_string();
    assert!(
        message.contains("master bus cannot be frozen"),
        "拒绝必须带主总线原因：{message}"
    );
    assert!(
        !project.tracks[&master_id].is_frozen(),
        "被拒绝后主总线不得变成冻结态"
    );
}

#[test]
fn validate_rejects_a_frozen_master_bus() {
    let mut project = demo_project();
    let master_id = project.master_bus_track_id;
    project
        .tracks
        .get_mut(&master_id)
        .expect("演示工程必须有主总线")
        .frozen = Some(true);
    let error = project
        .validate()
        .expect_err("主总线 frozen=true 的工程必须在校验阶段被响亮拒绝");
    assert!(
        matches!(error, ModelError::MasterBusFrozen { id } if id == master_id),
        "应报 MasterBusFrozen 且点名主总线：{error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains("master bus cannot be frozen"),
        "拒绝文案必须带主总线不可冻结原因：{message}"
    );
}
