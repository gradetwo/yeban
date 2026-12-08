//! UI-TEST-002 / ARCH-UI-005: exercise each Aether registration on a live window.
//! The matrix compares the runtime probes with the current wiring functions.
//! YEBAN_REAL_PROJECT overrides the labelled synthetic fixture when supplied.
//!
//! 装配顺序与 `main.rs::run_gui` 一致: 先接旧回调(转发目标), 最后
//! [`yeban_app::host::wire_aether_actions`] 用 `on_*` 覆盖语义接管新回调。

use std::cell::RefCell;
use std::rc::Rc;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::ProductionLoop;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

mod aether_project_support;

const NOW_MS: u64 = 1_700_000_000_000;

fn registered_callbacks<'a>(source: &'a str, wiring: &str) -> Vec<&'a str> {
    let declaration = format!("pub fn {wiring}(");
    let body = source
        .lines()
        .skip_while(|line| !line.starts_with(&declaration));
    let mut body = body.skip(1);
    let mut callbacks = Vec::new();
    loop {
        let line = body
            .next()
            .unwrap_or_else(|| panic!("missing body of {wiring}"));
        if line == "}" {
            return callbacks;
        }
        let trimmed = line.trim_start();
        if let Some((name, _)) = trimmed
            .strip_prefix("ui.")
            .and_then(|rest| rest.split_once('('))
            && name.starts_with("on_")
        {
            callbacks.push(name);
        } else if let Some(rest) = trimmed.strip_prefix("on_ui!(ui, ") {
            // `on_ui!` macro registration is the same as a direct `ui.on_*` call:
            // the parser must recognise both forms, otherwise callbacks wired
            // through the macro are reported as missing from the registry.
            if let Some((name, _)) = rest.split_once(',') {
                let name = name.trim();
                if name.starts_with("on_") {
                    callbacks.push(name);
                }
            }
        } else if trimmed == "on_ui!(" {
            // Multi-line `on_ui!` form is not parsed; fail loudly instead of
            // silently dropping a registration from the expected set.
            panic!(
                "registered_callbacks: multi-line on_ui! form in {wiring} is not parsed; extend the parser"
            );
        }
    }
}

fn note_ids(project: &YebanProjectV1) -> Vec<yeban_model::EntityId> {
    let mut ids = Vec::new();
    for entry in project.clip_pool.values() {
        if let yeban_model::project::ClipContent::Midi { notes } = &entry.content {
            ids.extend(notes.keys().cloned());
        }
    }
    ids
}

fn note_velocity(project: &YebanProjectV1, id: &yeban_model::EntityId) -> Option<u8> {
    project
        .clip_pool
        .values()
        .find_map(|entry| match &entry.content {
            yeban_model::project::ClipContent::Midi { notes } => notes.get(id).map(|n| n.velocity),
            _ => None,
        })
}

fn device_param_value(project: &YebanProjectV1) -> Option<f32> {
    project.tracks.values().find_map(|track| {
        track
            .devices
            .iter()
            .find_map(|dev| dev.params.first().map(|p| p.value))
    })
}

