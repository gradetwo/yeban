//! 主总线全工程唯一（T-FIX-2016758，裁决 3954 F-04）：第二条 `TrackKind::Master` 必须被
//! **响亮拒绝**，而不是静默落盘、静默不接线。
//!
//! 判据形状：一个拒绝 + 一个放行。
//! - 拒绝对照：把工程现有主总线轨克隆一份、换个 id 再 `Op::AddTrack` ⇒ 报 `MasterBusAlreadyPresent`
//!   且点明已存在的那一条；工程轨数不变（拒绝即不落字节）。
//! - 放行对照：普通 MIDI 轨照常能加（守卫不能误伤正常建轨）。
//!
//! 红对照（修前）：删掉 op 层守卫后第一条断言会变成 `Ok(())` 且轨数 +1（静默落盘），本文件即红。

use yeban_model::error::ModelError;
use yeban_model::ops::Op;
use yeban_model::samples::{demo_id, demo_project};

#[test]
fn a_second_master_bus_track_is_rejected_and_named() {
    let mut project = demo_project();
    let master_id = project.master_bus_track_id;
    assert!(!master_id.is_nil(), "演示工程必须自带一条主总线轨");

    let mut second = project
        .tracks
        .get(&master_id)
        .expect("主总线轨必须在 tracks 里")
        .clone();
    second.id = demo_id("M9");
    second.name = "Second Master".to_owned();

    let before = project.tracks.len();
    let error = Op::AddTrack {
        track: second,
        index: None,
    }
    .apply(&mut project)
    .expect_err("第二条主总线必须被拒绝，不得静默落盘");

    match &error {
        ModelError::MasterBusAlreadyPresent { existing } => {
            assert_eq!(*existing, master_id, "拒绝信息必须点明已存在的那一条主总线")
        }
        other => panic!("期望 MasterBusAlreadyPresent，实得 {other:?}"),
    }
    let message = error.to_string();
    assert!(
        message.contains(&master_id.to_string()),
        "错误文案必须带上已存在的主总线 id：{message}"
    );
    assert!(
        message.contains("only one master bus"),
        "错误文案必须说明只允许一条主总线：{message}"
    );
    assert_eq!(
        project.tracks.len(),
        before,
        "被拒绝的新建不得改动工程（轨数不变）"
    );
    assert!(
        !project.tracks.contains_key(&demo_id("M9")),
        "被拒绝的第二条主总线不得留在工程里"
    );
}

#[test]
fn ordinary_tracks_still_go_through() {
    let mut project = demo_project();
    let template = project
        .tracks
        .values()
        .find(|track| track.kind != yeban_model::project::TrackKind::Master)
        .expect("演示工程必须有非主总线轨")
        .clone();

    let mut fresh = template;
    fresh.id = demo_id("P9");
    fresh.name = "Plain".to_owned();
    // 克隆会带走指向旧轨的自动化泳道与片段键，普通轨用例只验守卫不误伤建轨，先摘干净。
    fresh.automation_lanes.clear();
    fresh.clips.clear();

    let before = project.tracks.len();
    Op::AddTrack {
        track: fresh,
        index: None,
    }
    .apply(&mut project)
    .expect("普通轨必须照常能新建（守卫不得误伤）");
    assert_eq!(project.tracks.len(), before + 1);
}

#[test]
fn container_validation_rejects_a_second_master_bus_track_and_accepts_single() {
    let mut project = demo_project();
    let master_id = project.master_bus_track_id;
    assert!(
        project.validate().is_ok(),
        "对照：唯一主总线工程必须通过装载校验"
    );

    let mut second = project
        .tracks
        .get(&master_id)
        .expect("主总线轨必须在 tracks 里")
        .clone();
    second.id = demo_id("M8");
    second.name = "Master2".to_owned();
    project.tracks.insert(second.id, second);

    let error = project
        .validate()
        .expect_err("容器装载不得静默接受第二条 Master 轨");
    match &error {
        ModelError::MasterBusAlreadyPresent { existing } => {
            assert_eq!(*existing, master_id, "装载拒绝必须点明已存在的主总线")
        }
        other => panic!("期望 MasterBusAlreadyPresent，实得 {other:?}"),
    }
    assert!(
        error.to_string().contains("only one master bus"),
        "装载错误文案必须说明只允许一条主总线：{error}"
    );

    project.tracks.remove(&demo_id("M8"));
    assert!(
        project.validate().is_ok(),
        "删除幽灵第二条后，同一工程必须重新通过装载校验"
    );
}
