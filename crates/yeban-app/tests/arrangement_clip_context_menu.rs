//! T-FIX-2004668（返工 T-FIX-451）：编曲区片段的右键菜单与内联重命名。
//!
//! 链路：片段拖动面右键 → `clip-context-popup` 的「重命名片段」→ 片段标题
//! 内联输入 → Enter 提交 `Op::SetClipName`；Esc 取消。界面传的是**摆放身份**
//! （`ClipPlacement::id`）；宿主与断言侧都先解析出 `clip_pool` 的键再读写
//! 池条目；空名照模型现状允许。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;

use live::{LiveControlPlane, LiveWiringOptions, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use std::collections::BTreeMap;
use std::rc::Rc;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_app::waveform_cache;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig};
use yeban_model::samples::filled_project;
use yeban_model::{AssetHash, EntityId, MidiNote, YebanProjectV1};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{
    METHOD_DISPATCH_KEY_PRESS, METHOD_DISPATCH_POINTER_DOWN, METHOD_DISPATCH_POINTER_UP,
    METHOD_NODE,
};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;

fn assemble() -> (yeban_app::ui::MainWindow, Rc<UndoPort>, LiveControlPlane) {
    assemble_project(filled_project())
}

fn assemble_project(
    project: YebanProjectV1,
) -> (yeban_app::ui::MainWindow, Rc<UndoPort>, LiveControlPlane) {
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<arrangement-clip-context-menu>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影");
    yeban_app::host::wire_clip_gain_apply(ui.ui(), &port);
    yeban_app::host::wire_aether_actions(
        ui.ui(),
        Rc::clone(&port),
        Rc::new(std::cell::RefCell::new(
            yeban_app::engine_host::EngineHost::new(),
        )),
        Rc::new(std::cell::RefCell::new(view)),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let plane = ui.into_control_plane(Permission::Interactive);
    (window, port, plane)
}

fn node_bounds(plane: &mut LiveControlPlane, seq: i64, id: &str) -> serde_json::Value {
    let node = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": id })),
    ));
    assert!(!node.is_error(), "`{id}` 必须在运行时控件树里: {node:?}");
    node.result.expect("有 result")["node"]["bounds"].clone()
}

fn tree_has(plane: &mut LiveControlPlane, seq: i64, id: &str) -> bool {
    !plane
        .plane()
        .try_line(&request_line(
            seq,
            METHOD_NODE,
            Some(json!({ "elementId": id })),
        ))
        .is_error()
}

fn press_key(plane: &mut LiveControlPlane, seq: i64, key_code: &str) {
    let pressed = plane.plane().try_line(&request_line(
        seq,
        METHOD_DISPATCH_KEY_PRESS,
        Some(json!({ "keyCode": key_code })),
    ));
    assert!(
        !pressed.is_error(),
        "键盘注入 {key_code} 必须落到真实窗口: {pressed:?}"
    );
}

/// 摆放身份 → 池条目名：先在各轨 `clips` 里找摆放，再取它的 `clip_id` 读池。
/// （`timeline-blocks` 的 `clip_ulid` 是摆放身份，⛔ 不是 `clip_pool` 的键。）
fn pool_name(port: &Rc<UndoPort>, placement_ulid: &str) -> String {
    let placement_id = placement_ulid
        .parse::<yeban_model::EntityId>()
        .expect("摆放身份");
    let project = port.project();
    let clip_id = project
        .tracks
        .values()
        .find_map(|track| track.clips.get(&placement_id).map(|p| p.clip_id))
        .expect("摆放必须在某轨上");
    project
        .clip_pool
        .get(&clip_id)
        .expect("片段仍在池里")
        .name
        .clone()
}

/// 单声道 f32 恒定值 WAV（48 kHz，便于 `waveform_cache` 解码出已知峰值）。
fn constant_wav(frames: usize, value: f32) -> Vec<u8> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "yeban-5576-{}-{}.wav",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    yeban_render::wav::write_plain_wav(
        &path,
        &yeban_render::rf64::PcmFormat::float(1, 48_000, 32),
        &yeban_render::dither::PcmBuffer::Float32(vec![value; frames]),
    )
    .expect("写判据 WAV");
    let bytes = std::fs::read(&path).expect("读判据 WAV");
    std::fs::remove_file(&path).expect("删判据 WAV");
    bytes
}

