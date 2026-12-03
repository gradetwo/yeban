//! T-FIX-2002051：TUI 高级编辑动作 `:quantize` / `:humanize` / `:phase-align` / `:otcp`
//! 的**命令级判据**（直接调 `App::execute_command`，不断言下层 host / domain 函数）。
//!
//! 覆盖：量化把离格音符拉回网格（默认 240 tick 网格、强度/摇摆缺省）、全在网格上
//! 成功无提交、强度 0 不提交、音符视图只动已选音符、无片段/坏参数响亮拒绝；
//! 人性化按固定种子确定性抖动、两档抖动为 0 不提交、坏参数响亮拒绝；
//! 相位对齐同轨/缺轨/非法 maxLagMs 响亮拒绝、鼓轨平移复制到主音轨后实测与提交补偿、
//! 演示工程纯音频轨报静音（茎干渲染把纯音频轨按 `AudioClipsOnly` 静音，
//! 与 GUI / MCP 同一条测量路径的既有限制）；
//! OTCP 立体声源拒绝、非音频拒绝、参数校验、`status` / `apply` 未知任务拒绝、
//! 单声道源 + 无 OpenTune 二进制时报未配置（二进制缺失是本机环境事实）。
//!
//! 故意改错任一命令的接线（例如量化传成池条目身份、OTCP 吞掉领域错误）时，
//! 这些判据必须红。

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_model::container::ProjectArchive;
use yeban_model::ids::EntityId;
use yeban_model::project::{ClipContent, TrackKind, YebanProjectV1};
use yeban_tui::app::{App, ListView};
use yeban_tui::keymap::Pane;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn char_key(ch: char) -> KeyEvent {
    key(KeyCode::Char(ch))
}

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-tui-t2002051-{tag}-{}.{ext}",
        std::process::id()
    ))
}

fn focus_clip(app: &mut App, clip_id: EntityId) {
    let mut found = None;
    for (index, track_id) in app.track_ids.iter().enumerate() {
        let track = &app.project.tracks[track_id];
        if let Some(placement) = track.clips.values().find(|p| p.clip_id == clip_id) {
            found = Some((index, placement.start_tick));
            break;
        }
    }
    let (index, start) = found.expect("应有引用该条目的摆放");
    app.selected = index;
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab));
    }
    assert_eq!(app.focus, Pane::Grid);
    app.cursor_bar = usize::try_from(start / app.bar_ticks()).unwrap_or(0);
}

fn open_notes(app: &mut App) -> EntityId {
    let clip_id = midi_clip_id(app);
    focus_clip(app, clip_id);
    app.handle_key(char_key('n'));
    assert!(matches!(app.list_view, Some(ListView::Notes { .. })));
    clip_id
}

fn midi_clip_id(app: &App) -> EntityId {
    app.project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有 MIDI 片段")
}

fn audio_clip_id(app: &App) -> EntityId {
    app.project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有音频片段")
}

fn audio_track_indices(app: &App) -> Vec<usize> {
    app.track_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| {
            app.project
                .tracks
                .get(id)
                .is_some_and(|track| track.kind == TrackKind::Audio)
        })
        .map(|(index, _)| index + 1)
        .collect()
}

/// （起点 tick，力度，微时值）按起点排序；判据只读这三元组。
fn notes_of(app: &App, clip_id: EntityId) -> Vec<(u64, u8, Option<i16>)> {
    let ClipContent::Midi { notes } = &app.project.clip_pool[&clip_id].content else {
        panic!("应为 MIDI 片段");
    };
    let mut rows: Vec<(u64, u8, Option<i16>)> = notes
        .values()
        .map(|note| (note.start_tick, note.velocity, note.micro_timing_ticks))
        .collect();
    rows.sort();
    rows
}

/// 演示工程的 MIDI 音符全部落在 240 tick 网格上；把第一条 MIDI 片段的音符
/// 逐个挪到离格位置（100 + 251·k），供量化判据用。
fn off_grid_project() -> YebanProjectV1 {
    let mut project = yeban_model::samples::demo_project();
    let clip_id = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有 MIDI 片段");
    let ClipContent::Midi { notes } = &mut project.clip_pool.get_mut(&clip_id).unwrap().content
    else {
        unreachable!();
    };
    for (index, note) in notes.values_mut().enumerate() {
        note.start_tick = 100 + 251 * u64::try_from(index).unwrap_or(0);
    }
    project
}

