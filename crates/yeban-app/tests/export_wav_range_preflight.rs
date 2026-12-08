//! `T-FIX-1138`：GUI 导出 WAV 的**范围**（全曲 / 循环 / 选中片段）与**导出前削波预检**。
//!
//! # 本文件证的四件事
//!
//! | 判据 | 证的事 | 红对照（改回去必红） |
//! | :--- | :--- | :--- |
//! | ① 循环范围 | 选「循环」后时长格自动带出范围秒数；导出的帧数 = tick 精确换算（不是文本秒数四舍五入），起点 = 循环起点 | 去掉 `frames_override`/`start_frame` ⇒ 帧数或 sha256 与同起点的直接导出不再相同 |
//! | ② 选中片段 | 选「选中片段」后从选中片段的起点开始、长度 = 选中片段跨度，且结果区显示路径/范围/真峰值/LUFS | 把起点写 0 ⇒ 与 `start_frame` 直接导出的 sha256 不同 |
//! | ③ 削波预检 | 全曲/循环过载在限制器未显式关闭时，GUI 预检自动启用母线限制器；回执 `auto_limiter_on=on`、`limiter=on`、真峰值 ≤ 0 dBFS，且没有 `clipping_note` | 关掉 `auto_limiter_if_hot` ⇒ 回执 `limiter=off`、真峰值 > 0、出现 `clipping_note` |
//! | ⓪ 全曲自动保护 | 全曲超峰自动开限制器；未超峰不自动；用户显式关限制器则保持 off 并报 >0 dBFS 峰值与 clipping_note | 把全曲 auto 改回 false / 忽略 explicit-off ⇒ 对应臂红 |
//! | ④ 无范围响亮失败 | 没有选中片段时 `selection` 模式不可用；强行导出 ⇒ `error=range-unavailable`、带 `next`、不落盘，⛔ 不静默回落全曲 | 把 `resolve_export_range` 的 Err 分支改成 `Full` ⇒ 回执 `outcome=ok` 且目标文件存在 |
//!
//! # 语言前提
//!
//! 断言 UI 文案的地方（`export-wav-preflight` / `export-wav-result` / 拒绝原因）
//! 钉的是**中文原文**（本仓库 `@tr` 的默认语言 `zh-CN`，与
//! `tests/ui_export_dialog.rs` 同一条前提）。
//!
//! # 平台约束
//!
//! `slint::platform::set_platform` 在 Tier-1 testing backend 里是**进程内一次**
//! （第二次安装 panic `AlreadySet`）⇒ 本文件只有一个 `#[test]`，五个行为臂在
//! 同一次安装里顺序跑；导出回写走 `upgrade_in_event_loop` ⇒ 用带事件循环的
//! testing backend，再用 `wait_for_pending_export()` + `drain_event_loop()`
//! 建立 happens-before（与 `tests/gui_export_clipping.rs` 同款）。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr as _;