/// 把演示工程的第一条音频片段指向给定字节，返回该摆放身份。
fn project_with_audio_bytes(bytes: &[u8]) -> (YebanProjectV1, String) {
    let mut project = filled_project();
    let (placement_id, clip_id) = project
        .tracks
        .values()
        .flat_map(|track| track.clips.iter())
        .find_map(|(pid, placement)| {
            matches!(
                project.clip_pool.get(&placement.clip_id)?.content,
                ClipContent::Audio { .. }
            )
            .then_some((*pid, placement.clip_id))
        })
        .expect("演示工程必须有音频片段");
    let hash = AssetHash::of_bytes(bytes);
    let yeban_model::project::ClipContent::Audio { asset, .. } =
        &mut project.clip_pool.get_mut(&clip_id).expect("池条目").content
    else {
        unreachable!("上面已筛过 Audio");
    };
    *asset = hash;
    (project, placement_id.to_string())
}

/// 在 Lead 轨从 0 起放两条首尾相接的 plain MIDI 摆放（合并菜单判据夹具）。
fn add_adjacent_midi_fixture(project: &mut YebanProjectV1) -> (String, String) {
    let track_id = project
        .tracks
        .iter()
        .find_map(|(id, track)| (track.name == "Lead").then_some(*id))
        .expect("filled_project 必须有 Lead 轨");
    // Lead 原有 loop 片段不参与本判据；清空后从 0 起放两条首尾相接的 plain MIDI。
    project.track_mut(&track_id).expect("Lead 轨").clips.clear();
    let left_clip_id = EntityId::new();
    let right_clip_id = EntityId::new();
    let left_id = EntityId::new();
    let right_id = EntityId::new();

    let mut left_notes = BTreeMap::new();
    let note = MidiNote::new(EntityId::new(), 0, 60, 480);
    left_notes.insert(note.id, note);
    let mut right_notes = BTreeMap::new();
    let note = MidiNote::new(EntityId::new(), 0, 64, 480);
    right_notes.insert(note.id, note);

    project.clip_pool.insert(
        left_clip_id,
        ClipPoolEntry {
            id: left_clip_id,
            name: "Merge Left".to_owned(),
            content: ClipContent::Midi { notes: left_notes },
        },
    );
    project.clip_pool.insert(
        right_clip_id,
        ClipPoolEntry {
            id: right_clip_id,
            name: "Merge Right".to_owned(),
            content: ClipContent::Midi { notes: right_notes },
        },
    );
    let plain = |id, clip_id, start_tick| ClipPlacement {
        id,
        clip_id,
        start_tick,
        duration_ticks: 960,
        loop_config: LoopConfig::default(),
        muted: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    project
        .track_mut(&track_id)
        .expect("Lead 轨")
        .clips
        .insert(left_id, plain(left_id, left_clip_id, 0));
    project
        .track_mut(&track_id)
        .expect("Lead 轨")
        .clips
        .insert(right_id, plain(right_id, right_clip_id, 960));
    (left_id.to_string(), right_id.to_string())
}

fn placement_exists(port: &Rc<UndoPort>, placement_ulid: &str) -> bool {
    port.project().tracks.values().any(|track| {
        track
            .clips
            .keys()
            .any(|id| id.to_string() == placement_ulid)
    })
}

/// 摆放身份 → 当前 `clip_gain_db`（音频片段）。
fn clip_gain(port: &Rc<UndoPort>, placement_ulid: &str) -> f32 {
    let placement_id = placement_ulid.parse::<EntityId>().expect("摆放身份");
    let project = port.project();
    let clip_id = project
        .tracks
        .values()
        .find_map(|track| track.clips.get(&placement_id).map(|p| p.clip_id))
        .expect("摆放必须在某轨上");
    let ClipContent::Audio { gain_db, .. } = &project
        .clip_pool
        .get(&clip_id)
        .expect("片段仍在池里")
        .content
    else {
        panic!("判据目标必须是音频片段");
    };
    *gain_db
}

/// 把给定资产包络送进会话波形缓存并等到可查（`peaks` 与归一化同源）。
fn install_peak(asset: &AssetHash, bytes: Vec<u8>) {
    waveform_cache::spawn_batch(vec![(asset.0.clone(), bytes)]);
    for _ in 0..500 {
        if waveform_cache::is_cached(&asset.0) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("波形缓存未在 5s 内产出 {}", asset.0);
}

/// 按摆放身份右键其片段中心，返回 `timeline-blocks` 行下标。
fn right_click_clip(
    plane: &mut LiveControlPlane,
    seq: i64,
    window: &yeban_app::ui::MainWindow,
    target: &str,
) -> usize {
    let blocks = window.get_timeline_blocks();
    let index = (0..blocks.row_count())
        .find(|i| {
            blocks
                .row_data(*i)
                .is_some_and(|blk| blk.clip_ulid == target)
        })
        .expect("目标片段必须出现在时间线模型里");
    let body_id = format!("clip-{target}-body");
    let bounds = node_bounds(plane, seq, &body_id);
    let x = bounds["width"].as_f64().expect("width") / 2.0;
    let y = bounds["height"].as_f64().expect("height") / 2.0;
    let down = plane.plane().try_line(&request_line(
        seq + 1,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({ "elementId": body_id, "xOffset": x, "yOffset": y, "button": "right" })),
    ));
    assert!(!down.is_error(), "目标片段右键必须落到真实窗口: {down:?}");
    let up = plane.plane().try_line(&request_line(
        seq + 2,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "right" })),
    ));
    assert!(!up.is_error(), "右键松手必须成功: {up:?}");
    index
}