fn last_log(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

#[test]
fn quantize_moves_off_grid_notes_to_grid() {
    let mut app = App::with_project(off_grid_project()).expect("离格工程");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    assert!(
        notes_of(&app, clip_id)
            .iter()
            .any(|(start, _, _)| !start.is_multiple_of(240)),
        "夹具音符应先离格"
    );
    app.execute_command("quantize");
    let notes = notes_of(&app, clip_id);
    assert!(
        notes.iter().all(|(start, _, _)| start.is_multiple_of(240)),
        "量化后音符起点应在 240 tick 网格上：{notes:?}"
    );
    assert!(
        last_log(&app).contains("量化完成"),
        "应报完成，实际：{}",
        last_log(&app)
    );
    assert!(app.dirty, "量化提交后应置脏");
}

#[test]
fn quantize_on_grid_is_success_without_commit() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    let before = notes_of(&app, clip_id);
    assert!(
        before.iter().all(|(start, _, _)| start.is_multiple_of(240)),
        "演示工程音符应在网格上"
    );
    app.execute_command("quantize");
    assert_eq!(notes_of(&app, clip_id), before, "已在网格上时不应改动工程");
    assert!(
        last_log(&app).contains("已在网格上"),
        "应报无需量化，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty, "无变化时不应置脏");
}

#[test]
fn quantize_strength_zero_is_noop() {
    let mut app = App::with_project(off_grid_project()).expect("离格工程");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    let before = notes_of(&app, clip_id);
    app.execute_command("quantize 240 0");
    assert_eq!(notes_of(&app, clip_id), before, "强度 0 时不应改动工程");
    assert!(
        last_log(&app).contains("强度为 0"),
        "应报未改动，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty, "强度 0 时不应置脏");
}

#[test]
fn quantize_notes_view_scope_is_selection_only() {
    let mut app = App::with_project(off_grid_project()).expect("离格工程");
    let clip_id = open_notes(&mut app);
    // 打开音符视图时只选中第 0 个音符（`select_note_at(0)`）。
    assert_eq!(app.note_selection.len(), 1, "打开音符视图应只选中一个音符");
    let before = notes_of(&app, clip_id);
    app.execute_command("quantize");
    let after = notes_of(&app, clip_id);
    let moved: Vec<usize> = before
        .iter()
        .zip(&after)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        moved,
        vec![0],
        "音符视图里量化只应动已选的第 0 个音符，实际动了：{moved:?}"
    );
    assert!(after[0].0.is_multiple_of(240), "已选音符应被拉回网格");
}

#[test]
fn quantize_without_clip_is_loud() {
    let mut app = App::with_demo().expect("demo app");
    app.cursor_bar = 10_000;
    app.execute_command("quantize");
    assert!(
        last_log(&app).contains("光标处无片段"),
        "应报无片段，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty);
}

#[test]
fn quantize_rejects_bad_args() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    let before = notes_of(&app, clip_id);
    for cmd in [
        "quantize 0",
        "quantize 240 101",
        "quantize abc",
        // T-FIX-1495 的旧窄语法（分数网格）必须响亮拒绝，⛔ 不被当作 tick 数。
        "quantize 1/4",
        "quantize 240 100 0 extra",
    ] {
        app.execute_command(cmd);
        let log = last_log(&app);
        assert!(
            log.contains("用法") || log.contains("须为"),
            "{cmd} 应报用法，实际：{log}"
        );
        assert_eq!(notes_of(&app, clip_id), before, "{cmd} 不应改动工程");
    }
    assert!(!app.dirty);
}

#[test]
fn quantize_on_audio_clip_is_loud() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = audio_clip_id(&app);
    focus_clip(&mut app, clip_id);
    app.execute_command("quantize");
    assert!(
        last_log(&app).contains("不是 MIDI 片段"),
        "应报非 MIDI，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty);
}

#[test]
fn humanize_changes_notes_with_fixed_seed() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    let before = notes_of(&app, clip_id);
    app.execute_command("humanize 42 10 10");
    let after = notes_of(&app, clip_id);
    assert!(
        after.iter().zip(&before).any(|(a, b)| a != b),
        "人性化应改动至少一个音符"
    );
    for ((_, before_vel, _), (_, after_vel, after_micro)) in before.iter().zip(&after) {
        assert!(
            after_micro.is_none_or(|micro| (-10..=10).contains(&micro)),
            "微时值应在 ±10 tick 内：{after:?}"
        );
        assert!(
            after_vel.abs_diff(*before_vel) <= 10,
            "力度应在 ±10 内：{before_vel} -> {after_vel}"
        );
    }
    assert!(
        last_log(&app).contains("人性化完成"),
        "应报完成，实际：{}",
        last_log(&app)
    );
    assert!(app.dirty, "人性化提交后应置脏");
}