/// 按当前接线名单验证活窗口回调及其可观测副作用。
#[test]
fn all_registered_aether_callbacks_reach_real_handlers_in_a_live_window() {
    let loaded = aether_project_support::load("aether_callback_matrix");
    assert!(
        loaded.source.starts_with("real ") || loaded.source.starts_with("synthetic "),
        "工程来源必须被明确标注"
    );
    let project = loaded.project;
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<aether-matrix>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let project_rc = Rc::new(RefCell::new(project.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    host::apply_language(ui, yeban_app::cli::Language::ZhCn);

    // ---- 生产同款的旧回调装配(转发目标) ----
    host::wire_transport(
        ui,
        Rc::clone(&engine),
        Some(Rc::clone(&project_rc)),
        Some(Rc::clone(&undo)),
    );
    host::wire_view_callbacks(ui);
    host::wire_keys(
        ui,
        Rc::new(RefCell::new(InputContext::default())),
        Some(Rc::clone(&undo)),
        Some(Rc::clone(&engine)),
        Some(Rc::clone(&project_rc)),
    );
    host::wire_bpm_commit(ui, &undo);
    host::wire_mixer_edit(ui, &undo);
    host::wire_track_arm(ui);
    host::wire_track_select(ui, &undo);
    host::wire_tool_select(ui, Some(Rc::clone(&undo)));
    host::wire_track_strip(ui, &undo);
    host::wire_undo(ui, &undo);
    host::wire_scene_launch(ui, Rc::clone(&engine), Rc::clone(&view_cell));
    host::wire_clip_scope(ui, Rc::clone(&view_cell), Some(Rc::clone(&undo)));
    host::wire_sidebar_contents(ui, Rc::clone(&view_cell));
    // 录音腿用显式静音源工厂: 与 CI/本机有没有声卡无关, 状态机一定被真实驱动。
    let recorder = host::wire_record(
        ui,
        Some(Rc::clone(&project_rc)),
        Some(Rc::clone(&undo)),
        yeban_app::record_wav::RecordPlan::production(),
        Rc::new(yeban_app::record_device::SilenceFactory),
        Rc::new(host::UiRecordOutcome),
    );
    // 生产桥接层最后注册(覆盖语义)。
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    let source = include_str!("../src/host.rs");
    let mut expected: Vec<_> = [
        "wire_aether_callbacks",
        "wire_aether_actions",
        "wire_trigger_shortcut",
    ]
    .into_iter()
    .flat_map(|function| registered_callbacks(source, function))
    .collect();
    #[cfg(not(debug_assertions))]
    {
        let debug_only = ["on_ara_bind_cancel", "on_ara_bind_drain_requested"];
        expected.retain(|name| !debug_only.contains(name));
        eprintln!(
            "[matrix] release profile skips two ARA probes: debug worker fixture unavailable"
        );
    }
    expected.sort_unstable();

    let journal = || engine.borrow().transport_journal().len();
    let mut invoked = Vec::new();
    let mut failed = Vec::new();
    macro_rules! hit {
        ($name:expr, $ok:expr, $detail:expr) => {{
            invoked.push(format!("on_{}", $name.replace('-', "_")));
            let n = invoked.len();
            let total = expected.len();
            if $ok {
                eprintln!("[matrix {n:02}/{total}] {}: {}", $name, $detail);
            } else {
                failed.push($name);
                eprintln!("[matrix {n:02}/{total}] {} FAILED: {}", $name, $detail);
            }
        }};
    }

    // 01 transport-toggle-play -> 引擎走带命令
    let before = journal();
    ui.invoke_transport_toggle_play();
    hit!(
        "transport-toggle-play",
        journal() > before,
        format!("引擎命令日志 {} -> {}", before, journal())
    );

    // 02 transport-toggle-rec -> 真实驱动 Recorder 状态机(与设备无关)。
    let before = recorder.borrow().is_recording();
    ui.invoke_transport_toggle_rec();
    let after = recorder.borrow().is_recording();
    ui.invoke_transport_toggle_rec(); // 配对停止
    hit!(
        "transport-toggle-rec",
        before != after,
        format!(
            "Recorder.is_recording {before} -> {after}, 停录后 {}",
            recorder.borrow().is_recording()
        )
    );

    // 03 transport-toggle-loop -> ToggleCycle(写 cycle-enabled 视图态)
    let before = ui.get_cycle_enabled();
    ui.invoke_transport_toggle_loop();
    hit!(
        "transport-toggle-loop",
        ui.get_cycle_enabled() != before,
        format!("cycle-enabled {} -> {}", before, ui.get_cycle_enabled())
    );

    // 04 transport-rewind -> Stop + Seek(0)
    let before = journal();
    ui.invoke_transport_rewind();
    hit!(
        "transport-rewind",
        journal() > before,
        format!(
            "引擎命令日志 {} -> {}, position={}",
            before,
            journal(),
            engine.borrow().transport().position_ticks
        )
    );

    // 05 transport-set-bpm -> Op::SetTempo(改工程)
    ui.invoke_transport_set_bpm(132);
    let bpm = undo.try_project().expect("工程").bpm;
    hit!(
        "transport-set-bpm",
        (bpm - 132.0).abs() < 1e-6,
        format!("project.bpm = {bpm}")
    );

    // 06 transport-set-scale -> Op::SetKeySignature + scale-text
    ui.invoke_transport_set_scale("D Major".into());
    let key = undo.try_project().expect("工程").key_signature;
    hit!(
        "transport-set-scale",
        key.is_some() && ui.get_scale_text().as_str() == "D 大调",
        format!(
            "key_signature = {key:?}, scale-text = {}",
            ui.get_scale_text()
        )
    );

    // 07 trigger-shortcut -> 空格 = PlayPause(引擎走带命令)
    let before = journal();
    ui.invoke_trigger_shortcut(" ".into(), slint::language::KeyEvent::default());
    hit!(
        "trigger-shortcut",
        journal() > before,
        format!("引擎命令日志 {} -> {}", before, journal())
    );

    // 08 track-selected -> selected-track-index
    ui.invoke_track_selected(2);
    hit!(
        "track-selected",
        ui.get_selected_track_index() == 2,
        format!("selected-track-index = {}", ui.get_selected_track_index())
    );

    // 09 track-toggle-mute -> Op::SetTrackMute(工程 mute 集合变化)
    let before: Vec<bool> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.mute)
        .collect();
    ui.invoke_track_toggle_mute(1);
    let after: Vec<bool> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.mute)
        .collect();
    hit!(
        "track-toggle-mute",
        before != after,
        format!("工程 mute 集合 {before:?} -> {after:?}")
    );

    // 10 track-toggle-solo -> Op::SetTrackSolo
    let before: Vec<bool> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.solo)
        .collect();
    ui.invoke_track_toggle_solo(1);
    let after: Vec<bool> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.solo)
        .collect();
    hit!(
        "track-toggle-solo",
        before != after,
        format!("工程 solo 集合 {before:?} -> {after:?}")
    );

    // 11 track-toggle-polarity -> Op::SetTrackPolarity(工程 invert_polarity 集合变化)
    let before: Vec<bool> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.invert_polarity.unwrap_or(false))
        .collect();
    ui.invoke_track_toggle_polarity(1);
    let after: Vec<bool> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.invert_polarity.unwrap_or(false))
        .collect();
    hit!(
        "track-toggle-polarity",
        before != after,
        format!("工程极性反转集合 {before:?} -> {after:?}")
    );

    // The installed record control only arms audio tracks. Use the same
    // display order as the host and check the specific row toggles both ways.
    let arm_row = project
        .display_track_ids()
        .iter()
        .position(|id| project.tracks[id].kind == yeban_model::TrackKind::Audio)
        .expect("the callback matrix needs an audio track for record arm");
    let arm_id = i32::try_from(arm_row + 1).expect("one-based visible track id");
    let before = ui.get_track_arms().row_data(arm_row).unwrap_or(false);
    ui.invoke_track_toggle_arm(arm_id);
    let after = ui.get_track_arms().row_data(arm_row);
    ui.invoke_track_toggle_arm(arm_id);
    let restored = ui.get_track_arms().row_data(arm_row);
    hit!(
        "track-toggle-arm",
        after == Some(!before) && restored == Some(before),
        format!("audio row {arm_row} arm {before} -> {after:?} -> {restored:?}")
    );

    // 12 track-volume-changed -> Op::SetParam(TrackVolume)
    ui.invoke_track_volume_changed(1, -6.0);
    let vols: Vec<f32> = undo
        .try_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.volume_db)
        .collect();
    hit!(
        "track-volume-changed",
        vols.iter().any(|v| (v + 6.0).abs() < 1e-3),
        format!("工程 volumes = {vols:?}")
    );

    // 13 track-add-requested -> Op::AddTrack
    let before = undo.try_project().unwrap().tracks.len();
    ui.invoke_track_add_requested();
    let after = undo.try_project().unwrap().tracks.len();
    hit!(
        "track-add-requested",
        after > before,
        format!("工程轨道数 {before} -> {after}")
    );

    // 14 edit-tool-selected -> active-tool(工具档位)
    let before = ui.get_active_tool();
    ui.invoke_edit_tool_selected("draw".into());
    hit!(
        "edit-tool-selected",
        ui.get_active_tool() != before,
        format!("active-tool {} -> {}", before, ui.get_active_tool())
    );

    // 15 command-execute("播放") -> 分派到 toggle_play(引擎命令)
    let before = journal();
    ui.invoke_command_execute("播放".into());
    hit!(
        "command-execute",
        journal() > before,
        format!("引擎命令日志 {} -> {}", before, journal())
    );

    // 16 piano-note-create -> Op::AddNote
    let before = note_ids(&undo.try_project().unwrap()).len();
    ui.invoke_piano_note_create(3, 8);
    let after = note_ids(&undo.try_project().unwrap()).len();
    hit!(
        "piano-note-create",
        after == before + 1,
        format!("工程音符数 {before} -> {after}")
    );

    // 17 piano-note-delete -> Op::DeleteNote(按 UI 音符 id 定位工程音符)
    let ui_notes_before = ui.get_note_ulids().row_count();
    let before = note_ids(&undo.try_project().unwrap()).len();
    ui.invoke_piano_note_delete(1);
    let after = note_ids(&undo.try_project().unwrap()).len();
    hit!(
        "piano-note-delete",
        after == before.saturating_sub(1),
        format!("工程音符数 {before} -> {after}, ui-notes-before={ui_notes_before}")
    );

    // 18 piano-note-velocity -> Op::ModifyNoteVelocity
    let ids = note_ids(&undo.try_project().unwrap());
    let target = ids.first().copied();
    let before = target.and_then(|id| note_velocity(&undo.try_project().unwrap(), &id));
    // UI id 2 对应视图里第 2 个音符; 取工程里与该音符匹配的实体做 old_vel 校验,
    // 这里直接断言"有音符的力度被改成 42"。
    ui.invoke_piano_note_velocity(2, 42);
    let changed = note_ids(&undo.try_project().unwrap())
        .iter()
        .any(|id| note_velocity(&undo.try_project().unwrap(), id) == Some(42));
    hit!(
        "piano-note-velocity",
        changed,
        format!("工程里出现 velocity=42 的音符 (before={before:?})")
    );

    // 19 piano-note-split -> Op::SetNoteTiming + Op::AddNote
    let before = note_ids(&undo.try_project().unwrap()).len();
    ui.invoke_piano_note_split(3);
    let after = note_ids(&undo.try_project().unwrap()).len();
    hit!(
        "piano-note-split",
        after == before + 1,
        format!("工程音符数 {before} -> {after}")
    );

    // 20 piano-note-select -> note-selected + selected-note-count
    ui.invoke_piano_note_select(1);
    let selected: Vec<bool> = ui.get_note_selected().iter().collect();
    hit!(
        "piano-note-select",
        ui.get_selected_note_count() == 1 && selected.iter().any(|v| *v),
        format!(
            "selected-note-count = {}, note-selected 命中 {} 项",
            ui.get_selected_note_count(),
            selected.iter().filter(|v| **v).count()
        )
    );

    // 21 piano-step-toggle -> 无则 Op::AddNote / 有则 Op::DeleteNote
    let before = note_ids(&undo.try_project().unwrap()).len();
    ui.invoke_piano_step_toggle(5, 20);
    let after = note_ids(&undo.try_project().unwrap()).len();
    hit!(
        "piano-step-toggle",
        after != before,
        format!("工程音符数 {before} -> {after} (切换)")
    );

    // 22 device-param-changed -> Op::SetParam(DeviceParam)
    let before = device_param_value(&undo.try_project().unwrap());
    ui.invoke_device_param_changed("wavetable".into(), "cutoff".into(), 777.0);
    let after = device_param_value(&undo.try_project().unwrap());
    hit!(
        "device-param-changed",
        before.is_some() && after.is_some() && (after.unwrap() - 777.0).abs() < 1e-3,
        format!("工程设备参数 {before:?} -> {after:?}")
    );

    // 23 scene-trigger -> invoke_scene_launch(写 scene-launch-status 真实回执)
    ui.invoke_scene_trigger(0);
    hit!(
        "scene-trigger",
        !ui.get_scene_launch_status().as_str().is_empty(),
        format!("scene-launch-status = {}", ui.get_scene_launch_status())
    );

    // 24 clip-trigger -> invoke_clip_select(写 selected-clip-ulid)
    ui.invoke_clip_trigger(1, 0);
    hit!(
        "clip-trigger",
        !ui.get_selected_clip_ulid().as_str().is_empty(),
        format!("selected-clip-ulid = {}", ui.get_selected_clip_ulid())
    );

    // 25 chord-audition -> 真实引擎 NoteOn/Off 事件(通道批量写调用计数 +1)
    let channel_before = engine.borrow().event_bulk_push_calls();
    ui.invoke_chord_audition("Cmaj".into());
    let status = ui.get_module_status().to_string();
    let channel_after = engine.borrow().event_bulk_push_calls();
    hit!(
        "chord-audition",
        ui.get_module_status_succeeded()
            && status.contains("引擎事件通道已调用")
            && channel_after > channel_before,
        format!("module-status = {status}, 引擎事件通道调用 {channel_before} -> {channel_after}")
    );

    // 26 piano-key-audition -> 真实引擎 NoteOn/Off 事件
    let channel_before = engine.borrow().event_bulk_push_calls();
    ui.invoke_piano_key_audition("C4".into(), 3);
    let status = ui.get_module_status().to_string();
    let channel_after = engine.borrow().event_bulk_push_calls();
    hit!(
        "piano-key-audition",
        ui.get_module_status_succeeded()
            && status.contains("引擎事件通道已调用")
            && channel_after > channel_before,
        format!("module-status = {status}, 引擎事件通道调用 {channel_before} -> {channel_after}")
    );

    // 27 browser-item-load -> sidebar-search + 真实过滤投影
    ui.invoke_browser_item_load("pad".into());
    hit!(
        "browser-item-load",
        ui.get_sidebar_search().as_str() == "pad",
        format!("sidebar-search = {}", ui.get_sidebar_search())
    );

    // 28 dock-tab-selected -> console-tab (与 app.slint apply-dock-tab 同序:
    // pianoroll=0, mixer=1, devices=2, stacked=3; "piano" 是 pianoroll 的别名)
    ui.invoke_dock_tab_selected("pianoroll".into());
    let pianoroll_tab = ui.get_console_tab();
    ui.invoke_dock_tab_selected("piano".into());
    let piano_tab = ui.get_console_tab();
    ui.invoke_dock_tab_selected("mixer".into());
    let mixer_tab = ui.get_console_tab();
    ui.invoke_dock_tab_selected("devices".into());
    let devices_tab = ui.get_console_tab();
    ui.invoke_dock_tab_selected("stacked".into());
    let stacked_tab = ui.get_console_tab();
    hit!(
        "dock-tab-selected",
        pianoroll_tab == 0
            && piano_tab == 0
            && mixer_tab == 1
            && devices_tab == 2
            && stacked_tab == 3,
        format!(
            "console-tab pianoroll={pianoroll_tab} piano={piano_tab} mixer={mixer_tab} devices={devices_tab} stacked={stacked_tab}"
        )
    );

    // 29 zone-toggle -> status-selection(汇总四个真实 show-* 开关)
    ui.invoke_zone_toggle("browser".into());
    let status = ui.get_status_selection().to_string();
    hit!(
        "zone-toggle",
        status.contains("区域 browser"),
        format!("status-selection = {status}")
    );

    // 30 monitor-switch -> 引擎实际总线名 + EngineHost::device_name() 真实读数。
    // T-FIX-838：`from_name` 只认小写 "main"/"alt"；未知名字必须响亮拒绝，
    // 不能再像旧版那样把入参原文（"Main"）回显成切换成功。
    ui.invoke_monitor_switch("main".into());
    let status = ui.get_status_selection().to_string();
    hit!(
        "monitor-switch",
        status.contains("监听 main"),
        format!("status-selection = {status}")
    );

    // 31 hot-swap-buffer-size -> buffer-samples + dsp-cpu-percent
    ui.invoke_hot_swap_buffer_size(256);
    hit!(
        "hot-swap-buffer-size",
        ui.get_buffer_samples() == 256,
        format!(
            "buffer-samples = {}, dsp-cpu-percent = {}",
            ui.get_buffer_samples(),
            ui.get_dsp_cpu_percent()
        )
    );

    // 32 normalize-track-heights -> track-height-percent 复位 + 清覆盖
    ui.set_track_height_percent(175);
    ui.invoke_normalize_track_heights();
    hit!(
        "normalize-track-heights",
        ui.get_track_height_percent() == 100,
        format!("track-height-percent = {}", ui.get_track_height_percent())
    );

    // 33 open-cmd-palette -> show-cmd-palette
    ui.invoke_open_cmd_palette();
    hit!(
        "open-cmd-palette",
        ui.get_show_cmd_palette(),
        format!("show-cmd-palette = {}", ui.get_show_cmd_palette())
    );

    // 34 track-pan-changed -> Op::SetParam(TrackPan) on the exact visible track.
    let first_track = ui
        .get_track_ids()
        .row_data(0)
        .expect("matrix has a visible track")
        .as_str()
        .parse::<yeban_model::EntityId>()
        .expect("valid visible track identity");
    let before = undo.project().tracks[&first_track].pan;
    let target_pan = if before <= 0.0 { 0.5 } else { -0.5 };
    ui.invoke_track_pan_changed(1, target_pan);
    let after = undo.project().tracks[&first_track].pan;
    hit!(
        "track-pan-changed",
        (after - target_pan).abs() < 1e-4,
        format!("track {first_track} pan {before} -> {after}")
    );

    // 35 track-instrument-change -> the named patch appears on that track.
    let before = undo.fingerprint();
    ui.invoke_track_instrument_change(1, "synth:metallic".into());
    let after = undo.project();
    let installed = after.tracks[&first_track]
        .devices
        .iter()
        .any(|device| device.name == "FM Bell");
    hit!(
        "track-instrument-change",
        installed && undo.fingerprint() != before,
        format!("track {first_track} FM Bell installed: {installed}")
    );

    // 36-38 control-room 三开关 -> 引擎监听级真实标志
    let expected_dim = !engine.borrow().monitor_controls().dim();
    ui.set_control_room_dim(expected_dim);
    ui.invoke_control_room_toggle_dim();
    hit!(
        "control-room-toggle-dim",
        engine.borrow().monitor_controls().dim() == expected_dim,
        format!(
            "engine monitor dim = {}",
            engine.borrow().monitor_controls().dim()
        )
    );
    let expected_mono = !engine.borrow().monitor_controls().mono();
    ui.set_control_room_mono(expected_mono);
    ui.invoke_control_room_toggle_mono();
    hit!(
        "control-room-toggle-mono",
        engine.borrow().monitor_controls().mono() == expected_mono,
        format!(
            "engine monitor mono = {}",
            engine.borrow().monitor_controls().mono()
        )
    );
    let expected_side = !engine.borrow().monitor_controls().side();
    ui.set_control_room_side(expected_side);
    ui.invoke_control_room_toggle_side();
    hit!(
        "control-room-toggle-side",
        engine.borrow().monitor_controls().side() == expected_side,
        format!(
            "engine monitor side = {}",
            engine.borrow().monitor_controls().side()
        )
    );

    // 39-40 piano-key pressed/released -> 引擎事件通道 NoteOn/Off
    ui.set_roll_base_pitch(60);
    let before = engine.borrow().event_bulk_push_calls();
    ui.invoke_piano_key_pressed(4);
    let press_status = ui.get_module_status().to_string();
    let after_press = engine.borrow().event_bulk_push_calls();
    hit!(
        "piano-key-pressed",
        ui.get_module_status_succeeded()
            && press_status.contains("试听琴键")
            && after_press > before,
        format!("module-status = {press_status}, event calls {before} -> {after_press}")
    );
    let before = engine.borrow().event_bulk_push_calls();
    ui.invoke_piano_key_released(4);
    let after_release = engine.borrow().event_bulk_push_calls();
    hit!(
        "piano-key-released",
        after_release > before,
        format!("event calls {before} -> {after_release}")
    );

    // 41 piano-roll-octave-shift -> roll-base-pitch 真平移
    ui.set_roll_base_pitch(60);
    ui.invoke_piano_roll_octave_shift(12);
    hit!(
        "piano-roll-octave-shift",
        ui.get_roll_base_pitch() == 72 && ui.get_module_status().as_str().contains("钢琴卷帘音域"),
        format!(
            "roll-base-pitch = {}, module-status = {}",
            ui.get_roll_base_pitch(),
            ui.get_module_status()
        )
    );

    // Punch markers use the live playhead and persist in the undoable transport.
    ui.invoke_clear_punch();
    ui.set_playhead_ticks(960);
    ui.invoke_set_punch_in();
    let punch = undo.project().transport;
    hit!(
        "set-punch-in",
        punch.punch_in_tick == Some(960) && ui.get_punch_in_ticks() == 960,
        format!("punch-in tick = {:?}", punch.punch_in_tick)
    );

    ui.set_playhead_ticks(4_800);
    ui.invoke_set_punch_out();
    let punch = undo.project().transport;
    hit!(
        "set-punch-out",
        punch.punch_out_tick == Some(4_800) && ui.get_punch_out_ticks() == 4_800,
        format!("punch-out tick = {:?}", punch.punch_out_tick)
    );

    ui.invoke_clear_punch();
    let punch = undo.project().transport;
    hit!(
        "clear-punch",
        punch.punch_in_tick.is_none()
            && punch.punch_out_tick.is_none()
            && ui.get_punch_in_ticks() == -1
            && ui.get_punch_out_ticks() == -1,
        "both transport markers cleared"
    );

    // The live preset menu leaves the project untouched until explicit apply.
    let before = undo.fingerprint();
    ui.invoke_track_instrument_preview(1, "synth:hollow".into());
    let status = ui.get_module_status();
    hit!(
        "track-instrument-preview",
        ui.get_module_status_succeeded()
            && status.contains("试听预置")
            && undo.fingerprint() == before,
        status
    );

    ui.invoke_track_instrument_apply(1, "synth:hollow".into(), "Matrix preset".into());
    let status = ui.get_module_status();
    hit!(
        "track-instrument-apply",
        ui.get_module_status_succeeded()
            && undo.fingerprint() != before
            && status.contains("Matrix preset")
            && status.contains("Hollow Lead"),
        status
    );

    // Audition through an installed instrument and observe the real event queue.
    ui.invoke_track_selected(1);
    let before = engine.borrow().event_bulk_push_calls();
    let fingerprint = undo.fingerprint();
    ui.invoke_piano_key_audition_preview("C4".into(), 3);
    let after = engine.borrow().event_bulk_push_calls();
    hit!(
        "piano-key-audition-preview",
        after > before && undo.fingerprint() == fingerprint,
        format!("engine event writes {before} -> {after}; project unchanged")
    );

    // 47 open-module-output-directory -> 无导出目录时的兜底浮动提示。
    // 本判据不做分轨导出, `last_stems_output_dir` 恒为 None, 回调走
    // host.rs 的兜底分支: 中性提示 + 非错误级 + 浮动提示条可见。
    // (T-FIX-2006149: CI 50/49, 只缺这一名。)
    ui.invoke_open_module_output_directory();
    hit!(
        "open-module-output-directory",
        ui.get_show_floating_toast()
            && !ui.get_toast_is_error()
            && ui.get_toast_message().as_str() == "尚无分轨导出结果；先完成一次导出再打开目录",
        format!(
            "toast = {}, is-error = {}, shown = {}",
            ui.get_toast_message(),
            ui.get_toast_is_error(),
            ui.get_show_floating_toast()
        )
    );

    #[cfg(debug_assertions)]
    {
        {
            let probe = host::AraBindCallbackProbe::install();
            assert!(
                !probe.cancelled(),
                "fixture starts with a live pending bind"
            );
            ui.invoke_ara_bind_cancel();
            hit!(
                "ara-bind-cancel",
                probe.cancelled(),
                "worker cancellation flag set"
            );
        }
        {
            let probe = host::AraBindCallbackProbe::install();
            ui.set_ara_status("binding in progress".into());
            ui.set_ara_progress(0.5);
            ui.set_ara_result("older result".into());
            probe.fail("synthetic ARA failure");
            ui.invoke_ara_bind_drain_requested();
            hit!(
                "ara-bind-drain-requested",
                ui.get_ara_status().as_str() == "synthetic ARA failure"
                    && ui.get_ara_progress().abs() < f32::EPSILON
                    && ui.get_ara_result().is_empty(),
                format!(
                    "ara-status = {}, ara-progress = {}",
                    ui.get_ara_status(),
                    ui.get_ara_progress()
                )
            );
        }
    }

    // 02 的真实录音会在 cwd 落一条空 WAV, 判据收尾清掉(不污染工作区)。
    let _ = std::fs::remove_file("ui-record.wav");
    assert!(failed.is_empty(), "回调副作用未达预期：{failed:?}");
    invoked.sort_unstable();
    assert_eq!(
        invoked,
        expected,
        "运行期矩阵没有逐名覆盖真实注册表：注册 {} 条，实际验证 {} 条",
        expected.len(),
        invoked.len()
    );
    eprintln!(
        "[matrix] {}/{} 个注册回调通过活窗口验证",
        invoked.len(),
        expected.len()
    );
}