/// 在片段拖动面中心右键，返回 `(clip 下标, 片段身份, 旧标签)`。
fn right_click_first_clip(
    plane: &mut LiveControlPlane,
    seq: i64,
    window: &yeban_app::ui::MainWindow,
) -> (usize, String, String) {
    let blocks = window.get_timeline_blocks();
    let (index, clip_id, label) = (0..blocks.row_count())
        .find_map(|i| {
            let blk = blocks.row_data(i)?;
            let id = blk.clip_ulid.to_string();
            (!id.is_empty()).then(|| (i, id, blk.label.to_string()))
        })
        .expect("演示工程必须至少有一个带身份的片段");
    let body_id = format!("clip-{clip_id}-body");
    let bounds = node_bounds(plane, seq, &body_id);
    let x = bounds["width"].as_f64().expect("width") / 2.0;
    let y = bounds["height"].as_f64().expect("height") / 2.0;
    let down = plane.plane().try_line(&request_line(
        seq + 1,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({ "elementId": body_id, "xOffset": x, "yOffset": y, "button": "right" })),
    ));
    assert!(!down.is_error(), "片段右键必须落到真实窗口: {down:?}");
    let up = plane.plane().try_line(&request_line(
        seq + 2,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "right" })),
    ));
    assert!(!up.is_error(), "右键松手必须成功: {up:?}");
    (index, clip_id, label)
}

#[test]
fn clip_context_menu_rename_enter_updates_authority_and_ui() {
    use slint::ComponentHandle as _;
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, port, mut plane) = assemble();
    let (index, clip_id, old_label) = right_click_first_clip(&mut plane, 1, &window);
    assert!(
        tree_has(&mut plane, 4, "arrangement-clip-context-rename"),
        "片段右键后菜单项必须进入运行时树"
    );

    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    assert!(
        !tree_has(&mut plane, 6, "arrangement-clip-context-rename"),
        "点「重命名片段」后菜单必须关闭"
    );
    let input = find_by_accessible_id(&window, "arrangement-clip-rename-input")
        .expect("片段内联改名输入必须进入运行时树");
    assert_eq!(
        input.accessible_value().as_deref(),
        Some(old_label.as_str()),
        "编辑器必须预填当前片段名"
    );
    input.set_accessible_value("主歌 A");
    press_key(&mut plane, 8, "Enter");

    assert_eq!(
        pool_name(&port, &clip_id),
        "主歌 A",
        "Enter 必须提交 Op::SetClipName 到权威工程"
    );
    assert_eq!(
        window
            .get_timeline_blocks()
            .row_data(index)
            .expect("片段块")
            .label,
        "主歌 A",
        "重投影后界面片段标签必须同步更新"
    );
    assert!(
        !tree_has(&mut plane, 12, "arrangement-clip-rename-input"),
        "提交后内联编辑器必须关闭"
    );
}