#[test]
fn humanize_same_seed_is_deterministic() {
    let mut first = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&first);
    focus_clip(&mut first, clip_id);
    first.execute_command("humanize 42 10 10");
    let first_notes = notes_of(&first, clip_id);

    let mut second = App::with_demo().expect("demo app");
    focus_clip(&mut second, clip_id);
    second.execute_command("humanize 42 10 10");
    assert_eq!(
        notes_of(&second, clip_id),
        first_notes,
        "同一种子两次展开应逐位相同"
    );
}

#[test]
fn humanize_zero_jitter_is_noop() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    let before = notes_of(&app, clip_id);
    app.execute_command("humanize 42 0 0");
    assert_eq!(
        notes_of(&app, clip_id),
        before,
        "两档抖动为 0 时不应改动工程"
    );
    assert!(
        last_log(&app).contains("均为 0"),
        "应报未改动，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty, "两档抖动为 0 时不应置脏");
}

#[test]
fn humanize_rejects_bad_args() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    let before = notes_of(&app, clip_id);
    for cmd in [
        "humanize abc",
        "humanize 42 10 200",
        "humanize 42 10 10 extra",
    ] {
        app.execute_command(cmd);
        let log = last_log(&app);
        assert!(
            log.contains("用法") || log.contains("须为"),
            "{cmd} 应报用法，实际：{log}"
        );
        assert_eq!(notes_of(&app, clip_id), before, "{cmd} 不应改动工程");
    }
    assert!(!app.dirty);
}

