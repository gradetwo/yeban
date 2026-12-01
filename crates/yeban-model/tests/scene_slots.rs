//! Session 插槽模型判据：旧工程可加载、往返稳定、跨引用响亮拒收。

use yeban_model::project::YebanProjectV1;
use yeban_model::{EntityId, ModelError};

/// 旧工程（没有任何 `slots` 键）必须原样加载并往返，不因缺字段失败。
#[test]
fn legacy_scene_without_slots_loads_and_round_trips() {
    let project = yeban_model::samples::demo_project();
    let json = serde_json::to_string(&project).expect("demo_project 必须能序列化");
    assert!(
        !json.contains("\"slots\""),
        "空插槽必须 skip_serializing ⇒ 旧文件逐字节形态不变"
    );
    let loaded: YebanProjectV1 = serde_json::from_str(&json).expect("旧工程必须能加载");
    assert_eq!(loaded, project);
    let again = serde_json::to_string(&loaded).expect("加载后的工程必须能再序列化");
    assert_eq!(again, json, "无槽位工程的往返必须逐字节稳定");
}

/// 装了槽位 ⇒ 序列化写出 `slots`，再读回逐位相等，`validate` 通过。
#[test]
fn scene_slot_round_trips_with_canonical_ids() {
    let mut project = yeban_model::samples::demo_project();
    let (track_id, placement_id) = first_placement(&project);
    let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
    project
        .scenes
        .get_mut(&scene_id)
        .expect("场景身份来自同一张表")
        .slots
        .insert(track_id, placement_id);
    project.validate().expect("槽位指向本轨摆放时必须合法");

    let json = serde_json::to_string(&project).expect("带槽位工程必须能序列化");
    assert!(json.contains("\"slots\""), "非空槽位必须写出");
    let loaded: YebanProjectV1 = serde_json::from_str(&json).expect("带槽位工程必须能加载");
    assert_eq!(loaded, project, "槽位往返必须逐位相等");
    loaded.validate().expect("读回的槽位工程必须合法");
}

/// 槽位指向**别的轨**上的真实摆放 ⇒ 专门错误，不是含混的"摆放不存在"。
#[test]
fn scene_slot_on_other_track_is_rejected() {
    let mut project = yeban_model::samples::demo_project();
    let tracks: Vec<(EntityId, EntityId)> = project
        .tracks
        .values()
        .filter(|track| !track.clips.is_empty())
        .map(|track| {
            let placement = *track.clips.keys().next().expect("刚筛过非空");
            (track.id, placement)
        })
        .collect();
    assert!(tracks.len() >= 2, "夹具必须至少两条轨各有一条摆放");
    let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
    project
        .scenes
        .get_mut(&scene_id)
        .expect("场景身份来自同一张表")
        .slots
        .insert(tracks[0].0, tracks[1].1);
    assert!(matches!(
        project.validate(),
        Err(ModelError::SceneSlotTrackMismatch { .. })
    ));
}

fn first_placement(project: &YebanProjectV1) -> (EntityId, EntityId) {
    project
        .tracks
        .values()
        .find(|track| !track.clips.is_empty())
        .map(|track| {
            let placement = *track.clips.keys().next().expect("刚筛过非空");
            (track.id, placement)
        })
        .expect("demo_project 必须至少一条轨有摆放")
}