#[test]
fn clip_rename_escape_leaves_the_name_unchanged() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, port, mut plane) = assemble();
    let (_, clip_id, old_label) = right_click_first_clip(&mut plane, 1, &window);
    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    let _ = find_by_accessible_id(&window, "arrangement-clip-rename-input").expect("改名输入出现");
    press_key(&mut plane, 4, "Escape");
    assert_eq!(
        pool_name(&port, &clip_id),
        old_label,
        "Esc 必须取消，不改工程名"
    );
    assert!(
        !tree_has(&mut plane, 8, "arrangement-clip-rename-input"),
        "Esc 后内联编辑器必须关闭"
    );
}

#[test]
fn clip_rename_allows_clearing_the_name_like_the_model() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, port, mut plane) = assemble();
    let (_, clip_id, _) = right_click_first_clip(&mut plane, 1, &window);
    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    let input =
        find_by_accessible_id(&window, "arrangement-clip-rename-input").expect("改名输入必须出现");
    // 模型 `Op::SetClipName` 不查空名；界面照模型现状允许清空。
    input.set_accessible_value("");
    press_key(&mut plane, 4, "Enter");
    assert_eq!(
        pool_name(&port, &clip_id),
        "",
        "空名必须按模型口径提交，而不是被界面静默丢弃"
    );
}

/// ISS-MX9HEO4X-000901：Windows 实机右键**片段头**无菜单。根因不是缺功能，
/// 是菜单挂在原生 `PopupWindow` 上：Windows 另建顶层窗口，主窗口截图与 UIA
/// 都看不到它。判据要求菜单项属于主窗口的控件树（`parent` 非空），而不是
/// 独立顶层弹窗；旧实现此处 `parent == null`，红。
#[test]
fn clip_header_right_click_menu_is_in_main_window_tree() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, _port, mut plane) = assemble();
    let blocks = window.get_timeline_blocks();
    let (index, clip_id) = (0..blocks.row_count())
        .find_map(|i| {
            let blk = blocks.row_data(i)?;
            let id = blk.clip_ulid.to_string();
            (!id.is_empty()).then_some((i, id))
        })
        .expect("演示工程必须至少有一个带身份的片段");
    let old_label = blocks.row_data(index).expect("片段块").label.to_string();
    let header_id = format!("clip-{clip_id}-header");
    let bounds = node_bounds(&mut plane, 1, &header_id);
    let x = bounds["width"].as_f64().expect("width") / 2.0;
    let y = 6.0_f64.min(bounds["height"].as_f64().expect("height") / 2.0);
    let down = plane.plane().try_line(&request_line(
        2,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({ "elementId": header_id, "xOffset": x, "yOffset": y, "button": "right" })),
    ));
    assert!(!down.is_error(), "片段头右键必须落到真实窗口: {down:?}");
    let up = plane.plane().try_line(&request_line(
        3,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "right" })),
    ));
    assert!(!up.is_error(), "右键松手必须成功: {up:?}");

    let node = plane.plane().try_line(&request_line(
        4,
        METHOD_NODE,
        Some(json!({ "elementId": "arrangement-clip-context-rename" })),
    ));
    assert!(
        !node.is_error(),
        "片段头右键后「重命名片段」必须可寻址: {node:?}"
    );
    let menu = &node.result.expect("有 result")["node"];
    assert_eq!(
        menu["visible"],
        json!(true),
        "菜单项必须在主窗口可见，而不是隐藏的顶层弹窗"
    );
    assert!(
        !menu["parent"].is_null(),
        "菜单项必须挂在主窗口控件树里（Windows UIA 才能枚举）；独立顶层弹窗的 parent 为空"
    );

    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    let input = find_by_accessible_id(&window, "arrangement-clip-rename-input")
        .expect("片段头右键也必须到达内联重命名输入");
    assert_eq!(
        input.accessible_value().as_deref(),
        Some(old_label.as_str()),
        "内联输入必须预填当前片段名"
    );
    press_key(&mut plane, 6, "Escape");
    assert!(
        !tree_has(&mut plane, 8, "arrangement-clip-rename-input"),
        "Esc 后内联输入必须关闭"
    );
    assert_eq!(
        blocks.row_data(index).expect("片段块").label,
        old_label,
        "取消不得改名"
    );
}

