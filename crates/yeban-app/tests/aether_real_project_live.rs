//! 真实 `.yeban` 工程在**活窗口**里的导入 / 编辑 / 混音端到端判据。
//!
//! 真实 `.yeban` 容器经 `YEBAN_REAL_PROJECT=<path>` 注入；设置后必须走
//! `open_project_file` 打开，并断言工程非空。
//!
//! CI 未设置该变量时退回 `samples::filled_project()`，并由
//! `[aether-project-source]` 打印 `synthetic`。两种输入走同一条编辑链路，
//! 但替身结果不得写成真实工程覆盖。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use slint::{ComponentHandle, Model};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::ProductionLoop;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig};
use yeban_model::{EntityId, MidiNote, YebanProjectV1};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::tree_from_element_root;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

mod aether_project_support;

fn midi_note_count(project: &YebanProjectV1) -> usize {
    project
        .clip_pool
        .values()
        .map(|entry| match &entry.content {
            ClipContent::Midi { notes } => notes.len(),
            _ => 0,
        })
        .sum()
}

fn project_under_test() -> (YebanProjectV1, String) {
    let loaded = aether_project_support::load("aether_real_project_live");
    let mut project = loaded.project;
    // 编辑判据需要 MIDI 片段作为落点；作用域切换判据（T-FIX-765）需要
    // **两个带音符且有摆放**的片段。真工程自带，等价夹具只有一条 MIDI
    // 摆放 ⇒ 在第一条有摆放的轨上补第二条（片段 + 摆放 + 一颗音符）。
    let placed_note_clips = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .filter(|placement| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .and_then(|entry| entry.content.notes())
                .is_some_and(|notes| !notes.is_empty())
        })
        .count();
    if placed_note_clips < 2 {
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "aether-live-clip-b".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::from([(note_id, MidiNote::new(note_id, 0, 62, 960))]),
                },
            },
        );
        let placement_id = EntityId::new();
        let track = project
            .tracks
            .values_mut()
            .find(|track| !track.clips.is_empty())
            .expect("夹具必须有一条带摆放的轨");
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 7680,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
    }
    (project, loaded.source)
}

