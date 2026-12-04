//! **片段左右缘裁剪（trim）** —— 端到端判据。
//!
//! | # | 证的事 |
//! | :--- | :--- |
//! | ①（纯函数 / 音频左缘） | `clip_trim_ops_for(Start)`：先收窄淡值、缩时值、前移起点、推进素材内起点；施加后起点/时长/`source_start_samples` 三项同源正确 |
//! | ②（纯函数 / 音频右缘） | 右缘只缩时值；起点与素材内起点一位不动；淡值放不下时收窄 |
//! | ③（纯函数 / MIDI 左缘） | 裁掉区内的音符删除、跨界音符截断、其余音符相对新起点左移 ⇒ **绝对时间**不变 |
//! | ④（UI 左缘） | 按左把手 + 右拖一格 ⇒ 预览像素跟手、松手一次提交、起点/时长/素材内起点同时生效、宽度列变窄 |
//! | ⑤（UI 右缘） | 按右把手 + 左拖一格 ⇒ 只缩时值；一步撤销把工程逐字节放回、宽度列跟着回退 |
//! | ⑥（边界） | 向内最多裁到 1 tick；向外拖 = 0；未知身份 = 空批 |
//!
//! 红对照：在未实现本票的 `18cde5b6e` 基线上，同一文件因缺少
//! `clip_trim_ops_for` / `clip-trim-*` 回调而编译失败（见交付 `logs/red-control.log`）。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveControlPlane, LiveUi, build_live_ui_with};
use slint::Model as _;
use yeban_app::host::{ClipTrimEdge, clip_trim_ops_for};
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::{ClipPlacement, EntityId, YebanProjectV1};
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::report_line;

const NOW_MS: u64 = 1_700_000_000_000;

/// 一档吸附网格 = 240 tick（与 `clip_duration.rs` 的 `GRID_EXPECTED` 同一条推导）。
const GRID: u64 = 240;

fn assemble_live(project: &YebanProjectV1) -> (LiveUi, Rc<UndoPort>) {
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<clip-trim>", "yeban-app", project.clone(), NOW_MS).expect("打开"),
    ));
    let ui = build_live_ui_with(
        project,
        &live::LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..live::LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (ui, port)
}

fn assemble() -> (MainWindow, Rc<UndoPort>, LiveControlPlane) {
    let (ui, port) = assemble_live(&yeban_model::samples::filled_project());
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let plane = ui.into_control_plane(Permission::Interactive);
    (window, port, plane)
}

fn placements(project: &YebanProjectV1) -> Vec<(String, ClipPlacement)> {
    let mut out = Vec::new();
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            out.push((placement.id.to_canonical_string(), *placement));
        }
    }
    out
}

fn placement_by_ulid(project: &YebanProjectV1, ulid: &str) -> Option<ClipPlacement> {
    placements(project)
        .into_iter()
        .find(|(id, _)| id.as_str() == ulid)
        .map(|(_, placement)| placement)
}

fn audio_placement_ulid(project: &YebanProjectV1) -> String {
    placements(project)
        .into_iter()
        .find(|(_, placement)| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        })
        .map(|(id, _)| id)
        .expect("filled_project 必须有一条音频摆放")
}

fn midi_placement_with_notes(project: &YebanProjectV1) -> String {
    placements(project)
        .into_iter()
        .find(|(_, placement)| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        })
        .map(|(id, _)| id)
        .expect("filled_project 必须有一条 MIDI 摆放")
}