/// 1:1 菜单可见性：新项进入运行时树，底部「应用片段增益」不被裁掉；
/// 设 `YEBAN_5576_SHOT` 时把真实像素写到该路径。
#[test]
fn clip_context_menu_exposes_normalize_and_gain_at_one_to_one() {
    let (window, _port, mut plane) = assemble();
    let (_, clip_id, _) = right_click_first_clip(&mut plane, 1, &window);
    for id in [
        "arrangement-clip-context-delete",
        "arrangement-clip-context-copy",
        "arrangement-clip-context-merge",
        "arrangement-clip-context-normalize-peak",
        "arrangement-clip-gain-input",
        "arrangement-clip-context-gain-apply",
    ] {
        assert!(tree_has(&mut plane, 4, id), "1:1 右键菜单必须包含 `{id}`");
        let bounds = node_bounds(&mut plane, 5, id);
        let bottom = bounds["y"].as_f64().unwrap() + bounds["height"].as_f64().unwrap();
        assert!(bottom <= 900.0, "`{id}` 底部 {bottom} 超出 1:1 画布");
    }
    assert_eq!(
        window.get_timeline_blocks().row_data(0).unwrap().clip_ulid,
        clip_id,
        "右键必须选中目标片段"
    );
    if let Some(path) = std::env::var_os("YEBAN_5576_SHOT") {
        let image = plane.capture().expect("抓 1:1 像素");
        std::fs::write(&path, image.pixels()).expect("写原始 RGB");
        std::fs::write(
            format!("{}.size", path.to_string_lossy()),
            format!("{}x{}", image.width(), image.height()),
        )
        .expect("写尺寸");
    }
}

/// 已知峰值 0.5：归一化写入 `old + (-1 - 20·log10(peak))`，撤销回原增益。
#[test]
fn clip_normalize_peak_writes_the_formula_and_undo_restores_gain() {
    let bytes = constant_wav(48_000, 0.5);
    let (project, placement) = project_with_audio_bytes(&bytes);
    let asset = match &project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .expect("音频条目")
        .content
    {
        ClipContent::Audio { asset, .. } => asset.clone(),
        ClipContent::Midi { .. } => unreachable!(),
    };
    install_peak(&asset, bytes.clone());
    let (window, port, mut plane) = assemble_project(project);
    let old = clip_gain(&port, &placement);
    let peaks = waveform_cache::peaks(&asset.0, usize::MAX);
    let peak = peaks.iter().copied().fold(0.0_f32, f32::max);
    assert!((peak - 0.5).abs() < 1e-3, "夹具峰值必须已知: {peak}");

    right_click_clip(&mut plane, 1, &window, &placement);
    find_by_accessible_id(&window, "arrangement-clip-context-normalize-peak")
        .expect("归一化项可寻址")
        .invoke_accessible_default_action();
    let new = clip_gain(&port, &placement);
    let expected = old + (-1.0 - 20.0 * peak.log10());
    assert!(
        (new - expected).abs() < 1e-4,
        "归一化增益必须按公式: {new} vs {expected}"
    );
    assert!(
        window.get_toast_message().contains("-1.0 dBFS"),
        "成功回执必须可见: {}",
        window.get_toast_message()
    );
    assert_eq!(port.display().undoable, 1, "归一化必须走一次可撤销提交");

    let _ = port.perform(UiAction::Undo);
    assert!(
        (clip_gain(&port, &placement) - old).abs() < f32::EPSILON,
        "撤销必须回到原增益 {old}"
    );
}