/// 生产装配的同一条路径：`build_main_window` + `src/main.rs` 的完整 `wire_*` 清单
/// （走带 / 键位 / 卷帘 / 编排滚轮 / 移轨 / 设备架 / 侧栏 / 发送 / 宏 / 撤销）+
fn wire_full_production_surface(
    ui: &yeban_app::ui::MainWindow,
    undo: &Rc<UndoPort>,
    engine: &Rc<RefCell<yeban_app::engine_host::EngineHost>>,
    project_rc: &Rc<RefCell<YebanProjectV1>>,
    view_cell: &Rc<RefCell<ViewState>>,
) {
    let input = Rc::new(RefCell::new(yeban_app::input::InputContext::default()));
    host::wire_input(ui, Rc::clone(&input));
    host::wire_transport(
        ui,
        Rc::clone(engine),
        Some(Rc::clone(project_rc)),
        Some(Rc::clone(undo)),
    );
    host::wire_view_callbacks(ui);
    host::wire_keys(
        ui,
        input,
        Some(Rc::clone(undo)),
        Some(Rc::clone(engine)),
        Some(Rc::clone(project_rc)),
    );
    host::wire_bpm_commit(ui, undo);
    host::wire_mixer_edit(ui, undo);
    host::wire_track_arm(ui);
    host::wire_track_select(ui, undo);
    host::wire_tool_select(ui, Some(Rc::clone(undo)));
    host::wire_track_strip(ui, undo);
    host::wire_undo(ui, undo);
    host::wire_track_reorder(ui, undo);
    host::wire_track_height_drag(ui, undo);
    host::wire_zoom_controls(ui, undo);
    host::wire_arrangement_wheel(ui, undo);
    host::wire_arrangement_hscroll(ui, undo);
    host::wire_track_rename(ui, undo);
    host::wire_automation_lane_click(ui, undo);
    host::wire_clip_create(ui, undo);
    host::wire_clip_drag(ui, undo);
    host::wire_roll_edit(ui, undo);
    host::wire_humanize_dialog(ui, Some(Rc::clone(undo)));
    host::wire_send_strip(ui, undo);
    host::wire_macro_panel(ui, undo);
    let _ = host::wire_device_rack(ui, undo);
    host::wire_scene_launch(ui, Rc::clone(engine), Rc::clone(view_cell));
    host::wire_proposal_drawer(ui, yeban_app::proposals::ProposalSource::none());
    host::wire_clip_scope(ui, Rc::clone(view_cell), Some(Rc::clone(undo)));
    host::wire_ruler_seek(ui, Rc::clone(engine), Rc::clone(view_cell));
    let _overview_state = yeban_app::song_overview::wire_song_overview(
        ui,
        Rc::clone(engine),
        Rc::clone(view_cell),
        Some(Rc::clone(undo)),
    );
    host::wire_section_seek(ui, Rc::clone(engine), Rc::clone(view_cell));
    host::wire_sidebar_contents(ui, Rc::clone(view_cell));
    host::wire_aether_actions(
        ui,
        Rc::clone(undo),
        Rc::clone(engine),
        Rc::clone(view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
}

/// T-FIX-914 的判据装配：与生产同一条 `wire_full_production_surface`
/// （含 `wire_aether_actions` 的四处提交出口），⛔ 不用 live_surface 的缩减装配。
fn assemble_for_commit_rejection() -> (
    LivePort<yeban_app::ui::MainWindow>,
    Rc<UndoPort>,
    ProductionLoop,
) {
    let (project, source) = project_under_test();
    assert!(
        source.starts_with("real ") || source.starts_with("synthetic "),
        "工程来源必须被明确标注"
    );
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<T-FIX-914 rejection>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口必须装配成功");
    let ui = live.ui();
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let project_rc = Rc::new(RefCell::new(project.clone()));
    wire_full_production_surface(ui, &undo, &engine, &project_rc, &view_cell);
    (live, undo, production)
}

fn commit_count(undo: &UndoPort) -> usize {
    undo.display().commit_count
}

fn assert_actionable_rejected(ui: &yeban_app::ui::MainWindow, action: &str) {
    let module = ui.get_module_status_text();
    assert!(
        module.contains(action),
        "模块回执必须点名动作 `{action}`，实测 {module:?}"
    );
    assert!(!ui.get_module_status_succeeded(), "模块回执必须标成失败态");
    let toast = ui.get_toast_message();
    assert!(
        toast.contains(action),
        "提示条必须点名动作 `{action}`，实测 {toast:?}"
    );
    assert!(ui.get_toast_is_error(), "提示条必须标成错误级");
    assert!(ui.get_show_floating_toast(), "提示条必须真的显示");
    for (label, text) in [("module-status-text", &module), ("toast-message", &toast)] {
        assert!(
            text.contains("工程没有变化"),
            "{label} 必须说清工程没有变化，实测 {text:?}"
        );
        assert!(
            text.contains("再试一次"),
            "{label} 必须给可执行下一步“再试一次”，实测 {text:?}"
        );
    }
    assert_eq!(toast, module, "提示条与模块回执必须是同一份统一回执");
}

/// T-FIX-914：推子提交被拒 ⇒ 错误级统一回执；一次性开关用掉后同手势落库。
#[test]
fn a_refused_mixer_fader_uses_unified_error_receipt() {
    let (live, undo, _production) = assemble_for_commit_rejection();
    let ui = live.ui();
    let before_project = undo.project();
    let track_id = ui.get_track_ids().row_data(0).expect("界面至少一条轨");
    let id = track_id.as_str().parse::<EntityId>().expect("fixture ULID");
    let before_db = before_project.tracks[&id].volume_db;
    let target_db = if before_db > -6.0 { -9.0 } else { -3.0 };
    let before_commits = commit_count(&undo);

    undo.refuse_next_commit_for_test();
    ui.invoke_track_volume_changed(1, target_db);
    assert_actionable_rejected(ui, "推子提交");
    assert_eq!(undo.project(), before_project, "被拒绝 ⇒ 工程一位不改");
    assert_eq!(commit_count(&undo), before_commits);

    ui.invoke_track_volume_changed(1, target_db);
    assert!((undo.project().tracks[&id].volume_db - target_db).abs() < 1e-3);
    assert_eq!(commit_count(&undo), before_commits + 1);
}

/// T-FIX-914：声像提交被拒 ⇒ 错误级统一回执；一次性开关用掉后同手势落库。
#[test]
fn a_refused_mixer_pan_uses_unified_error_receipt() {
    let (live, undo, _production) = assemble_for_commit_rejection();
    let ui = live.ui();
    let before_project = undo.project();
    let track_id = ui.get_track_ids().row_data(0).expect("界面至少一条轨");
    let id = track_id.as_str().parse::<EntityId>().expect("fixture ULID");
    let before_pan = before_project.tracks[&id].pan;
    let target_pan = if before_pan > 0.0 { -0.5 } else { 0.5 };
    let before_commits = commit_count(&undo);

    undo.refuse_next_commit_for_test();
    ui.invoke_track_pan_changed(1, target_pan);
    assert_actionable_rejected(ui, "声像提交");
    assert_eq!(undo.project(), before_project, "被拒绝 ⇒ 工程一位不改");
    assert_eq!(commit_count(&undo), before_commits);

    ui.invoke_track_pan_changed(1, target_pan);
    assert!((undo.project().tracks[&id].pan - target_pan).abs() < 1e-3);
    assert_eq!(commit_count(&undo), before_commits + 1);
}

/// T-FIX-914：切换音色被拒 ⇒ 错误级统一回执；一次性开关用掉后同手势提交。
#[test]
fn a_refused_instrument_switch_uses_unified_error_receipt() {
    let (live, undo, _production) = assemble_for_commit_rejection();
    let ui = live.ui();
    let before_project = undo.project();
    let before_commits = commit_count(&undo);

    undo.refuse_next_commit_for_test();
    ui.invoke_track_instrument_change(1, "synth:metallic".into());
    assert_actionable_rejected(ui, "切换音色");
    assert_eq!(undo.project(), before_project, "被拒绝 ⇒ 工程一位不改");
    assert_eq!(commit_count(&undo), before_commits);

    ui.invoke_track_instrument_change(1, "synth:metallic".into());
    assert_eq!(commit_count(&undo), before_commits + 1);
}

/// T-FIX-914：新建音符被拒 ⇒ 错误级统一回执＋卷帘状态行同一份；开关用掉后真落笔。
#[test]
fn a_refused_note_create_uses_unified_error_receipt_in_roll() {
    let (live, undo, _production) = assemble_for_commit_rejection();
    let ui = live.ui();
    let before_project = undo.project();
    let before_notes = midi_note_count(&before_project);
    let before_commits = commit_count(&undo);

    undo.refuse_next_commit_for_test();
    ui.invoke_piano_note_create(3, 8);
    assert_actionable_rejected(ui, "新建音符");
    assert_eq!(
        ui.get_roll_edit_status().to_string(),
        ui.get_toast_message().to_string(),
        "卷帘状态行必须保留同一份错误级回执"
    );
    assert_eq!(undo.project(), before_project, "被拒绝 ⇒ 工程一位不改");
    assert_eq!(midi_note_count(&undo.project()), before_notes);
    assert_eq!(commit_count(&undo), before_commits);

    ui.invoke_piano_note_create(3, 8);
    assert_eq!(midi_note_count(&undo.project()), before_notes + 1);
    assert_eq!(commit_count(&undo), before_commits + 1);
}

/// 真实 `.yeban`（或等价 `filled_project()`）在活窗口里走通全链（含 Q2 回归）与
/// `wire_aether_actions`。报告 Q2 的教训：判据若只接一小撮接线，轨道重排与设备旁通
/// 会在“缩减装配”下静默无效，全绿也证明不了产品接线没断。
#[test]
fn real_project_import_edit_and_mix_in_a_live_window() {
    let (project, source) = project_under_test();
    assert!(
        source.starts_with("real ") || source.starts_with("synthetic "),
        "工程来源必须被明确标注"
    );
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<aether-live>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口必须装配成功");
    let ui = live.ui();
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let project_rc = Rc::new(RefCell::new(project.clone()));

    wire_full_production_surface(ui, &undo, &engine, &project_rc, &view_cell);

    // ① 导入：真工程投影必须注入新 UI 的结构数组（不是 .slint 里的硬编码演示轨道）。
    assert!(view.tracks.len() >= 2, "工程必须有多轨，否则判据是空绿");
    assert_eq!(
        ui.get_tracks().row_count(),
        view.tracks.len(),
        "导入: tracks"
    );
    // T-FIX-2005461：判据过期修正。D5（提交 307d4961ad）起，宿主只注入
    // **完整落在卷帘网格内**、且按选中轨/片段取作用域的音符
    // （`ViewState::visible_notes_scoped` + `retain_note_boxes_within`），
    // 而 `view.notes` 是工程全量投影 —— 二者本就不再等长。断言的初衷是
    // "真工程数据进了 UI，不是 .slint 硬编码演示音符"，这一条仍然成立：
    // UI 数组必须非空、不多于全量投影，且**按投影顺序**全部来自真工程。
    let ui_note_ids: Vec<String> = (0..ui.get_note_ulids().row_count())
        .filter_map(|idx| ui.get_note_ulids().row_data(idx).map(|s| s.to_string()))
        .collect();
    let projected_ids: Vec<String> = view.notes.iter().map(|note| note.id.clone()).collect();
    assert!(
        !ui_note_ids.is_empty(),
        "导入: 卷帘必须至少可见一颗真工程音符，否则这条判据是空绿"
    );
    assert!(
        ui_note_ids.len() <= projected_ids.len(),
        "导入: UI 音符不得多于工程全量投影"
    );
    let mut cursor = 0usize;
    for id in &ui_note_ids {
        let offset = projected_ids[cursor..]
            .iter()
            .position(|projected| projected == id)
            .expect("导入: 每个 UI 音符都必须来自真工程投影，不得是硬编码演示音符");
        cursor += offset + 1;
    }
    assert_eq!(
        ui.get_track_mutes().row_count(),
        view.tracks.len(),
        "导入: 混音数组等长"
    );
    eprintln!(
        "[import] tracks={} clips={} notes={} ui-tracks={} ui-notes={}",
        view.tracks.len(),
        view.clips.len(),
        view.notes.len(),
        ui.get_tracks().row_count(),
        ui.get_note_ulids().row_count()
    );

    // ①a 片段块：身份 = 摆放身份，宽度 = 真实时值 / 当前缩放（报告反馈②）。
    let blocks = ui.get_timeline_blocks();
    let tpp = u32::try_from(ui.get_roll_ticks_per_pixel())
        .unwrap_or(1)
        .max(1);
    assert_eq!(blocks.row_count(), view.clips.len(), "片段块数量");
    for (index, clip) in view.clips.iter().enumerate() {
        let block = blocks.row_data(index).expect("块与投影同序等长");
        assert_eq!(
            block.clip_ulid.as_str(),
            clip.placement_id,
            "块身份必须是摆放身份（点击靠它选中片段）"
        );
        let expected = (clip.duration_ticks as f32 / tpp as f32).max(12.0);
        assert!(
            (block.width_px - expected).abs() < 1.5,
            "片段 {} 的块宽 {} 与真实时值换算的 {expected} 不一致",
            clip.clip_name,
            block.width_px
        );
    }
    eprintln!(
        "[clips] {} 个块的宽度/身份与投影一致 (ticks-per-pixel={tpp})",
        view.clips.len()
    );

    // ①b [Q3] 走带 TEMPO 读数 = 工程 BPM（`.slint` 默认 124 只能在没有工程时出现）。
    let expected_bpm = i32::try_from((view.bpm_millis + 500) / 1000).unwrap_or(0);
    assert_eq!(
        ui.get_bpm_val(),
        expected_bpm,
        "TEMPO 读数必须等于工程 BPM（投影 {:.2}）",
        view.bpm
    );
    eprintln!(
        "[transport] bpm-val={} project={:.2}",
        ui.get_bpm_val(),
        view.bpm
    );

    // ①c [Q4] 通道检查器的插入槽 = 该轨**真实设备链**（空链时为空槽 / SFZ 路径）。
    let ui_tracks = ui.get_tracks();
    for (index, track) in view.tracks.iter().enumerate() {
        let row = ui_tracks.row_data(index).expect("ui tracks 与投影同序等长");
        let expected = [
            track
                .devices
                .first()
                .map(String::as_str)
                .or(track.sampler_path.as_deref())
                .unwrap_or(""),
            track.devices.get(1).map_or("", String::as_str),
            track.devices.get(2).map_or("", String::as_str),
        ];
        let actual = [
            row.insert1.as_str(),
            row.insert2.as_str(),
            row.insert3.as_str(),
        ];
        assert_eq!(
            actual, expected,
            "轨道 {} 的插入槽必须是真实设备链 {:?}",
            track.name, expected
        );
        for fabricated in [
            "Pro-QLinear 8",
            "Glue Comp VCA",
            "Wavetable MPE",
            "Audio Clip",
        ] {
            assert!(
                !actual.contains(&fabricated) || expected.contains(&fabricated),
                "轨道 {} 出现了工程里不存在的插入设备 {fabricated}",
                track.name
            );
        }
    }
    eprintln!(
        "[inserts] {} 条轨的插入槽均来自真实设备链",
        view.tracks.len()
    );

    // ①d [Q6] 标尺 / 网格的刻度与片段块同源：小节宽 = 相邻小节线之差，
    // 第 N 小节的标尺 x = `bar_positions[N]`（旧版写死 1..36 / 64px）。
    assert!(view.bar_positions.len() >= 2, "工程至少要有两小节");
    let spacing = view.bar_positions[1] - view.bar_positions[0];
    assert!(
        (ui.get_bar_width_px() - spacing).abs() < 1e-3,
        "小节宽必须等于投影间距 {spacing}，实测 {}",
        ui.get_bar_width_px()
    );
    let bar_count = usize::try_from(ui.get_bar_count()).expect("正整数");
    assert!(
        bar_count >= 2 && bar_count <= view.bar_positions.len(),
        "可见小节数 {bar_count} 必须在 2..={} 内",
        view.bar_positions.len()
    );
    // T-FIX-1442：小节边界来自拍号图，逐小节宽度可以不同（变拍号小节更窄）；
    // 标尺 x 必须逐项等于 bar_ticks 的像素投影，⛔ 不再用 index × 统一小节宽外推。
    let ticks_per_pixel = view.bar_ticks[1] / spacing as u64;
    for index in 0..bar_count {
        let ruler_x = yeban_app::bridge::tick_to_px(view.bar_ticks[index], ticks_per_pixel)
            .expect("tick_to_px") as f32;
        assert!(
            (ruler_x - view.bar_positions[index]).abs() < 1e-3,
            "第 {} 小节的标尺 x={ruler_x} 与投影 {} 不一致",
            index + 1,
            view.bar_positions[index]
        );
    }
    eprintln!(
        "[ruler] {bar_count}/{} 小节可见, 小节宽 {}px, 与 bar_positions 逐项一致",
        view.bar_positions.len(),
        ui.get_bar_width_px()
    );

    let first_track = *undo
        .try_project()
        .expect("撤销端口有活跃工程")
        .tracks
        .keys()
        .next()
        .expect("工程至少一条轨道");

    // ② 混音 - 静音：新 UI 的 track-toggle-mute 必须提交真实 Op::SetTrackMute。
    // 注意: UI 的 track-ids 是显示序, 工程的 tracks 是按 EntityId 排序的 BTreeMap,
    // 两者不必同序 ⇒ 断言"工程里某一条轨的 mute 翻转"而不是钉死某一条。
    let mute_snapshot =
        |p: &YebanProjectV1| -> Vec<bool> { p.tracks.values().map(|track| track.mute).collect() };
    let mutes_before = mute_snapshot(&undo.try_project().unwrap());
    ui.invoke_track_toggle_mute(1);
    let mutes_after = mute_snapshot(&undo.try_project().unwrap());
    assert_ne!(mutes_before, mutes_after, "静音必须改工程，不是只改视图态");
    eprintln!("[mix/mute] {mutes_before:?} -> {mutes_after:?}");

    // ③ 混音 - 推子：track-volume-changed 必须提交 Op::SetParam(TrackVolume)。
    ui.invoke_track_volume_changed(1, -6.0);
    let volumes: Vec<f32> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|track| track.volume_db)
        .collect();
    assert!(
        volumes.iter().any(|db| (db - (-6.0)).abs() < 1e-3),
        "推子 dB 必须落到工程某条轨，实测 {volumes:?}"
    );
    eprintln!("[mix/fader] volumes={volumes:?}");

    // ④ 混音 - 声相：Op::SetParam(TrackPan) 落到工程，重投影后 UI 的 track-pans 跟上。
    let pan_before = undo.try_project().unwrap().tracks[&first_track].pan;
    let new_pan = if pan_before > 0.0 { -0.5 } else { 0.5 };
    let pan_op = yeban_model::Op::SetParam {
        target: yeban_model::AutomationTarget::TrackPan {
            track_id: first_track,
        },
        old_val: pan_before,
        new_val: new_pan,
    };
    undo.commit_ops(NOW_MS + 1, "aether: 声相", vec![pan_op])
        .expect("声相 Op 必须被接受");
    let pan_after = undo.try_project().unwrap().tracks[&first_track].pan;
    assert!((pan_after - new_pan).abs() < 1e-3, "声相必须落到工程");
    let panned_view = ViewState::from_project(&undo.try_project().unwrap()).expect("重投影");
    host::apply_view(ui, &panned_view, 1440.0, 0.0);
    assert_eq!(
        ui.get_track_pans().row_count(),
        view.tracks.len(),
        "重投影后声相数组必须等长"
    );
    eprintln!("[mix/pan] {pan_before} -> {pan_after}");

    // ⑤ 编辑 - 新建音符：piano-note-create 必须提交 Op::AddNote 并重投影 UI。
    let notes_before = midi_note_count(&undo.try_project().unwrap());
    let ui_notes_before = ui.get_note_ulids().row_count();
    ui.invoke_piano_note_create(3, 8);
    let notes_after = midi_note_count(&undo.try_project().unwrap());
    assert_eq!(notes_after, notes_before + 1, "新建音符必须改工程");
    assert_eq!(
        ui.get_note_ulids().row_count(),
        ui_notes_before + 1,
        "重投影后 UI 的 notes 数组必须跟上工程"
    );
    eprintln!(
        "[edit/note] project {notes_before} -> {notes_after}, ui {ui_notes_before} -> {}",
        ui.get_note_ulids().row_count()
    );

    // ⑥ [Q2] 轨道重排：`track-reorder-step` 必须提交 `Op::MoveTrack`。
    // 这条链路只有生产装配（`wire_track_reorder`）才存在 ⇒ 断言它真改工程顺序。
    let order_before = undo.try_project().unwrap().track_order.clone();
    ui.invoke_track_reorder_step(0, 1);
    let order_after = undo.try_project().unwrap().track_order.clone();
    assert_ne!(
        order_before, order_after,
        "轨道重排必须改工程的显示顺序，不是只改视图态"
    );
    assert_eq!(
        ui.get_track_ids().row_count(),
        view.tracks.len(),
        "重排后 UI 的 track-ids 必须重投影"
    );
    eprintln!(
        "[reorder] order {} -> {}",
        order_before.len(),
        order_after.len()
    );

    // ⑦ [Q2] 设备旁通：`device-bypass-toggle` 必须提交真实 Op（工程里的 bypassed 翻转）。
    // 只从**非主总线**轨里选目标（设备架的可编辑面就是展示轨）——主总线不在
    // UI 的 `track-ids` 里，选不到它。
    let current_project = undo.try_project().unwrap();
    let bypass_target = view
        .tracks
        .iter()
        .find_map(|track| {
            let track_id = track.id.parse::<EntityId>().ok()?;
            let device = current_project.tracks.get(&track_id)?.devices.first()?;
            Some((track_id, device.id, device.bypassed))
        })
        .expect("工程至少有一台展示轨设备，否则本项是空绿");
    let canonical = bypass_target.0.to_canonical_string();
    let track_ids = ui.get_track_ids();
    let ui_index = (0..track_ids.row_count())
        .find(|index| {
            track_ids
                .row_data(*index)
                .is_some_and(|id| id.as_str() == canonical)
        })
        .expect("设备所在轨必须在 UI 的 track-ids 里");
    ui.invoke_track_select(i32::try_from(ui_index).expect("轨道下标"));
    ui.invoke_device_bypass_toggle(bypass_target.1.to_string().into());
    let bypassed_after = undo
        .try_project()
        .unwrap()
        .tracks
        .get(&bypass_target.0)
        .and_then(|track| {
            track
                .devices
                .iter()
                .find(|device| device.id == bypass_target.1)
        })
        .map(|device| device.bypassed)
        .expect("设备必须在工程里");
    assert_ne!(
        bypass_target.2, bypassed_after,
        "设备旁通必须改工程里的 bypassed 位"
    );
    eprintln!("[device] bypass {} -> {bypassed_after}", bypass_target.2);

    // ⑧ [N1-N9 + Pan/Instrument 回归] 在同一个活窗口里逐项验证：
    // [N8] TimelineBlockData.note_count 反映真实音符密度
    let blocks = ui.get_timeline_blocks();
    assert!(blocks.row_count() >= 2);
    assert!(
        blocks.iter().any(|b| !b.is_audio && b.note_count > 0),
        "[N8] MIDI 时间块必须带出真实音符数 note_count > 0"
    );
    let audio_blocks: Vec<_> = blocks.iter().filter(|b| b.is_audio).collect();
    assert!(
        !audio_blocks.is_empty(),
        "[N8] 测试工程必须至少投影出 1 个音频时间块"
    );
    assert!(
        audio_blocks.iter().all(|b| b.note_count == 0),
        "[N8] 音频时间块的 note_count 必须为 0"
    );

    // [N7] 双击片段与 apply-dock-tab 必须双向同步而不回弹
    let first_clip_ulid = ui.get_clip_ulids().row_data(0).expect("至少一个片段");
    ui.invoke_clip_double_click(first_clip_ulid);
    assert!(ui.get_show_lower_dock(), "[N7] 双击片段必须展开底部面板");
    assert_eq!(ui.get_console_tab(), 0, "[N7] 双击片段应切至钢琴卷帘 tab=0");
    assert_eq!(
        ui.global::<yeban_app::ui::Theme<'_>>()
            .get_active_dock_tab()
            .as_str(),
        "pianoroll",
        "[N7] Theme.active-dock-tab 必须保持为 pianoroll"
    );
    ui.invoke_apply_dock_tab("mixer".into());
    assert_eq!(ui.get_console_tab(), 1);
    assert_eq!(
        ui.global::<yeban_app::ui::Theme<'_>>()
            .get_active_dock_tab()
            .as_str(),
        "mixer"
    );
    ui.invoke_apply_dock_tab("pianoroll".into());

    // [N6 + P1] 动态定位当前带设备的 MIDI 轨(第⑥步重排可能移动了它的下标)
    let (midi_ui_idx, track0_id) = {
        let proj = undo.try_project().unwrap();
        let ids = ui.get_track_ids();
        (0..ids.row_count())
            .find_map(|idx| {
                let s = ids.row_data(idx)?;
                let tid = s.as_str().parse::<EntityId>().ok()?;
                let track = proj.tracks.get(&tid)?;
                (track.kind == yeban_model::project::TrackKind::Midi && !track.devices.is_empty())
                    .then_some((i32::try_from(idx).unwrap(), tid))
            })
            .expect("工程至少一条带设备的 MIDI 轨")
    };
    ui.invoke_track_select(midi_ui_idx);
    assert_eq!(
        ui.get_selected_track_index(),
        midi_ui_idx + 1,
        "[N6] 选中 MIDI 轨同步"
    );
    ui.invoke_track_pan_changed(midi_ui_idx + 1, -0.5);
    assert!(
        (undo.try_project().unwrap().tracks[&track0_id].pan + 0.5).abs() < 1e-3,
        "track-pan-changed 必须提交 Op::SetParam(TrackPan)"
    );
    assert_eq!(
        ui.get_track_pans()
            .row_data(usize::try_from(midi_ui_idx).unwrap())
            .as_ref()
            .map(slint::SharedString::as_str),
        Some("L50")
    );
    ui.invoke_track_instrument_change(midi_ui_idx + 1, "synth:metallic".into());
    assert_eq!(
        undo.try_project().unwrap().tracks[&track0_id].devices[0].name,
        "FM Bell",
        "track-instrument-change 必须更新内置合成器音色预设"
    );

    // [N3] 新建一条无片段的 MIDI 轨并选中：在卷帘写入音符应自动为该轨新建 MIDI 片段、
    // 写入音符并置可见状态提示（不得误写他轨，且单步可撤销）。
    let track0_midi_clip_id = undo.try_project().unwrap().tracks[&track0_id]
        .clips
        .values()
        .find(|p| {
            undo.try_project()
                .unwrap()
                .clip_pool
                .get(&p.clip_id)
                .is_some_and(|e| e.content.notes().is_some())
        })
        .map(|p| p.clip_id);
    let track0_notes_before = track0_midi_clip_id
        .map(|cid| {
            undo.try_project().unwrap().clip_pool[&cid]
                .content
                .notes()
                .unwrap()
                .len()
        })
        .unwrap_or(0);

    ui.invoke_track_create_midi();
    let new_idx = i32::try_from(ui.get_track_ids().row_count() - 1).expect("新轨下标");
    let new_track_id = ui
        .get_track_ids()
        .row_data(usize::try_from(new_idx).unwrap())
        .unwrap()
        .as_str()
        .parse::<EntityId>()
        .unwrap();
    ui.invoke_track_select(new_idx);
    assert_eq!(
        ui.get_selected_track_index(),
        new_idx + 1,
        "[N6] 选中新轨同步"
    );
    ui.set_selected_clip_ulid("".into());
    ui.set_roll_edit_status("".into());
    let count_before_n3 = midi_note_count(&undo.try_project().unwrap());
    ui.invoke_piano_note_create(2, 0);
    let proj_after_n3 = undo.try_project().unwrap();
    assert_eq!(
        midi_note_count(&proj_after_n3),
        count_before_n3 + 1,
        "[N3] 空 MIDI 轨写音符应自动创建片段并写入 1 颗音符"
    );
    assert_eq!(
        proj_after_n3.tracks[&new_track_id].clips.len(),
        1,
        "[N3] 应在当前选中空 MIDI 轨自动建立 1 条 MIDI 片段"
    );
    if let Some(cid0) = track0_midi_clip_id {
        assert_eq!(
            proj_after_n3.clip_pool[&cid0]
                .content
                .notes()
                .unwrap()
                .len(),
            track0_notes_before,
            "[N3] 不得误写入已有 MIDI 轨片段"
        );
    }
    assert!(
        !ui.get_roll_edit_status().is_empty() && !ui.get_toast_message().is_empty(),
        "[N3] 自动建片段写音符必须在 roll-edit-status 与 toast 明确反馈"
    );
    ui.invoke_undo_step();
    let proj_after_n3_undo = undo.try_project().unwrap();
    assert_eq!(midi_note_count(&proj_after_n3_undo), count_before_n3);
    assert!(
        proj_after_n3_undo.tracks[&new_track_id].clips.is_empty(),
        "[N3] 单步撤销应完整回滚自动新建的片段与音符"
    );
    ui.set_selected_clip_ulid("".into());

    // [N2 & N4] 在新选中轨建片段后写越界低音 row=48 / step=80 (start_tick=19200)。
    // N4 的 pitch 跟卷帘当前窗口走：T-FIX-2005610 起行号→音高用
    // pitch_for_roll_row_with_base(row, roll_base_pitch)，不再是固定 84 基
    // （84 - 48 = 36 是旧口径）。此处作用域是新建空轨（无音符），窗口回
    // 中性 base=60，故 row 48 → 60 + 15 - 48 = 27，仍低于 69。
    ui.invoke_clip_create();
    let new_clip_id = undo.try_project().unwrap().tracks[&new_track_id]
        .clips
        .values()
        .next()
        .expect("新建轨应刚创建片段")
        .clip_id;
    ui.invoke_piano_note_create(48, 80);
    let proj_after_n2 = undo.try_project().unwrap();
    if let Some(cid0) = track0_midi_clip_id {
        assert_eq!(
            proj_after_n2.clip_pool[&cid0]
                .content
                .notes()
                .unwrap()
                .len(),
            track0_notes_before,
            "[N2] 不得误写入已有 MIDI 轨片段"
        );
    }
    let created_notes: Vec<_> = proj_after_n2.clip_pool[&new_clip_id]
        .content
        .notes()
        .unwrap()
        .values()
        .collect();
    assert_eq!(created_notes.len(), 1, "[N2] 必须写入当前选中轨新建片段");
    let created_note_id = created_notes[0].id;
    // 与卷帘当前窗口的行号换算一致（T-FIX-2005610 后不再是固定 84 基）。
    let expected_pitch = yeban_app::bridge::pitch_for_roll_row_with_base(
        48,
        u8::try_from(ui.get_roll_base_pitch()).expect("卷帘 base 应在合法音高内"),
    )
    .expect("row 48 应在合法音高内");
    assert_eq!(
        created_notes[0].pitch, expected_pitch,
        "[N4] 写音符的音高必须与卷帘当前窗口的行号换算一致"
    );
    assert!(
        expected_pitch < 69,
        "[N4] 应支持低于 69 的低音区，实测 {expected_pitch}"
    );
    assert_eq!(
        created_notes[0].start_tick, 19200,
        "[N4] 应支持超过 64 步的 step=80"
    );

    // [N1] 同会话内不重开直接改力度 / 删除刚刚新建的音符
    let live_after_create = host::project_with_view_state(&proj_after_n2, ui).expect("重投影失败");
    let created_note_str = created_note_id.to_string();
    let created_ui_id = live_after_create
        .notes
        .iter()
        .find(|n| n.id == created_note_str)
        .map(|n| i32::try_from(n.index + 1).unwrap())
        .expect("新建音符必须在实时投影中");
    ui.invoke_piano_note_velocity(created_ui_id, 55);
    assert_eq!(
        undo.try_project().unwrap().clip_pool[&new_clip_id]
            .content
            .notes()
            .unwrap()[&created_note_id]
            .velocity,
        55,
        "[N1] 同会话内新建音符必须能被力度调整命中"
    );
    let count_before_del = midi_note_count(&undo.try_project().unwrap());
    ui.invoke_piano_note_delete(created_ui_id);
    assert_eq!(
        midi_note_count(&undo.try_project().unwrap()),
        count_before_del - 1,
        "[N1] 同会话内新建音符必须能被删除"
    );
    assert!(
        !undo.try_project().unwrap().clip_pool[&new_clip_id]
            .content
            .notes()
            .unwrap()
            .contains_key(&created_note_id),
        "[N1] 删除命中的必须是刚才新建的那颗音符"
    );

    // [N9] 工具=铅笔(digit=2 -> ToolDrag::ResizeDuration) 拖拽改变音符时值
    ui.invoke_track_select(midi_ui_idx);
    ui.invoke_tool_selected(2);
    let live_view = host::project_with_view_state(&undo.try_project().unwrap(), ui).expect("投影");
    let scroll_x = ui.get_roll_scroll_x().max(0.0);
    // 目标音符必须落在当前纵向窗口内：窗口外音高在命中测试里被裁掉
    // （钳到边道的绘制位置不算可抓），只按 x 选会选到抓不起的音符。
    let (win_lo, win_hi) = (ui.get_roll_min_pitch(), ui.get_roll_max_pitch());
    let target_note = live_view
        .notes
        .iter()
        .find(|n| {
            n.x >= scroll_x
                && n.x < scroll_x + 900.0
                && i32::from(n.pitch) >= win_lo
                && i32::from(n.pitch) <= win_hi
        })
        .expect("纵向窗口内至少一个可见音符")
        .clone();
    let note_entity = target_note.id.parse::<EntityId>().unwrap();
    let dur_before = target_note.duration_ticks;
    // 抓取点必须取界面实际绘制的坐标（note-positions/note-ys 已按当前
    // roll-base-pitch 重投影）；投影原始 y 是默认基音帧，基音被选轨取景
    // 移动后会差出数个泳道，命中测试按当前基音换算必然落空。
    let ui_idx = (0..ui.get_note_ulids().row_count())
        .find(|&idx| {
            ui.get_note_ulids()
                .row_data(idx)
                .is_some_and(|id| id.as_str() == target_note.id)
        })
        .expect("目标音符必须在界面可见数组里");
    let painted_x = ui.get_note_positions().row_data(ui_idx).unwrap_or(0.0);
    let painted_y = ui.get_note_ys().row_data(ui_idx).unwrap_or(0.0);
    let (px, py) = yeban_app::bridge::host_to_painted(painted_x + 2.0, painted_y + 4.0);
    // T-FIX-673：`note-drag-grab` 第三参数是活卷帘上报的力度车道顶沿；铅笔路径不读它，
    // 但直接调回调必须传真值，⛔ 不拿 0 污染缓存。从树几何现算（泳道顶沿 − 卷帘根顶沿）。
    let lane_top = {
        let tree = tree_from_element_root(ui, None).expect("[N9] 抓控件树");
        let roll = tree
            .find_by_id("piano-roll-scroll-area")
            .expect("[N9] piano-roll-scroll-area 必须在树里")
            .bounds
            .expect("[N9] piano-roll-scroll-area 必须有几何");
        let lane = tree
            .find_by_id("piano-roll-velocity-lane")
            .expect("[N9] piano-roll-velocity-lane 必须在树里")
            .bounds
            .expect("[N9] piano-roll-velocity-lane 必须有几何");
        lane.y as f32 - roll.y as f32
    };
    assert!(
        ui.invoke_note_drag_grab(px, py, lane_top),
        "[N9] ToolDrag::ResizeDuration 必须能抓起音符"
    );
    ui.invoke_note_drag_move(px + 48.0, py);
    ui.invoke_note_drag_release(px + 48.0, py);
    let dur_after = undo
        .try_project()
        .unwrap()
        .clip_pool
        .values()
        .find_map(|entry| {
            entry
                .content
                .notes()?
                .get(&note_entity)
                .map(|n| n.duration_ticks)
        })
        .expect("音符必须在工程里");
    assert!(
        dur_after > dur_before,
        "[N9] ToolDrag::ResizeDuration 松手必须增加 duration_ticks ({dur_before} -> {dur_after})"
    );

    // [T-FIX-765] 切换片段作用域后旧音符选区必须失效：
    // 红对照：删掉 host::clear_note_selection_for_scope_change 的两个调用点 ⇒
    // 切到 B 后 Delete 仍按旧 selected-ulids 删掉 A 的音符，本段即红。
    let project_now = undo.try_project().expect("工程");
    let scope_view = ViewState::from_project(&project_now).expect("投影");
    let with_notes: Vec<(String, String)> = scope_view
        .clip_ulids()
        .iter()
        .zip(scope_view.clips.iter())
        .filter_map(|(ulid, placement)| {
            let notes = project_now
                .clip_pool
                .get(&placement.clip_id.parse::<EntityId>().ok()?)?
                .content
                .notes()?;
            (!notes.is_empty()).then(|| (ulid.clone(), placement.clip_id.clone()))
        })
        .collect();
    assert!(
        with_notes.len() >= 2,
        "判据需要两个带音符的片段，实际 {}",
        with_notes.len()
    );
    let (clip_a, clip_a_pool_id) = &with_notes[0];
    let (clip_b, _) = &with_notes[1];
    ui.invoke_clip_select(clip_a.clone().into());
    let note_a_text = scope_view
        .notes
        .iter()
        .find(|note| &note.clip_id == clip_a_pool_id)
        .expect("A 片段必须有音符")
        .id
        .clone();
    let note_a_id = note_a_text.parse::<EntityId>().expect("音符 ULID");
    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(vec![
        slint::SharedString::from(note_a_text),
    ])));
    ui.set_selected_note_count(1);
    let count_before_scope_switch = midi_note_count(&project_now);

    ui.invoke_clip_select(clip_b.clone().into());
    assert_eq!(
        ui.get_selected_note_count(),
        0,
        "[T-FIX-765] 作用域切换后选区读数必须归零"
    );
    assert_eq!(
        ui.get_selected_ulids().row_count(),
        0,
        "[T-FIX-765] 旧片段音符不得留在选区里"
    );

    // Delete 走真键盘回调（key-action → apply_action → DeleteSelection）。
    assert!(ui.invoke_key_action("\u{7f}".into(), false, false, false, false));
    let after_delete = undo.try_project().expect("删除后的工程");
    assert_eq!(
        midi_note_count(&after_delete),
        count_before_scope_switch,
        "[T-FIX-765] Delete 不得删掉切换后看不见的旧片段音符"
    );
    assert!(
        after_delete.clip_pool.values().any(|entry| {
            entry
                .content
                .notes()
                .is_some_and(|notes| notes.contains_key(&note_a_id))
        }),
        "[T-FIX-765] A 片段的音符必须原样留在工程里"
    );
}
