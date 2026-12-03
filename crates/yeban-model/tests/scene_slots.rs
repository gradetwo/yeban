//! Session 插槽模型判据：旧工程可加载、往返稳定、跨引用响亮拒收。

use yeban_model::project::YebanProjectV1;
use yeban_model::{EntityId, ModelError, Op};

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

/// 槽位指向不存在的摆放必须响亮拒收（摆放身份口径下的"悬空片段"等价物；
/// 原 T-FIX-822 的悬空片段拒收判据在摆放身份口径下的形态）。
#[test]
fn scene_slot_with_missing_placement_is_rejected() {
    let mut project = yeban_model::samples::demo_project();
    let (track_id, _) = first_display_placement(&project);
    let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
    project
        .scenes
        .get_mut(&scene_id)
        .expect("场景身份来自同一张表")
        .slots
        .insert(track_id, EntityId::new());
    assert!(matches!(
        project.validate(),
        Err(ModelError::ClipPlacementNotFound { .. })
    ));
}

/// 删轨必须把该轨在各场景行里的槽位一起清掉，否则下一次 `validate()` 会因
/// 悬空轨道引用拒收整份文档（T-FIX-822 的删除级联；T-FIX-2004298 的摆放
/// 身份口径下同样适用）。
#[test]
fn removing_a_track_cleans_its_scene_slots() {
    let mut project = yeban_model::samples::demo_project();
    let (track_id, placement_id) = first_display_placement(&project);
    let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
    project
        .scenes
        .get_mut(&scene_id)
        .expect("场景身份来自同一张表")
        .slots
        .insert(track_id, placement_id);
    project.validate().expect("装槽位后必须合法");
    project.remove_track(&track_id).expect("删轨必须成功");
    project
        .validate()
        .expect("删轨后槽位必须已清理，工程仍合法");
    assert!(
        project
            .scenes
            .get(&scene_id)
            .expect("场景仍在")
            .slots
            .is_empty(),
        "删轨必须清掉该轨在场景行里的槽位"
    );
}

/// 删片段池条目必须把指向它的槽位一起清掉：槽位值是摆放身份，摆放指向被删
/// 片段的槽位在 `validate()` 里会被判 `ClipNotFound`。
///
/// ⚠ 这里只钉槽位清理，不钉 `validate()` 全绿：`remove_clip` 不处理时间轴
/// 摆放的悬空引用（既有行为，原 T-FIX-822 回执 §5），删片段后轨上摆放仍
/// 指向已删片段，`validate()` 会因摆放判 `ClipNotFound`。那是另一条既有
/// 契约，不在本单偷偷改。
#[test]
fn removing_a_clip_cleans_slots_pointing_at_it() {
    let mut project = yeban_model::samples::demo_project();
    let (track_id, placement_id) = first_display_placement(&project);
    let clip_id = project.tracks[&track_id].clips[&placement_id].clip_id;
    let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
    project
        .scenes
        .get_mut(&scene_id)
        .expect("场景身份来自同一张表")
        .slots
        .insert(track_id, placement_id);
    project.validate().expect("装槽位后必须合法");
    project.remove_clip(&clip_id).expect("删片段必须成功");
    assert!(
        project
            .scenes
            .get(&scene_id)
            .expect("场景仍在")
            .slots
            .is_empty(),
        "删片段必须清掉指向它的槽位"
    );
}

/// 删摆放必须把指向该摆放的槽位一起清掉，否则下一次 `validate()` 会因
/// 悬空摆放引用拒收整份文档（与删轨 / 删片段同一条删除级联口径）。
#[test]
fn removing_a_placement_cleans_scene_slots() {
    let mut project = yeban_model::samples::demo_project();
    let (track_id, placement_id) = first_display_placement(&project);
    let placement = project.tracks[&track_id].clips[&placement_id];
    let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
    project
        .scenes
        .get_mut(&scene_id)
        .expect("场景身份来自同一张表")
        .slots
        .insert(track_id, placement_id);
    project.validate().expect("装槽位后必须合法");
    Op::RemoveClipPlacement {
        track_id,
        placement_id,
        previous_placement: placement,
    }
    .apply(&mut project)
    .expect("删摆放必须成功");
    project
        .validate()
        .expect("删摆放后槽位必须已清理，工程仍合法");
    assert!(
        project
            .scenes
            .get(&scene_id)
            .expect("场景仍在")
            .slots
            .is_empty(),
        "删摆放必须清掉指向它的槽位"
    );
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

fn first_display_placement(project: &YebanProjectV1) -> (EntityId, EntityId) {
    project
        .display_track_ids()
        .into_iter()
        .find_map(|track_id| {
            project.tracks.get(&track_id).and_then(|track| {
                track
                    .clips
                    .keys()
                    .next()
                    .map(|placement| (track_id, *placement))
            })
        })
        .expect("demo_project 必须至少一条显示轨有摆放")
}