/// 静默源（峰值 0）：响亮拒绝、增益不变、不产生提交。
#[test]
fn clip_normalize_silent_source_is_rejected_without_writing() {
    let bytes = constant_wav(48_000, 0.0);
    let (project, placement) = project_with_audio_bytes(&bytes);
    let asset = match &project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .expect("音频条目")
        .content
    {
        ClipContent::Audio { asset, .. } => asset.clone(),
        ClipContent::Midi { .. } => unreachable!(),
    };
    install_peak(&asset, bytes);
    let (window, port, mut plane) = assemble_project(project);
    let old = clip_gain(&port, &placement);
    right_click_clip(&mut plane, 1, &window, &placement);
    find_by_accessible_id(&window, "arrangement-clip-context-normalize-peak")
        .expect("归一化项可寻址")
        .invoke_accessible_default_action();
    assert!(
        window.get_toast_message().contains("静默源"),
        "必须给出可见原因: {}",
        window.get_toast_message()
    );
    assert_eq!(clip_gain(&port, &placement), old, "静默源不得写增益");
    assert_eq!(port.display().undoable, 0, "拒绝不得产生提交");
}

/// 峰值不可测（波形缓存无该资产）：响亮拒绝、增益不变。
#[test]
fn clip_normalize_without_waveform_peaks_is_rejected_without_writing() {
    // 用不与其它判据共享的字节，保证缓存里没有它。
    let bytes = constant_wav(48_000, 0.125);
    let (project, placement) = project_with_audio_bytes(&bytes);
    let (window, port, mut plane) = assemble_project(project);
    let old = clip_gain(&port, &placement);
    right_click_clip(&mut plane, 1, &window, &placement);
    find_by_accessible_id(&window, "arrangement-clip-context-normalize-peak")
        .expect("归一化项可寻址")
        .invoke_accessible_default_action();
    assert!(
        window.get_toast_message().contains("波形尚未测出"),
        "必须给出可见原因: {}",
        window.get_toast_message()
    );
    assert_eq!(clip_gain(&port, &placement), old, "不可测不得写增益");
    assert_eq!(port.display().undoable, 0, "拒绝不得产生提交");
}

/// 数值入口：有限值经 `SetClipGain` 写入且可撤销；非有限文本响亮拒绝。
#[test]
fn clip_numeric_gain_entry_writes_and_rejects_non_finite() {
    let bytes = constant_wav(48_000, 0.5);
    let (project, placement) = project_with_audio_bytes(&bytes);
    let (window, port, mut plane) = assemble_project(project);
    let old = clip_gain(&port, &placement);
    right_click_clip(&mut plane, 1, &window, &placement);
    let input = find_by_accessible_id(&window, "arrangement-clip-gain-input")
        .expect("增益输入必须进入运行时树");
    input.set_accessible_value("-3.5 dB");
    find_by_accessible_id(&window, "arrangement-clip-context-gain-apply")
        .expect("应用项可寻址")
        .invoke_accessible_default_action();
    assert_eq!(clip_gain(&port, &placement), -3.5, "数值入口必须写入");
    assert_eq!(port.display().undoable, 1, "数值写入必须可撤销");
    let _ = port.perform(UiAction::Undo);
    assert_eq!(clip_gain(&port, &placement), old, "撤销必须回原增益");

    right_click_clip(&mut plane, 8, &window, &placement);
    let input = find_by_accessible_id(&window, "arrangement-clip-gain-input")
        .expect("增益输入必须再次进入运行时树");
    input.set_accessible_value("NaN");
    find_by_accessible_id(&window, "arrangement-clip-context-gain-apply")
        .expect("应用项可寻址")
        .invoke_accessible_default_action();
    assert!(
        window.get_toast_message().contains("请输入有限数值"),
        "非有限输入必须响亮拒绝: {}",
        window.get_toast_message()
    );
    assert_eq!(clip_gain(&port, &placement), old, "非法输入不得写工程");
    assert_eq!(port.display().undoable, 0, "非法输入不得产生提交");
}