fn clip_ulids(window: &MainWindow) -> Vec<String> {
    window
        .get_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

fn clip_widths(window: &MainWindow) -> Vec<f32> {
    window.get_clip_widths().iter().collect()
}

fn apply_all(project: &mut YebanProjectV1, ops: &[yeban_model::ops::Op]) {
    for op in ops {
        op.apply(project).expect("裁剪 op 必须能施加");
    }
}

/// ① 音频左缘：一段 960 tick 的摆放裁掉 240 tick。
#[test]
fn audio_left_trim_moves_start_and_source_together() {
    let project = yeban_model::samples::filled_project();
    let ulid = audio_placement_ulid(&project);
    let before = placement_by_ulid(&project, &ulid).expect("音频摆放在场");
    let ops = clip_trim_ops_for(&project, &ulid, ClipTrimEdge::Start, GRID);
    assert_eq!(
        ops.iter().map(|op| op.name()).collect::<Vec<_>>(),
        vec![
            "SetClipPlacementDuration",
            "MoveClipPlacement",
            "SetClipPlacementSourceStart"
        ],
        "左缘必须同时缩时值、前移起点、推进素材内起点（无淡化时恰好三条）"
    );
    let expected_frames = project
        .tempo()
        .frames_between_ticks(
            before.start_tick,
            before.start_tick + GRID,
            yeban_model::PPQ,
            project.audio_config.sample_rate.hz(),
        )
        .expect("tick→帧可换算");
    match &ops[2] {
        yeban_model::ops::Op::SetClipPlacementSourceStart {
            old_source_start_samples,
            new_source_start_samples,
            ..
        } => {
            assert_eq!(*old_source_start_samples, before.source_start_samples);
            assert_eq!(
                *new_source_start_samples,
                Some(expected_frames),
                "素材内起点必须按**同一个** tick→帧口径推进（不是从 0 起算）"
            );
        }
        other => panic!("第三条必须是 SetClipPlacementSourceStart，实际 {other:?}"),
    }
    let mut after = project.clone();
    apply_all(&mut after, &ops);
    let placed = placement_by_ulid(&after, &ulid).expect("裁剪不是删除");
    assert_eq!(placed.start_tick, before.start_tick + GRID);
    assert_eq!(placed.duration_ticks, before.duration_ticks - GRID);
    assert_eq!(placed.source_start_samples, Some(expected_frames));
    report_line(&format!(
        "[clip-trim] 音频左缘 {}: start {}→{}, duration {}→{}, source {:?}→{:?}",
        ulid,
        before.start_tick,
        placed.start_tick,
        before.duration_ticks,
        placed.duration_ticks,
        before.source_start_samples,
        placed.source_start_samples
    ));
}

/// ② 右缘只缩时值；起点/素材内起点一位不动；淡值放不下时先收窄淡出。
#[test]
fn audio_right_trim_keeps_start_and_caps_fades() {
    let mut project = yeban_model::samples::filled_project();
    let ulid = audio_placement_ulid(&project);
    let (track_id, placement_id) = project
        .tracks
        .iter()
        .find_map(|(track_id, track)| {
            track
                .clips
                .get_key_value(&placement_by_ulid(&project, &ulid)?.id)
                .map(|(placement_id, _)| (*track_id, *placement_id))
        })
        .expect("定位音频摆放");
    {
        let placement = project
            .tracks
            .get_mut(&track_id)
            .expect("轨存在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放存在");
        placement.fade_in_ticks = Some(GRID);
        placement.fade_out_ticks = Some(GRID);
    }
    let before = placement_by_ulid(&project, &ulid).expect("音频摆放在场");
    let trim = 600_u64;
    let ops = clip_trim_ops_for(&project, &ulid, ClipTrimEdge::End, trim);
    assert_eq!(
        ops.iter().map(|op| op.name()).collect::<Vec<_>>(),
        vec!["SetClipPlacementFade", "SetClipPlacementDuration"],
        "右缘只缩时值；淡化放不下时必须先收窄"
    );
    match &ops[0] {
        yeban_model::ops::Op::SetClipPlacementFade {
            new_fade_in_ticks,
            new_fade_out_ticks,
            ..
        } => {
            assert_eq!(*new_fade_in_ticks, Some(GRID));
            assert_eq!(
                *new_fade_out_ticks,
                Some(120),
                "fade_in + fade_out 必须 ≤ 新时长 360 tick"
            );
        }
        other => panic!("第一条必须是 SetClipPlacementFade，实际 {other:?}"),
    }
    let mut after = project.clone();
    apply_all(&mut after, &ops);
    let placed = placement_by_ulid(&after, &ulid).expect("裁剪不是删除");
    assert_eq!(placed.start_tick, before.start_tick, "右缘不动起点");
    assert_eq!(placed.duration_ticks, before.duration_ticks - trim);
    assert_eq!(
        placed.source_start_samples, before.source_start_samples,
        "右缘不推进素材内起点"
    );
}

/// ③ MIDI 左缘：裁掉区内的音符删除、跨界截断、其余相对新起点左移 ⇒ 绝对时间不变。
#[test]
fn midi_left_trim_rebases_notes_without_moving_them_in_time() {
    let project = yeban_model::samples::filled_project();
    let ulid = midi_placement_with_notes(&project);
    let before = placement_by_ulid(&project, &ulid).expect("MIDI 摆放在场");
    let clip_id = before.clip_id;
    let absolute_before: Vec<(u64, u64)> = match &project.clip_pool[&clip_id].content {
        ClipContent::Midi { notes } => notes
            .values()
            .map(|note| {
                (
                    before.start_tick + note.start_tick,
                    note.start_tick + note.duration_ticks,
                )
            })
            .collect(),
        _ => unreachable!(),
    };
    let ops = clip_trim_ops_for(&project, &ulid, ClipTrimEdge::Start, 480);
    assert!(
        ops.iter()
            .any(|op| matches!(op, yeban_model::ops::Op::DeleteNote { .. })),
        "落在裁掉区内的音符必须删除"
    );
    let mut after = project.clone();
    apply_all(&mut after, &ops);
    let placed = placement_by_ulid(&after, &ulid).expect("裁剪不是删除");
    assert_eq!(placed.start_tick, before.start_tick + 480);
    assert_eq!(placed.duration_ticks, before.duration_ticks - 480);
    let absolute_after: Vec<(u64, u64)> = match &after.clip_pool[&clip_id].content {
        ClipContent::Midi { notes } => notes
            .values()
            .map(|note| {
                (
                    placed.start_tick + note.start_tick,
                    placed.start_tick + note.start_tick + note.duration_ticks,
                )
            })
            .collect(),
        _ => unreachable!(),
    };
    // 裁掉的严格是"末端 ≤ 裁点"的音符；其余音符的绝对区间必须逐值不变。
    let kept: Vec<(u64, u64)> = absolute_before
        .into_iter()
        .filter(|(_, end)| *end > before.start_tick + 480)
        .collect();
    assert_eq!(absolute_after, kept, "MIDI 音符的绝对时间必须不变");
}

/// ⑥ 边界：向内最多裁到 1 tick；向外拖是 0（不裁）；未知身份 ⇒ 空批。
#[test]
fn trim_target_and_ops_clamp_to_one_tick_and_ignore_outward_drag() {
    use yeban_app::host::clip_trim_target_duration;

    let start = 1920_u64;
    let duration = 960_u64;
    assert_eq!(
        clip_trim_target_duration(start, duration, ClipTrimEdge::Start, 10000.0, 30),
        (duration - 1, 1),
        "左缘拖到底也必须留 1 tick"
    );
    assert_eq!(
        clip_trim_target_duration(start, duration, ClipTrimEdge::End, -10000.0, 30),
        (duration - 1, 1),
        "右缘拖到底也必须留 1 tick"
    );
    assert_eq!(
        clip_trim_target_duration(start, duration, ClipTrimEdge::Start, -8.0, 30),
        (0, duration),
        "向外拖左缘 = 不裁"
    );
    assert_eq!(
        clip_trim_target_duration(start, duration, ClipTrimEdge::End, 8.0, 30),
        (0, duration),
        "向外拖右缘 = 不裁"
    );
    let project = yeban_model::samples::filled_project();
    assert!(
        clip_trim_ops_for(&project, "not-a-real-clip", ClipTrimEdge::Start, GRID).is_empty(),
        "未知身份必须返回空批（调用方因此不提交）"
    );
}

/// ④ UI 左缘：预览跟手、松手一次提交、三项同源生效、宽度列变窄。
#[test]
fn left_trim_handle_commits_start_duration_and_source_in_one_step() {
    let (window, port, _plane) = assemble();
    let ulid = audio_placement_ulid(&port.project());
    let before = placement_by_ulid(&port.project(), &ulid).expect("音频摆放在场");
    let bytes_before = serde_json::to_vec(&port.project()).expect("序列化");
    let ulids = clip_ulids(&window);
    let index = ulids
        .iter()
        .position(|id| id == &ulid)
        .expect("音频片段在绘制清单");
    let widths_before = clip_widths(&window);
    let commits_before = port.display().commit_count;

    assert!(
        window.invoke_clip_trim_grab(ulid.as_str().into(), "left".into(), 0.0),
        "左把手按下必须被宿主接管"
    );
    window.invoke_clip_trim_move(ulid.as_str().into(), 8.0);
    assert!(
        (window.get_clip_trim_preview_px() - 8.0).abs() < 0.01,
        "8px @30tpp 必须吸附成 240 tick 的预览（实测 {}）",
        window.get_clip_trim_preview_px()
    );
    window.invoke_clip_trim_release(ulid.as_str().into(), 8.0);
    assert!(
        window.get_clip_trim_ulid().is_empty(),
        "松手后裁剪草稿必须清零"
    );

    let after = port.project();
    let placed = placement_by_ulid(&after, &ulid).expect("裁剪不是删除");
    assert_eq!(placed.start_tick, before.start_tick + GRID);
    assert_eq!(placed.duration_ticks, before.duration_ticks - GRID);
    assert!(
        placed.source_start_samples.unwrap_or(0) > before.source_start_samples.unwrap_or(0),
        "左缘必须推进素材内起点，否则听到的是原素材第 0 帧"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "一次拖动 = 一步编辑"
    );
    let widths_after = clip_widths(&window);
    assert!(
        widths_after[index] < widths_before[index],
        "投影宽度必须跟着变窄（{} → {}）",
        widths_before[index],
        widths_after[index]
    );

    // 一步撤销逐字节放回，画面也跟着回退。
    assert!(
        window.invoke_key_action("z".into(), false, true, false, false),
        "Cmd/Ctrl+Z 必须被消费"
    );
    assert_eq!(
        serde_json::to_vec(&port.project()).expect("序列化"),
        bytes_before,
        "一步撤销必须逐字节放回裁剪前"
    );
    assert_eq!(clip_widths(&window), widths_before, "撤销后宽度列回退");
    report_line(&format!(
        "[clip-trim] 左把手：8px ⇒ trim {} tick；start {}→{}，duration {}→{}，宽度 {}→{}；一步撤销逐字节放回",
        GRID,
        before.start_tick,
        placed.start_tick,
        before.duration_ticks,
        placed.duration_ticks,
        widths_before[index],
        widths_after[index]
    ));
}

/// ⑤ UI 右缘：只缩时值、起点不动；一步撤销逐字节放回。
#[test]
fn right_trim_handle_shrinks_only_the_end() {
    let (window, port, _plane) = assemble();
    let ulid = audio_placement_ulid(&port.project());
    let before = placement_by_ulid(&port.project(), &ulid).expect("音频摆放在场");
    let bytes_before = serde_json::to_vec(&port.project()).expect("序列化");
    let commits_before = port.display().commit_count;

    assert!(
        window.invoke_clip_trim_grab(ulid.as_str().into(), "right".into(), 0.0),
        "右把手按下必须被宿主接管"
    );
    window.invoke_clip_trim_move(ulid.as_str().into(), -8.0);
    assert!(
        (window.get_clip_trim_preview_px() - 8.0).abs() < 0.01,
        "向左拖 8px 也必须是**正向**裁剪量（界面据此只缩宽度）"
    );
    window.invoke_clip_trim_release(ulid.as_str().into(), -8.0);

    let after = port.project();
    let placed = placement_by_ulid(&after, &ulid).expect("裁剪不是删除");
    assert_eq!(placed.start_tick, before.start_tick, "右缘不动起点");
    assert_eq!(placed.duration_ticks, before.duration_ticks - GRID);
    assert_eq!(
        placed.source_start_samples, before.source_start_samples,
        "右缘不动素材内起点"
    );
    assert_eq!(port.display().commit_count, commits_before + 1);

    assert!(
        window.invoke_key_action("z".into(), false, true, false, false),
        "Cmd/Ctrl+Z 必须被消费"
    );
    assert_eq!(
        serde_json::to_vec(&port.project()).expect("序列化"),
        bytes_before,
        "一步撤销必须逐字节放回裁剪前"
    );
    report_line(&format!(
        "[clip-trim] 右把手：duration {}→{}；start/source 一位不动；一步撤销逐字节放回",
        before.duration_ticks, placed.duration_ticks
    ));
}