use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::export_wav::{
    WavExportOptions, export_wav, export_wav_with_sfz_file_and_assets_under_range,
};
use yeban_app::host;
use yeban_app::host::{ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, PPQ,
    RoutingEdge, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;
use yeban_ui_test_port::render::report_line;

fn fixture_id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID 必须合法")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-1138-{tag}-{}-{}",
        std::process::id(),
        EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn midi_clip(notes: &[(EntityId, u64, u8, u64)]) -> ClipContent {
    let mut map = BTreeMap::new();
    for &(id, start, pitch, duration) in notes {
        map.insert(
            id,
            MidiNote {
                velocity: 127,
                ..MidiNote::new(id, start, pitch, duration)
            },
        );
    }
    ClipContent::Midi { notes: map }
}

/// 两枚各 1 秒的 MIDI 片段：A 在 0..1920 tick，B 在 3840..5760 tick。
///
/// 120 BPM / PPQ 960 ⇒ 1920 tick = 1 秒，工程可闻末端 3 秒；循环取 960..4801
/// （0.5s 起、约 2.0005 秒长 ⇒ 精确帧数与 3 位小数秒数**不相等**，能把
/// “拿文本秒数再乘采样率”的红路径抓出来）。
fn two_clip_project(volume_db: f32) -> (YebanProjectV1, EntityId, EntityId) {
    let master = fixture_id("M1");
    let track_id = fixture_id("T0");
    let clip_a = fixture_id("KA");
    let clip_b = fixture_id("KB");
    let place_a = fixture_id("PA");
    let place_b = fixture_id("PB");
    let edge = fixture_id("E0");

    let mut project = YebanProjectV1 {
        id: fixture_id("Z1"),
        title: "T-FIX-1138 range fixture".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_1138,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(master);

    let mut track = TrackV3 {
        id: track_id,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        volume_db,
        ..TrackV3::default()
    };
    track.clips.insert(
        place_a,
        ClipPlacement {
            id: place_a,
            clip_id: clip_a,
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    track.clips.insert(
        place_b,
        ClipPlacement {
            id: place_b,
            clip_id: clip_b,
            start_tick: 3_840,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.clip_pool.insert(
        clip_a,
        ClipPoolEntry {
            id: clip_a,
            name: "clip-a".to_owned(),
            content: midi_clip(&[(fixture_id("NA"), 0, 69, 1_920)]),
        },
    );
    project.clip_pool.insert(
        clip_b,
        ClipPoolEntry {
            id: clip_b,
            name: "clip-b".to_owned(),
            content: midi_clip(&[(fixture_id("NB"), 0, 72, 1_920)]),
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes.push(track_id);
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: track_id,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.validate().expect("夹具工程必须合法");
    (project, place_a, place_b)
}

/// 单个 2 秒片段（0..3840 tick），给削波预检用。
fn one_clip_project(volume_db: f32) -> YebanProjectV1 {
    let (mut project, _, _) = two_clip_project(volume_db);
    let track_id = fixture_id("T0");
    let clip = fixture_id("KA");
    let place = fixture_id("PA");
    let track = project.tracks.get_mut(&track_id).expect("夹具轨");
    track.clips.clear();
    track.clips.insert(
        place,
        ClipPlacement {
            id: place,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 3_840,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    if let Some(entry) = project.clip_pool.get_mut(&clip) {
        entry.content = midi_clip(&[(fixture_id("NA"), 0, 69, 3_840)]);
    }
    project.validate().expect("削波夹具必须合法");
    project
}

struct Fixture {
    ui: yeban_app::ui::MainWindow,
    _midi: yeban_app::host::MidiInState,
}

fn build_ui(project: &YebanProjectV1, target: &Path, label: &str) -> Fixture {
    let port = Rc::new(UndoPort::new(
        UndoSession::open(label, "yeban-app", project.clone(), 1_700_000_000_000)
            .expect("打开撤销会话"),
    ));
    let view = ViewState::from_project(project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    let mut paths = ModulePaths::from_env();
    paths.export_wav = target.to_path_buf();
    let midi = wire_module_actions_with(
        &ui,
        Some(Rc::clone(&port)),
        paths,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    Fixture { ui, _midi: midi }
}

fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

fn finish_export(fixture: &Fixture) {
    assert!(
        host::wait_for_pending_export(),
        "必须有一个刚结束的导出工作线程可 join"
    );
    drain_event_loop();
}

fn wav_frames(path: &Path) -> u32 {
    let bytes = std::fs::read(path)
        .unwrap_or_else(|error| panic!("读导出的 WAV {}: {error}", path.display()));
    assert_eq!(&bytes[0..4], b"RIFF", "必须是 RIFF 容器");
    assert_eq!(&bytes[8..12], b"WAVE", "必须是 WAVE");
    let mut offset = 12;
    let mut channels = 0_u16;
    let mut bits = 0_u16;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = offset + 8;
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
                bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
            }
            b"data" => {
                let frame_bytes = usize::from(channels) * usize::from(bits) / 8;
                assert!(frame_bytes > 0, "fmt 块必须先于 data 块出现");
                assert_eq!(size % frame_bytes, 0, "data 块必须整帧对齐");
                return (size / frame_bytes) as u32;
            }
            _ => {}
        }
        offset = body + size + (size % 2);
    }
    panic!("WAV 没有 data 块: {}", path.display());
}

/// ⭐ `T-FIX-2006155`：直接导出对照必须用与 GUI 相同的位深 —— GUI 对话框打开时
/// 按工程 `audio_config.bit_depth` 播种位深格（缺省不再恒为 24），而
/// `WavExportOptions::resolve` 的 `None` 缺省仍是 24-bit；对照用工程位深，
/// 否则同选项比较会因位深不同而逐字节失配。
fn project_bit_depth(project: &YebanProjectV1) -> yeban_render::dither::BitDepth {
    match project.audio_config.bit_depth {
        yeban_model::project::BitDepth::Int16 => yeban_render::dither::BitDepth::Int16,
        yeban_model::project::BitDepth::Int24 => yeban_render::dither::BitDepth::Int24,
        yeban_model::project::BitDepth::Float32 => yeban_render::dither::BitDepth::Float32,
    }
}

fn sha_hex(path: &Path) -> String {
    AssetHash::of_bytes(&std::fs::read(path).expect("读产物"))
        .as_str()
        .to_owned()
}

const RECEIPT_KEYS: [&str; 27] = [
    "action",
    "outcome",
    "error",
    "next",
    "message",
    "path",
    "frames",
    "sample_rate",
    "channels",
    "bits",
    "bytes",
    "source",
    "digest",
    "audio_clips_rendered",
    "audio_clips_skipped",
    "range",
    "range_start_seconds",
    "range_seconds",
    "preflight_peak_dbfs",
    "auto_limiter_on",
    "limiter",
    "limiter_reductions",
    "true_peak_dbtp",
    "headroom_db",
    "integrated_lufs",
    "loudness_range_lu",
    "clipping_note",
];

fn field_end(receipt: &str, at: usize, skip: &str) -> Option<usize> {
    let mut index = at;
    while index < receipt.len() {
        if receipt.as_bytes()[index] == b':' {
            for key in RECEIPT_KEYS {
                if key == skip {
                    continue;
                }
                let rest = &receipt[index + 1..];
                if rest.starts_with(key) && rest[key.len()..].starts_with('=') {
                    return Some(index);
                }
            }
        }
        index += 1;
    }
    None
}

fn field_of_opt(receipt: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let mut in_quotes = false;
    for (index, byte) in receipt.bytes().enumerate() {
        match byte {
            b'"' => in_quotes = !in_quotes,
            b':' if !in_quotes => {
                let start = index + 1;
                if receipt[start..].starts_with(&needle) {
                    let value_start = start + needle.len();
                    if receipt[value_start..].starts_with('"') {
                        let close = receipt[value_start + 1..].find('"').expect("引号必须闭合");
                        return Some(receipt[value_start..=value_start + 1 + close].to_owned());
                    }
                    let end = field_end(receipt, value_start, key).unwrap_or(receipt.len());
                    return Some(receipt[value_start..end].to_owned());
                }
            }
            _ => {}
        }
    }
    None
}

fn field_of(receipt: &str, key: &str) -> String {
    field_of_opt(receipt, key).unwrap_or_else(|| panic!("回执里没有字段 `{key}`: {receipt}"))
}

/// 断言 UI 文案钉中文（`@tr` 的默认语言）。
fn assert_zh(text: &str, needle: &str) {
    assert!(
        text.contains(needle),
        "UI 文案必须含中文片段 `{needle}`（语言前提 zh-CN）：{text}"
    );
}

/// 本文件的**唯一** `#[test]`：Tier-1 的 testing backend 在进程内只能安装一次
/// （`install_testing_backend_with_event_loop()` 第二次 panic `AlreadySet`），
/// 因此五个行为臂在同一次安装里顺序跑；每个臂各自建窗口、各自落盘与自比。
#[test]
fn export_range_and_preflight_matrix() {
    install_testing_backend_with_event_loop();
    cycle_range_exports_exact_frames_and_shows_the_result();
    selection_range_starts_at_the_selected_clip();
    hot_full_preflight_auto_engages_the_limiter();
    clean_full_does_not_auto_engage_the_limiter();
    explicit_limiter_off_still_reports_the_over_peak();
    hot_loop_preflight_auto_engages_the_limiter();
    selection_range_without_selection_is_loud_and_writes_nothing();
    manual_duration_overrides_the_cycle_length();
    result_line_shows_structured_parameters();
}

/// 判据 ①：循环范围自动带出时长、精确帧数、起点，以及完成结果区。
fn cycle_range_exports_exact_frames_and_shows_the_result() {
    let dir = scratch_dir("cycle");
    let (project, _, _) = two_clip_project(-6.0);
    let hz = project.sample_rate().hz();
    let start_tick = 960_u64;
    let end_tick = 4_801_u64;
    let start_frame = project
        .tempo()
        .frames_at_tick(start_tick, PPQ, hz)
        .expect("起点换算");
    let end_frame = project
        .tempo()
        .frames_at_tick(end_tick, PPQ, hz)
        .expect("终点换算");
    let expected_frames = end_frame - start_frame;
    let expected_seconds = expected_frames as f64 / f64::from(hz);

    let target = dir.join("cycle.wav");
    let fixture = build_ui(&project, &target, "cycle range");
    let ui = &fixture.ui;
    ui.set_cycle_enabled(true);
    ui.set_cycle_start_ticks(i32::try_from(start_tick).unwrap());
    ui.set_cycle_end_ticks(i32::try_from(end_tick).unwrap());

    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    assert!(
        ui.get_export_wav_cycle_range_available(),
        "有循环时必须允许选循环范围"
    );
    assert_zh(ui.get_export_wav_preflight().as_str(), "预检");

    ui.invoke_select_export_range("cycle".into());
    assert_eq!(
        ui.get_export_wav_range_mode().as_str(),
        "cycle",
        "点循环后模式必须落到 cycle"
    );
    assert!(
        ui.get_export_wav_seconds_auto(),
        "点范围后时长必须回到“自动”"
    );
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        format!("{expected_seconds:.3}"),
        "时长格必须由范围自动带出（不是用户手算）"
    );
    assert_zh(ui.get_export_wav_range_readout().as_str(), "循环");

    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "循环导出必须成功: {receipt}"
    );
    assert_eq!(field_of(&receipt, "range"), "cycle");
    assert_eq!(
        field_of(&receipt, "range_start_seconds"),
        format!("{:.3}", start_frame as f64 / f64::from(hz)),
        "回执起点必须是循环起点"
    );
    assert_eq!(
        field_of(&receipt, "range_seconds"),
        format!("{expected_seconds:.3}"),
        "回执长度必须是实际产物长度"
    );
    assert_eq!(
        u64::from(wav_frames(&target)),
        expected_frames,
        "文件帧数必须是 tick 精确换算（文本 3 位小数再乘采样率会多/少帧）"
    );
    assert!(
        expected_frames < 144_000,
        "循环长度必须小于全曲 3 秒（若回落全曲则本断言红）"
    );

    // 与**同起点/同帧数**的直接导出逐字节自比：起点或帧数写错 ⇒ sha256 不同。
    let oracle = dir.join("cycle-oracle.wav");
    let direct = export_wav_with_sfz_file_and_assets_under_range(
        &project,
        &oracle,
        WavExportOptions::resolve(
            &project,
            None,
            Some(project_bit_depth(&project)),
            None,
            Some(expected_frames),
        ),
        None,
        &[],
        None,
        start_frame,
        false,
    )
    .expect("直接导出对照");
    assert_eq!(
        sha_hex(&target),
        sha_hex(&oracle),
        "GUI 循环产物必须与同起点直接导出的产物逐字节相同"
    );
    assert_eq!(
        field_of(&receipt, "true_peak_dbtp"),
        format!("{:.6}", direct.report.true_peak_dbtp.expect("真峰值")),
        "GUI 回执真峰值必须等于直接导出报告"
    );

    // 完成结果区：路径 / 范围 / 真峰值 / LUFS；打开目录动作只看 has-output。
    let result = ui.get_export_wav_result().to_string();
    assert_zh(&result, "结果：");
    assert_zh(&result, "范围：");
    assert_zh(&result, "真峰值");
    assert_zh(&result, "LUFS");
    assert!(
        result.contains(&target.display().to_string()),
        "结果区必须显示落盘路径: {result}"
    );
    assert!(ui.get_export_wav_has_output(), "成功导出后必须启用打开目录");
    assert!(
        !ui.get_export_wav_measurement().is_empty()
            && !ui.get_export_wav_measurement().contains("尚未导出"),
        "成功必须收敛 measurement，实得 `{}`",
        ui.get_export_wav_measurement()
    );
    assert_zh(ui.get_export_wav_preflight().as_str(), "预检真峰值");
    assert_zh(ui.get_export_wav_preflight().as_str(), "未触发自动限制器");
    assert!(
        field_of_opt(&receipt, "clipping_note").is_none(),
        "干净循环不该有 clipping_note: {receipt}"
    );
    report_line("export-wav-range: cycle exact frames + result visible ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// 判据 ②：选中片段范围从片段起点开始，时长自动带出；结果区显示范围与峰值。
fn selection_range_starts_at_the_selected_clip() {
    let dir = scratch_dir("selection");
    let (project, place_a, _place_b) = two_clip_project(-6.0);
    let hz = project.sample_rate().hz();
    let start_tick = 3_840_u64; // 选中片段 B 的起点 = 2.000 秒
    let end_tick = 5_760_u64;
    let start_frame = project
        .tempo()
        .frames_at_tick(start_tick, PPQ, hz)
        .expect("起点换算");
    let end_frame = project
        .tempo()
        .frames_at_tick(end_tick, PPQ, hz)
        .expect("终点换算");
    let expected_frames = end_frame - start_frame;

    let target = dir.join("selection.wav");
    let fixture = build_ui(&project, &target, "selection range");
    let ui = &fixture.ui;
    // 选中片段 A 与 B 的并集？这里只选 B，起点必须是 2 秒而不是 0。
    ui.set_selected_clip_ulid(place_a.to_string().into()); // 先把主选中设成 A（0 秒），再换 B
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open());
    // 重新设定选中 B（打开弹窗只读，不会覆盖）。
    ui.set_selected_clip_ulid(fixture_id("PB").to_string().into());
    assert!(
        ui.get_export_wav_selection_range_available(),
        "有选中片段时必须允许选选中范围"
    );

    ui.invoke_select_export_range("selection".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "selection");
    assert!(ui.get_export_wav_seconds_auto());
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        format!("{:.3}", expected_frames as f64 / f64::from(hz)),
        "选中片段时长必须自动带出"
    );
    assert_zh(ui.get_export_wav_range_readout().as_str(), "选中片段");

    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "选中片段导出必须成功: {receipt}"
    );
    assert_eq!(field_of(&receipt, "range"), "selection");
    assert_eq!(
        field_of(&receipt, "range_start_seconds"),
        "2.000",
        "选中片段起点必须是 2.000 秒（写 0 ⇒ 本断言红）"
    );
    assert_eq!(
        u64::from(wav_frames(&target)),
        expected_frames,
        "文件长度必须是选中片段跨度"
    );

    // 与同起点直接导出逐字节自比：起点写 0 或帧数写错 ⇒ sha256 不同。
    let oracle = dir.join("selection-oracle.wav");
    let direct = export_wav_with_sfz_file_and_assets_under_range(
        &project,
        &oracle,
        WavExportOptions::resolve(
            &project,
            None,
            Some(project_bit_depth(&project)),
            None,
            Some(expected_frames),
        ),
        None,
        &[],
        None,
        start_frame,
        false,
    )
    .expect("直接导出对照");
    assert_eq!(
        sha_hex(&target),
        sha_hex(&oracle),
        "GUI 选中片段产物必须与同起点直接导出的产物逐字节相同"
    );
    assert_eq!(
        field_of(&receipt, "true_peak_dbtp"),
        format!("{:.6}", direct.report.true_peak_dbtp.expect("真峰值")),
    );
    let result = ui.get_export_wav_result().to_string();
    assert_zh(&result, "范围：");
    assert_zh(&result, "真峰值");
    assert_zh(&result, "LUFS");
    assert!(ui.get_export_wav_has_output());
    report_line("export-wav-range: selection starts at clip ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// 判据 ③：过载循环在限制器关着时，预检自动启用母线限制器，禁止静默产出 >0 dBFS。
fn hot_loop_preflight_auto_engages_the_limiter() {
    let dir = scratch_dir("hot");
    let project = one_clip_project(24.0);
    let hz = project.sample_rate().hz();
    let expected_frames = project
        .tempo()
        .frames_at_tick(3_840, PPQ, hz)
        .expect("终点换算");
    let target = dir.join("hot-gui.wav");
    let oracle = dir.join("hot-direct.wav");

    // 红对照（同一工程、同一范围、限制器关）：直接调用必须真的削波。
    let direct = export_wav(
        &project,
        &oracle,
        WavExportOptions::resolve(
            &project,
            None,
            Some(project_bit_depth(&project)),
            None,
            Some(expected_frames),
        ),
    )
    .expect("直接导出对照");
    let direct_peak = direct.true_peak_dbtp.expect("削波夹具必须测出真峰值");
    assert!(
        direct_peak > 0.0,
        "红对照：限制器关着直接导出必须是 >0 dBFS（{direct_peak}）"
    );
    assert!(
        direct.clipped_samples > 0,
        "红对照：限制器关着直接导出必须真的有削波样本"
    );

    let fixture = build_ui(&project, &target, "hot loop");
    let ui = &fixture.ui;
    ui.set_cycle_enabled(true);
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(3_840);
    ui.invoke_open_export_wav();
    assert!(
        !ui.get_export_wav_limiter(),
        "起点：限制器必须关着（用户没开）"
    );
    ui.invoke_select_export_range("cycle".into());
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "过载循环导出必须成功: {receipt}"
    );
    assert_eq!(field_of(&receipt, "range"), "cycle");
    assert_eq!(
        field_of(&receipt, "auto_limiter_on"),
        "on",
        "预检必须自动启用限制器（关掉 auto_limiter_if_hot ⇒ 本断言红）"
    );
    assert_eq!(field_of(&receipt, "limiter"), "on", "回执必须报实际生效值");
    let preflight_peak: f32 = field_of(&receipt, "preflight_peak_dbfs")
        .parse()
        .expect("预检真峰值必须是数");
    assert!(
        preflight_peak > -0.1,
        "预检真峰值必须超过 -0.1 dBFS（{preflight_peak}）"
    );
    let final_peak: f32 = field_of(&receipt, "true_peak_dbtp")
        .parse()
        .expect("最终真峰值必须是数");
    assert!(
        final_peak <= 0.0,
        "自动限制后的真峰值必须 ≤ 0 dBFS，禁止静默产出 >0 dBFS loop（{final_peak}）"
    );
    assert!(
        field_of_opt(&receipt, "clipping_note").is_none(),
        "自动限制后不该再出现 clipping_note: {receipt}"
    );
    assert_eq!(
        u64::from(wav_frames(&target)),
        expected_frames,
        "自动限制不得改变导出长度"
    );

    assert_zh(
        ui.get_module_clipping_warning().as_str(),
        "已自动启用母线限制器",
    );
    assert_zh(ui.get_export_wav_preflight().as_str(), "已自动启用限制器");
    report_line("export-wav-range: hot loop auto limiter ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// T-FIX-2012398 判据 ⓪A：**全曲**过载时与循环同口径，预检自动开限制器。
fn hot_full_preflight_auto_engages_the_limiter() {
    let dir = scratch_dir("full-hot");
    let project = one_clip_project(24.0);
    let target = dir.join("full-hot.wav");
    let fixture = build_ui(&project, &target, "full hot");
    let ui = &fixture.ui;
    ui.invoke_open_export_wav();
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "full");
    assert!(!ui.get_export_wav_limiter(), "起点：限制器关着");
    assert!(
        !ui.get_export_wav_limiter_explicit_off(),
        "起点：没有显式关闭"
    );
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "全曲过载导出必须成功: {receipt}"
    );
    assert_eq!(
        field_of(&receipt, "limiter"),
        "on",
        "全曲也必须报实际生效值"
    );
    assert_eq!(
        field_of(&receipt, "auto_limiter_on"),
        "on",
        "全曲预检超峰必须自动启用限制器"
    );
    let preflight_peak: f32 = field_of(&receipt, "preflight_peak_dbfs")
        .parse()
        .expect("预检真峰值必须是数");
    assert!(
        preflight_peak > 0.0,
        "全曲预检必须真的超 0 dBFS（{preflight_peak}）"
    );
    let final_peak: f32 = field_of(&receipt, "true_peak_dbtp")
        .parse()
        .expect("最终真峰值必须是数");
    assert!(
        final_peak <= 0.0,
        "自动限制后的真峰值必须 ≤ 0 dBFS（{final_peak}）"
    );
    assert!(
        field_of_opt(&receipt, "clipping_note").is_none(),
        "自动限制后不该再出现 clipping_note: {receipt}"
    );
    report_line("export-wav-full: hot full auto limiter ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// T-FIX-2012398 判据 ⓪B：全曲未超峰 ⇒ 不得自动开限制器。
fn clean_full_does_not_auto_engage_the_limiter() {
    let dir = scratch_dir("full-clean");
    let project = one_clip_project(-12.0);
    let target = dir.join("full-clean.wav");
    let fixture = build_ui(&project, &target, "full clean");
    let ui = &fixture.ui;
    ui.invoke_open_export_wav();
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "全曲干净导出必须成功: {receipt}"
    );
    assert_eq!(
        field_of(&receipt, "limiter"),
        "off",
        "未超峰不得无端开限制器"
    );
    assert_eq!(
        field_of(&receipt, "auto_limiter_on"),
        "off",
        "未超峰不得自动启用限制器"
    );
    let preflight_peak: f32 = field_of(&receipt, "preflight_peak_dbfs")
        .parse()
        .expect("预检真峰值必须是数");
    assert!(
        preflight_peak <= 0.0,
        "干净臂的预检峰值必须 ≤ 0 dBFS（{preflight_peak}）"
    );
    report_line("export-wav-full: clean full no auto limiter ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// T-FIX-2012398 判据 ⓪C：用户显式关限制器 ⇒ 不自动改写，但回执必须
/// 同时报 `limiter=off`、`auto_limiter_on=off`、>0 dBFS 预检峰值与削波说明。
fn explicit_limiter_off_still_reports_the_over_peak() {
    let dir = scratch_dir("full-explicit-off");
    let project = one_clip_project(24.0);
    let target = dir.join("full-explicit-off.wav");
    let fixture = build_ui(&project, &target, "full explicit off");
    let ui = &fixture.ui;
    ui.invoke_open_export_wav();
    ui.set_export_wav_limiter(false);
    ui.set_export_wav_limiter_explicit_off(true);
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "显式关闭后导出必须成功: {receipt}"
    );
    assert_eq!(field_of(&receipt, "limiter"), "off", "不得改写用户的选择");
    assert_eq!(
        field_of(&receipt, "auto_limiter_on"),
        "off",
        "显式关闭时不得自动启用"
    );
    let preflight_peak: f32 = field_of(&receipt, "preflight_peak_dbfs")
        .parse()
        .expect("预检真峰值必须是数");
    assert!(
        preflight_peak > 0.0,
        "显式关闭时仍须报告 >0 dBFS 峰值（{preflight_peak}）"
    );
    assert!(
        field_of_opt(&receipt, "clipping_note").is_some(),
        "显式关闭且超峰时必须响亮给出 clipping_note: {receipt}"
    );
    report_line("export-wav-full: explicit off reports hot peak ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// 判据 ④：没有选中片段时，选中范围不可用；强行导出必须响亮失败且不落盘。
fn selection_range_without_selection_is_loud_and_writes_nothing() {
    let dir = scratch_dir("missing");
    let (project, _, _) = two_clip_project(0.0);
    let target = dir.join("must-not-exist.wav");
    let fixture = build_ui(&project, &target, "missing selection");
    let ui = &fixture.ui;
    ui.set_selected_clip_ulid("".into());
    ui.invoke_open_export_wav();
    assert!(
        !ui.get_export_wav_selection_range_available(),
        "没有选中片段时选中范围按钮必须禁用"
    );

    // 点按钮：宿主响亮拒绝，⛔ 不把模式偷偷改回 full。
    ui.invoke_select_export_range("selection".into());
    assert_eq!(
        ui.get_export_wav_range_mode().as_str(),
        "full",
        "拒绝后模式不得变成 selection"
    );
    assert_zh(ui.get_export_wav_range_readout().as_str(), "没有选中片段");
    assert!(!ui.get_module_status_succeeded(), "拒绝必须是错误级回执");

    // 强行把模式写成 selection（模拟脏状态）⇒ 导出前必须解析失败，不落盘。
    ui.set_export_wav_range_mode("selection".into());
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    let receipt = ui.get_module_status().to_string();
    assert_eq!(field_of(&receipt, "outcome"), "error");
    assert_eq!(field_of(&receipt, "error"), "range-unavailable");
    assert_zh(field_of(&receipt, "message").as_str(), "没有选中片段");
    assert!(
        !field_of(&receipt, "next").trim().is_empty(),
        "失败回执必须带下一步: {receipt}"
    );
    assert!(
        !target.exists(),
        "范围不可用时不得落盘半成品文件（静默回落全曲会造出文件）"
    );
    assert!(!ui.get_export_wav_has_output(), "失败后打开目录必须禁用");
    assert_zh(ui.get_export_wav_result().as_str(), "导出失败");
    assert!(
        !ui.get_export_wav_measurement().is_empty()
            && !ui.get_export_wav_measurement().contains("尚未导出"),
        "失败必须收敛 measurement，实得 `{}`",
        ui.get_export_wav_measurement()
    );
    assert!(
        !ui.get_export_wav_preflight().is_empty()
            && !ui.get_export_wav_preflight().contains("正在测量"),
        "失败必须收敛 preflight，实得 `{}`",
        ui.get_export_wav_preflight()
    );
    report_line("export-wav-range: missing selection loud error ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// 判据 ②的补充：用户手改时长仍是显式覆盖（不会被自动范围帧数静默压掉）。
fn manual_duration_overrides_the_cycle_length() {
    let dir = scratch_dir("override");
    let (project, _, _) = two_clip_project(-6.0);
    let hz = project.sample_rate().hz();
    let target = dir.join("override.wav");
    let fixture = build_ui(&project, &target, "override duration");
    let ui = &fixture.ui;
    ui.set_cycle_enabled(true);
    ui.set_cycle_start_ticks(960);
    ui.set_cycle_end_ticks(4_801);
    ui.invoke_open_export_wav();
    ui.invoke_select_export_range("cycle".into());
    assert!(ui.get_export_wav_seconds_auto());

    // 用户手改：`seconds-auto=false` 是 TextInput.edited 的宿主侧等价结果。
    ui.set_export_wav_seconds_auto(false);
    ui.set_export_wav_seconds("0.750".into());
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "手改时长导出必须成功: {receipt}"
    );
    assert_eq!(
        field_of(&receipt, "range_seconds"),
        "0.750",
        "手改时长必须覆盖范围自动长度"
    );
    assert_eq!(
        u64::from(wav_frames(&target)),
        (0.750_f64 * f64::from(hz)).round() as u64,
        "手改 0.750 秒 ⇒ 帧数按唯一 resolve 口径四舍五入"
    );
    report_line("export-wav-range: manual duration override ok");
    std::fs::remove_dir_all(&dir).ok();
}

/// 判据 ⑥（`T-FIX-2006155` 缺陷四）：完成结果区必须显示结构化参数 —— 采样率 /
/// 位深 / 声道 / 帧数（+时长），而不只是路径与测量值。结构化模块回执里这些字段
/// 早就有；这里钉的是对话框里人眼可见的那一行。
fn result_line_shows_structured_parameters() {
    let dir = scratch_dir("result-params");
    let (project, _, _) = two_clip_project(-6.0);
    let hz = project.sample_rate().hz();
    let target = dir.join("result-params.wav");
    let fixture = build_ui(&project, &target, "result params");
    let ui = &fixture.ui;

    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    // 缺省跟随工程：`two_clip_project` 用 `YebanProjectV1::default()` ⇒
    // `audio_config.bit_depth` 是 Float32 ⇒ 位深格播种为 "32f"。
    assert_eq!(
        ui.get_export_wav_bit_depth().as_str(),
        "32f",
        "位深格必须按工程播种（Float32 工程 ⇒ 32f）"
    );
    // 声道缺省立体声。
    assert_eq!(
        ui.get_export_wav_channels().as_str(),
        "2",
        "声道缺省必须是立体声"
    );

    ui.set_export_wav_seconds("0.5".into());
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.invoke_export_wav();
    finish_export(&fixture);

    let receipt = ui.get_module_status().to_string();
    assert!(ui.get_module_status_succeeded(), "导出必须成功: {receipt}");
    let result = ui.get_export_wav_result().to_string();
    assert_zh(&result, "结果：");
    assert!(
        result.contains(&format!("{hz} Hz")),
        "结果区必须显示采样率 {hz} Hz: {result}"
    );
    assert!(
        result.contains("32 bit"),
        "结果区必须显示位深 32 bit（工程 32f）: {result}"
    );
    assert!(
        result.contains("2 声道"),
        "结果区必须显示声道 2 声道: {result}"
    );
    assert!(
        result.contains("24000 帧"),
        "结果区必须显示帧数 24000 帧（0.5s @ {hz} Hz）: {result}"
    );
    assert!(
        result.contains("0.500 秒"),
        "结果区必须显示时长 0.500 秒: {result}"
    );
    report_line("export-wav-range: result params ok");
    std::fs::remove_dir_all(&dir).ok();
}