/// T-FIX-2006644：菜单「删除片段」走既有删除构造点与撤销链。
#[test]
fn clip_context_delete_removes_placement_and_undo_restores() {
    let (window, port, mut plane) = assemble();
    let (_, clip_id, _) = right_click_first_clip(&mut plane, 1, &window);
    assert!(placement_exists(&port, &clip_id), "夹具片段必须在");

    find_by_accessible_id(&window, "arrangement-clip-context-delete")
        .expect("删除项可寻址")
        .invoke_accessible_default_action();
    assert!(!placement_exists(&port, &clip_id), "删除后摆放必须消失");
    assert!(
        window.get_toast_message().contains("已删除"),
        "删除必须有可见回执: {}",
        window.get_toast_message()
    );
    assert_eq!(port.display().undoable, 1, "删除必须是一步可撤销提交");

    let _ = port.perform(UiAction::Undo);
    assert!(placement_exists(&port, &clip_id), "撤销必须恢复被删摆放");
}

/// T-FIX-2006644：菜单「复制片段」写进程内片段剪贴板，贴回得到一份新摆放。
#[test]
fn clip_context_copy_puts_the_clip_on_the_clipboard() {
    let (window, port, mut plane) = assemble();
    let (_, clip_id, _) = right_click_first_clip(&mut plane, 1, &window);
    let before: usize = port
        .project()
        .tracks
        .values()
        .map(|track| track.clips.len())
        .sum();

    find_by_accessible_id(&window, "arrangement-clip-context-copy")
        .expect("复制项可寻址")
        .invoke_accessible_default_action();
    assert!(window.get_clipboard_has_clip(), "复制后片段剪贴板必须就绪");
    assert!(
        window.get_toast_message().contains("已复制片段"),
        "复制必须有可见回执: {}",
        window.get_toast_message()
    );
    assert!(placement_exists(&port, &clip_id), "复制不得改动原摆放");

    let project = port.project();
    assert!(
        yeban_app::host::clipboard_paste(&window, &port, &project),
        "复制后必须能贴回"
    );
    let after: usize = port
        .project()
        .tracks
        .values()
        .map(|track| track.clips.len())
        .sum();
    assert_eq!(after, before + 1, "贴回必须新增一份摆放");
}

/// T-FIX-2006644：菜单「合并相邻片段」落到既有多选合并构造点，一步撤销还原两条。
#[test]
fn clip_context_merge_merges_adjacent_clips_and_undo_restores() {
    let mut project = filled_project();
    let (left, right) = add_adjacent_midi_fixture(&mut project);
    let (window, port, mut plane) = assemble_project(project);
    right_click_clip(&mut plane, 1, &window, &left);
    window.set_selected_clip_ulids(slint::ModelRc::new(slint::VecModel::from(vec![
        left.clone().into(),
        right.clone().into(),
    ])));

    find_by_accessible_id(&window, "arrangement-clip-context-merge")
        .expect("合并项可寻址")
        .invoke_accessible_default_action();
    assert!(!placement_exists(&port, &left), "合并后左摆放必须消失");
    assert!(!placement_exists(&port, &right), "合并后右摆放必须消失");
    assert!(
        port.project()
            .clip_pool
            .values()
            .any(|entry| entry.name.ends_with("(Merged)")),
        "合并必须产出 Merge 片段"
    );
    assert_eq!(port.display().undoable, 1, "合并必须是一步可撤销提交");

    let _ = port.perform(UiAction::Undo);
    assert!(placement_exists(&port, &left), "撤销必须恢复左摆放");
    assert!(placement_exists(&port, &right), "撤销必须恢复右摆放");
}