#[test]
fn phase_align_same_track_is_loud() {
    let mut app = App::with_demo().expect("demo app");
    app.execute_command("phase-align 1 1");
    assert!(
        last_log(&app).contains("相位对齐失败"),
        "同轨应报失败，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty);
}

#[test]
fn phase_align_missing_track_is_loud() {
    let mut app = App::with_demo().expect("demo app");
    app.execute_command("phase-align 99 1");
    assert!(
        last_log(&app).contains("没有该轨道"),
        "应报无此轨道，实际：{}",
        last_log(&app)
    );
    app.execute_command("phase-align 1 2 0");
    assert!(
        last_log(&app).contains("相位对齐失败"),
        "maxLagMs 为 0 应报失败，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty);
}

#[test]
fn phase_align_rejects_bad_args() {
    let mut app = App::with_demo().expect("demo app");
    for cmd in [
        "phase-align",
        "phase-align 1",
        "phase-align 1 2 abc",
        "phase-align 1 2 50 bogus",
    ] {
        app.execute_command(cmd);
        let log = last_log(&app);
        assert!(
            log.contains("用法") || log.contains("须为"),
            "{cmd} 应报用法，实际：{log}"
        );
    }
    assert!(!app.dirty);
}

#[test]
fn phase_align_measures_demo_audio_tracks() {
    let mut app = App::with_demo().expect("demo app");
    let audio = audio_track_indices(&app);
    assert!(
        audio.len() >= 2,
        "演示工程应至少有两条音频轨，实际：{audio:?}"
    );
    app.execute_command(&format!("phase-align {} {}", audio[0], audio[1]));
    let log = last_log(&app);
    assert!(
        log.contains("相位对齐失败") && log.contains("静音"),
        "演示工程纯音频轨在茎干渲染里按 AudioClipsOnly 静音，应报静音失败，实际：{log}"
    );
    assert!(!app.dirty, "测量失败时不应置脏");
}

/// 两条 MIDI 轨的可测合成工程（沿用 `yeban-render` 的 `phase_align_auto` 判据配方）：
/// 演示工程的鼓轨（PolySynth，6 个音符）原样复制到主音轨上、只加 1200 采样
/// `offset_samples` 平移，并复制设备链（同一音色，否则相关系数上不去）。
/// 注意：演示工程的**纯音频轨**测不了 —— 茎干渲染把纯音频轨按
/// `SkippedReason::AudioClipsOnly` 静音（与 GUI / MCP 同一条测量路径的既有限制，
/// 不是 TUI 的接线问题）；可测的是 MIDI/采样器轨。
fn shifted_midi_project() -> (YebanProjectV1, Vec<(yeban_model::AssetHash, Vec<u8>)>) {
    let mut project = yeban_model::samples::demo_project();
    let track_id_by_name = |project: &YebanProjectV1, name: &str| {
        project
            .tracks
            .values()
            .find(|track| track.name == name)
            .unwrap_or_else(|| panic!("演示工程没有 {name} 轨"))
            .id
    };
    let drums = track_id_by_name(&project, "鼓");
    let lead = track_id_by_name(&project, "主音");
    let (placements, devices) = {
        let source = &project.tracks[&drums];
        (
            source.clips.values().copied().collect::<Vec<_>>(),
            source.devices.clone(),
        )
    };
    let target = project.tracks.get_mut(&lead).expect("主音轨");
    target.clips.clear();
    for placement in placements {
        let id = EntityId::new();
        target.clips.insert(
            id,
            yeban_model::ClipPlacement {
                id,
                offset_samples: Some(1_200),
                ..placement
            },
        );
    }
    target.devices = devices;
    (project, yeban_model::samples::demo_project_assets())
}

/// 经 save/reopen 往返打开一个合成工程（端口 CAS 池随归档进会话，
/// 与 `App::open_file` 的生产路径一致）；返回应用与临时文件路径（调用方删文件）。
fn open_archive_project(
    project: YebanProjectV1,
    assets: Vec<(yeban_model::AssetHash, Vec<u8>)>,
    tag: &str,
) -> (App, PathBuf) {
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets,
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let path = temp_path(tag, "yeban");
    yeban_app::save::save_archive_file(&archive, &path).expect("保存工程");
    let app = App::open_file(&path).expect("打开工程");
    (app, path)
}

#[test]
fn phase_align_measures_shifted_midi_tracks() {
    let (project, assets) = shifted_midi_project();
    let (mut app, path) = open_archive_project(project, assets, "phase-align");
    app.execute_command("phase-align 鼓 主音");
    let log = last_log(&app);
    assert!(log.contains("相位测量"), "应报测量结果，实际：{log}");
    assert!(!log.contains("失败"), "测量不应失败，实际：{log}");
    assert!(!app.dirty, "只测量时不应置脏");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn phase_align_apply_commits_delay_on_shifted_midi_tracks() {
    let (project, assets) = shifted_midi_project();
    let (mut app, path) = open_archive_project(project, assets, "phase-align-apply");
    app.execute_command("phase-align 鼓 主音 50 apply");
    let log = last_log(&app);
    assert!(
        log.contains("相位对齐已提交"),
        "apply 应提交补偿，实际：{log}"
    );
    assert!(!log.contains("失败"), "apply 不应失败，实际：{log}");
    assert!(app.dirty, "apply 提交后应置脏");
    // 域规则（`measure_phase_alignment`）：lag > 0（目标晚到）⇒ 补偿延迟加在
    // **基准轨**上（+lag），不是目标轨；主音晚到 1200 采样 ⇒ 鼓轨延时 0 → 1200。
    let drums = app
        .project
        .tracks
        .values()
        .find(|track| track.name == "鼓")
        .expect("鼓轨");
    assert_eq!(
        drums.delay_samples,
        Some(1_200),
        "鼓轨应写入补偿延迟 +1200 采样"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn otcp_submit_on_stereo_clip_is_loud() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = audio_clip_id(&app);
    focus_clip(&mut app, clip_id);
    app.execute_command("otcp submit 0 minor");
    let log = last_log(&app);
    assert!(
        log.contains("OTCP 提交失败") && log.contains("2 通道"),
        "演示工程音频为立体声，v1 应响亮拒收，实际：{log}"
    );
    assert!(!app.dirty);
}

#[test]
fn otcp_submit_on_midi_clip_is_loud() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = midi_clip_id(&app);
    focus_clip(&mut app, clip_id);
    app.execute_command("otcp submit 0 minor");
    assert!(
        last_log(&app).contains("不是音频片段"),
        "应报非音频，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty);
}

#[test]
fn otcp_submit_rejects_bad_args() {
    let mut app = App::with_demo().expect("demo app");
    for cmd in [
        "otcp",
        "otcp frobnicate",
        "otcp submit",
        "otcp submit 12 minor",
        "otcp submit 0 bogus-scale",
        "otcp submit 0 minor bogus-mode",
        "otcp submit 0 minor snapNotes 0",
        "otcp submit 0 minor snapNotes 440 extra",
    ] {
        app.execute_command(cmd);
        let log = last_log(&app);
        assert!(
            log.contains("用法") || log.contains("OTCP 提交失败"),
            "{cmd} 应报用法或提交失败，实际：{log}"
        );
    }
    assert!(!app.dirty);
}

#[test]
fn otcp_status_and_apply_unknown_job_are_loud() {
    let mut app = App::with_demo().expect("demo app");
    app.execute_command("otcp status 01J8Z5Q0R7K3M9X2V4B6N8P1ZZ");
    assert!(
        last_log(&app).contains("OTCP 查询失败"),
        "未知任务查询应报失败，实际：{}",
        last_log(&app)
    );
    app.execute_command("otcp apply 01J8Z5Q0R7K3M9X2V4B6N8P1ZZ");
    assert!(
        last_log(&app).contains("OTCP 交付失败"),
        "未知任务交付应报失败，实际：{}",
        last_log(&app)
    );
    app.execute_command("otcp status");
    assert!(
        last_log(&app).contains("用法"),
        "缺任务 id 应报用法，实际：{}",
        last_log(&app)
    );
    assert!(!app.dirty);
}

/// 48 kHz / 16-bit / 单声道、0.25 s 的最小合法 WAV（现场拼 RIFF 头，不入库二进制）。
fn mono_wav_bytes() -> Vec<u8> {
    const RATE: u32 = 48_000;
    const FRAMES: u32 = 12_000;
    let mut bytes = Vec::with_capacity(44 + 2 * FRAMES as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + 2 * FRAMES).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(2 * FRAMES).to_le_bytes());
    for frame in 0..FRAMES {
        // 440 Hz 正弦（定点查表太长，用整数平方波近似：判据只要求可解码的单声道）。
        let sample: i16 = if frame % 109 < 54 { 12_000 } else { -12_000 };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[test]
fn otcp_submit_mono_without_binary_is_loud() {
    let bytes = mono_wav_bytes();
    let hash = yeban_model::AssetHash::of_bytes(&bytes);
    let mut project = yeban_model::samples::demo_project();
    let mut replaced = false;
    for entry in project.clip_pool.values_mut() {
        if let ClipContent::Audio { asset, .. } = &mut entry.content {
            *asset = hash.clone();
            replaced = true;
            break;
        }
    }
    assert!(replaced, "演示工程应有音频片段可换单声道资产");
    // T-FIX-329：Audio 片段引用的哈希必须**同时**在 `project.assets` 索引与
    // 写出的 CAS 字节池里；只换片段引用、不补索引，保存仍以 MissingAsset 拒绝。
    project.assets.insert(
        hash.clone(),
        yeban_model::project::AssetMetadata {
            hash: hash.clone(),
            original_path: "test/mono.wav".to_owned(),
            byte_len: u64::try_from(bytes.len()).unwrap_or(0),
            media_kind: yeban_model::project::MediaKind::Audio,
            license: "CC0-1.0".to_owned(),
            frames: None,
            sample_rate: None,
        },
    );
    // 演示工程的另一条音频轨仍引用原 kick 资产：原池字节也要带上，否则
    // `save_archive_file` 以 MissingAsset 拒绝（只换第一条片段的资产是不够的）。
    let mut assets = yeban_model::samples::demo_project_assets();
    assets.push((hash, bytes));
    let (mut app, path) = open_archive_project(project, assets, "otcp-mono");
    let clip_id = audio_clip_id(&app);
    focus_clip(&mut app, clip_id);
    app.execute_command("otcp submit 0 minor");
    let log = last_log(&app);
    assert!(
        log.contains("OTCP 提交失败") && log.contains("OpenTune"),
        "本机无 OpenTune 二进制时应报未配置，实际：{log}"
    );
    assert!(!app.dirty);
    let _ = std::fs::remove_file(&path);
}
