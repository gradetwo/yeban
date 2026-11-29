//! 量化 / 人性化应用的可见回执（T-FIX-1128，ISS-MX0915N9-13849C）：
//!
//! dou-win-133 Windows 实机报告：选中 4 颗音符点「应用量化」后
//! 人性化·量化面板不关闭、无成功 toast、humanize-error-line 为空、
//! 按钮可重复点击，用户无法区分「成功无变化」与「按钮无响应」。
//!
//! ## 本文件钉住的链路
//!
//! | 环 | 位置 |
//! | :--- | :--- |
//! | 输入面 | `ui/dialogs/humanize_dialog.slint` 的两枚应用按钮（语义 ID `quantize-apply-button` / `humanize-apply-button`） |
//! | 宿主消费 | `src/host.rs` 的 `wire_humanize_dialog`：成功 ⇒ `report_notice`（toast ＋ 模块回执，带颗数）＋ 关弹窗；无变化 ⇒ toast 明示（弹窗不关、⛔ 不提交）；失败 ⇒ error-line（弹窗不关） |
//! | 防重复提交 | `MainWindow.humanize-applying`：应用期间两枚按钮禁用，宿主侧同名守卫让重入调用直接返回 |
//! | 撤销 | 一次应用 = 一条 `UndoPort` 记录（一步撤销） |
//!
//! ## 口径（每一条都是决定，不是意外）
//!
//! 1. 成功回执的颗数 = **实际被改动的音符数**（op 里新值 ≠ 旧值的不同 `note_id` 数，⛔ 不是 op 条数：量化一颗音符最多两条 op，人性化恒两条）。
//! 2. 已对齐无变化是**成功态**，⛔ 不是失败：toast 明示「已对齐，无变化」，弹窗不关（与口径④「空展开不提交」一致），error-line 保持空。
//! 3. 强度 0 同样是无变化：toast 明示「强度为 0」，⛔ 不谎称「已对齐」（音符明明离格）。
//! 4. 人性化抖动量全 0 同样是无变化：不提交身份 op（⛔ 不造一个什么都没改的撤销步），toast 明示。
//! 5. 失败（解析失败 / 未选中剪辑 / 不是 MIDI 片段 / 模型拒绝）⇒ 原因写进 `humanize-error`，弹窗**不关**、⛔ 不提交、⛔ 不弹成功 toast。
//! 6. 应用期间按钮禁用：`.slint` 侧 `applying` 门 + 宿主侧重入守卫，两层；判据⑤在门开着时点按钮，断言**一次提交都没有**。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code，
// 而 `-D warnings` 会把它判红（`piano_roll_drag_scroll.rs` 同款处理）。
#[allow(dead_code)]
mod live;

use live::{LiveControlPlane, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use std::rc::Rc;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::clip_ops::{derive_track_seed, humanize_note};
use yeban_model::music::MidiNote;
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, YebanProjectV1};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{
    METHOD_DISPATCH_POINTER_DOWN, METHOD_DISPATCH_POINTER_UP, METHOD_NODE,
};

/// 权威会话的时间戳（固定值 ⇒ 确定性；判据不依赖真实时钟）。
const NOW_MS: u64 = 1_760_000_000_000;

/// 装配一台**带权威会话**的活窗口（`piano_roll_humanize_quantize_ui.rs` 同款）。
fn assemble() -> (yeban_app::ui::MainWindow, Rc<UndoPort>, LiveControlPlane) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<humanize-quantize-apply-receipt>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &live::LiveWiringOptions {
            permission: yeban_ui_test_port::port::Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..live::LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let plane = ui.into_control_plane(yeban_ui_test_port::port::Permission::Interactive);
    (window, port, plane)
}

/// 用指定音符装配活窗口 —— 第一个 MIDI 片段的音符被换成
/// `(起点, 音高, 微时值, 时值)` 列表（力度一律 100）。
/// 返回（窗口，端口，控制面，片段身份，音符身份 —— 按起点排序）。
fn assemble_with_notes(
    specs: &[(u64, u8, Option<i16>, u64)],
) -> (
    yeban_app::ui::MainWindow,
    Rc<UndoPort>,
    LiveControlPlane,
    EntityId,
    Vec<EntityId>,
) {
    let mut project = filled_project();
    let (placement_ulid, _track_id, clip_id) = first_midi_clip(&project);
    let _ = placement_ulid;
    let mut notes = std::collections::BTreeMap::new();
    for (start, pitch, micro, duration) in specs {
        let id = EntityId::new();
        let mut note = MidiNote::new(id, *start, *pitch, *duration);
        note.micro_timing_ticks = *micro;
        notes.insert(id, note);
    }
    let mut by_start: Vec<(u64, EntityId)> = notes
        .iter()
        .map(|(id, note)| (note.start_tick, *id))
        .collect();
    by_start.sort();
    let ids: Vec<EntityId> = by_start.iter().map(|(_, id)| *id).collect();
    let entry = project.clip_pool.get_mut(&clip_id).expect("片段必须在池里");
    entry.content = yeban_model::project::ClipContent::Midi { notes };
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<humanize-quantize-apply-receipt-notes>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &live::LiveWiringOptions {
            permission: yeban_ui_test_port::port::Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..live::LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let plane = ui.into_control_plane(yeban_ui_test_port::port::Permission::Interactive);
    (window, port, plane, clip_id, ids)
}

/// 权威工程里**第一个**带音符的 MIDI 片段：（摆放身份 ULID，音轨身份，片段身份）。
fn first_midi_clip(project: &YebanProjectV1) -> (String, EntityId, EntityId) {
    for (track_id, track) in project.tracks.iter() {
        for placement in track.clips.values() {
            if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                && entry.content.notes().is_some_and(|notes| !notes.is_empty())
            {
                return (
                    placement.id.to_canonical_string(),
                    *track_id,
                    placement.clip_id,
                );
            }
        }
    }
    panic!("filled_project 必须含至少一个带音符的 MIDI 片段");
}

/// 片段音符的起点快照 —— 按**起点**排序。
fn note_starts(project: &YebanProjectV1, clip_id: EntityId) -> Vec<u64> {
    let entry = project.clip_pool.get(&clip_id).expect("片段必须在池里");
    let notes = entry.content.notes().expect("必须是 MIDI 片段");
    let mut starts: Vec<u64> = notes.values().map(|note| note.start_tick).collect();
    starts.sort();
    starts
}

/// 权威文档的一份快照（读不到 ⇒ 直接判据红：那是前提不成立，⛔ 不是「改动没生效」）。
fn live_project(port: &UndoPort) -> YebanProjectV1 {
    port.try_project()
        .expect("端口必须有一份权威工程（没有 ⇒ 本文件的每一条都无从判起）")
}

/// 把某个剪辑**选中**（走 `.slint` 包头 `clicked` 调的那一个回调；宿主自己校验身份）。
fn select_clip(window: &yeban_app::ui::MainWindow, ulid: &str) {
    window.invoke_clip_select(ulid.into());
    assert_eq!(
        window.get_selected_clip_ulid().as_str(),
        ulid,
        "夹具前提：宿主必须接受这个身份（否则下面的应用判据空转）"
    );
}

/// 选中给定的音符（卷帘选区口径：有选区 ⇒ 应用只动选区内）。
fn select_notes(window: &yeban_app::ui::MainWindow, ids: &[EntityId]) {
    window.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(
        ids.iter()
            .map(|id| id.to_canonical_string().into())
            .collect::<Vec<slint::SharedString>>(),
    )));
    window.set_selected_note_count(ids.len() as i32);
}

/// 取某个**语义 ID** 在运行时控件树里的包围盒。
fn element_bounds(plane: &mut LiveControlPlane, seq: i64, element_id: &str) -> serde_json::Value {
    let node = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": element_id })),
    ));
    assert!(
        !node.is_error(),
        "`{element_id}` 必须在运行时控件树里（[UI-TEST-001] 语义 ID 寻址）: {node:?}"
    );
    let bounds = node.result.expect("有 result")["node"]["bounds"].clone();
    assert!(!bounds.is_null(), "`{element_id}` 必须有几何包围盒");
    bounds
}

/// 在某个语义 ID 的中心点按下（左键），再在原地抬起。
fn click_by_id(plane: &mut LiveControlPlane, seq: i64, element_id: &str) {
    let bounds = element_bounds(plane, seq, element_id);
    let x_offset = bounds["width"].as_f64().expect("width") / 2.0;
    let y_offset = bounds["height"].as_f64().expect("height") / 2.0;
    let down = plane.plane().try_line(&request_line(
        seq + 1,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({
            "elementId": element_id,
            "xOffset": x_offset,
            "yOffset": y_offset,
            "button": "left"
        })),
    ));
    assert!(
        !down.is_error(),
        "`{element_id}` 按下必须落到真实窗口: {down:?}"
    );
    let up = plane.plane().try_line(&request_line(
        seq + 2,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "left" })),
    ));
    assert!(
        !up.is_error(),
        "`{element_id}` 松手必须落到真实窗口: {up:?}"
    );
}

/// 某个语义 ID 是否在运行时控件树里（不 panic：用于诊断「弹出层还在不在」）。
fn tree_has(plane: &mut LiveControlPlane, seq: i64, element_id: &str) -> bool {
    let node = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": element_id })),
    ));
    !node.is_error()
}

/// 判据 ①：量化成功 ⇒ 弹窗关闭、toast 带颗数（4 颗）、一步撤销、音符全到网格。
///
/// dou-win-133 的原报告场景：选中 4 颗音符点「应用量化」。
#[test]
fn quantize_success_closes_panel_and_toasts_the_count() {
    let (window, port, mut plane, clip_id, ids) = assemble_with_notes(&[
        (100, 60, None, 120),
        (340, 61, None, 120),
        (580, 62, None, 120),
        (820, 63, None, 120),
    ]);
    let placement_ulid = first_midi_clip(&live_project(&port)).0;
    select_clip(&window, &placement_ulid);
    select_notes(&window, &ids);
    let commits_before = port.display().commit_count;
    window.invoke_open_quantize();
    assert!(window.get_humanize_open(), "量化入口必须打开对话框");
    click_by_id(&mut plane, 100, "quantize-apply-button");
    assert!(
        !window.get_humanize_open(),
        "量化成功后弹窗必须关闭（失败时才留着）"
    );
    assert!(
        window.get_show_floating_toast(),
        "量化成功后必须有可见回执（toast）"
    );
    assert_eq!(
        window.get_toast_message().as_str(),
        "已量化 4 颗音符",
        "成功回执必须带实际被改动的音符数"
    );
    assert!(
        !window.get_toast_is_error(),
        "成功回执必须是成功态（⛔ 不是红色失败样式）"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "一次应用 = 一步撤销（撤销栈增量可见）"
    );
    assert_eq!(
        note_starts(&live_project(&port), clip_id),
        vec![0, 240, 480, 720],
        "100% 量化后 4 颗音符全到 1/16 网格"
    );
    port.perform(UiAction::Undo);
    assert_eq!(
        note_starts(&live_project(&port), clip_id),
        vec![100, 340, 580, 820],
        "一次撤销必须把 4 颗音符原样还回"
    );
    let _ = tree_has(&mut plane, 200, "toast-banner");
}

/// 判据 ②：人性化成功 ⇒ 弹窗关闭、toast 带颗数（4 颗）、一步撤销。
///
/// 种子现扫：找一个让 4 颗音符**全都**被改动的种子（抖动抽中 0 会让某颗
/// 音符原样不动，颗数就不是 4 —— 扫描保证判据的期望值是确定的）。
#[test]
fn humanize_success_closes_panel_and_toasts_the_count() {
    let (window, port, mut plane, clip_id, ids) = assemble_with_notes(&[
        (100, 60, None, 120),
        (340, 61, None, 120),
        (580, 62, None, 120),
        (820, 63, None, 120),
    ]);
    let project = live_project(&port);
    let (_placement_ulid, track_id, clip_id2) = first_midi_clip(&project);
    assert_eq!(clip_id, clip_id2, "夹具前提：同一片段");
    let entry = project.clip_pool.get(&clip_id).expect("片段必须在池里");
    let notes = entry.content.notes().expect("必须是 MIDI 片段");
    let seed = (1..=1000_u64)
        .find(|seed| {
            notes.iter().enumerate().all(|(index, (_, note))| {
                let (micro, velocity) =
                    humanize_note(note, derive_track_seed(*seed, &track_id), index, 10, 5);
                Some(micro) != note.micro_timing_ticks || velocity != note.velocity
            })
        })
        .expect("1..=1000 里必须有一个让 4 颗音符全改动的种子");
    let placement_ulid = first_midi_clip(&live_project(&port)).0;
    select_clip(&window, &placement_ulid);
    select_notes(&window, &ids);
    let commits_before = port.display().commit_count;
    window.invoke_open_humanize();
    assert!(window.get_humanize_open(), "人性化入口必须打开对话框");
    window.set_humanize_seed(seed.to_string().into());
    window.set_humanize_time_jitter("10".into());
    window.set_humanize_velocity_jitter("5".into());
    click_by_id(&mut plane, 100, "humanize-apply-button");
    assert!(
        !window.get_humanize_open(),
        "人性化成功后弹窗必须关闭（失败时才留着）"
    );
    assert!(
        window.get_show_floating_toast(),
        "人性化成功后必须有可见回执（toast）"
    );
    assert_eq!(
        window.get_toast_message().as_str(),
        "已对 4 颗音符应用人性化",
        "成功回执必须带实际被改动的音符数"
    );
    assert!(
        !window.get_toast_is_error(),
        "成功回执必须是成功态（⛔ 不是红色失败样式）"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "一次应用 = 一步撤销（撤销栈增量可见）"
    );
}

/// 判据 ③：4 颗音符已在 1/16 网格上 ⇒ 量化是「成功无变化」：toast 明示
/// 已对齐，弹窗不关、error-line 为空、⛔ 不提交。
#[test]
fn quantize_already_aligned_reports_no_change_and_commits_nothing() {
    let (window, port, mut plane, clip_id, ids) = assemble_with_notes(&[
        (0, 60, None, 120),
        (240, 61, None, 120),
        (480, 62, None, 120),
        (720, 63, None, 120),
    ]);
    let placement_ulid = first_midi_clip(&live_project(&port)).0;
    select_clip(&window, &placement_ulid);
    select_notes(&window, &ids);
    let commits_before = port.display().commit_count;
    window.invoke_open_quantize();
    assert!(window.get_humanize_open(), "量化入口必须打开对话框");
    click_by_id(&mut plane, 100, "quantize-apply-button");
    assert!(
        window.get_humanize_open(),
        "已对齐无变化时弹窗不关（用户还能改强度再试）"
    );
    assert!(
        window.get_show_floating_toast(),
        "已对齐时必须有可见回执（⛔ 不能静默）"
    );
    assert_eq!(
        window.get_toast_message().as_str(),
        "量化完成：已对齐，无变化",
        "无变化回执必须明说已对齐（⛔ 不能让用户猜是成功还是按钮没反应）"
    );
    assert!(
        !window.get_toast_is_error(),
        "无变化回执是成功态（⛔ 不能用红色失败样式冒充）"
    );
    assert_eq!(
        window.get_humanize_error().as_str(),
        "",
        "无变化时 error-line 必须为空（它不是失败）"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before,
        "无变化 ⇒ ⛔ 不提交空批次"
    );
    assert_eq!(
        note_starts(&live_project(&port), clip_id),
        vec![0, 240, 480, 720],
        "无变化时音符一位不动"
    );
}

/// 判据 ④：强度 0 ⇒ 量化什么都不改：toast 明示强度为 0（⛔ 不谎称已对齐，
/// 音符明明离格），弹窗不关、⛔ 不提交。
#[test]
fn quantize_zero_strength_reports_no_change_and_commits_nothing() {
    let (window, port, mut plane, clip_id, ids) = assemble_with_notes(&[
        (100, 60, None, 120),
        (340, 61, None, 120),
        (580, 62, None, 120),
        (820, 63, None, 120),
    ]);
    let placement_ulid = first_midi_clip(&live_project(&port)).0;
    select_clip(&window, &placement_ulid);
    select_notes(&window, &ids);
    let commits_before = port.display().commit_count;
    window.invoke_open_quantize();
    assert!(window.get_humanize_open(), "量化入口必须打开对话框");
    window.set_humanize_strength("0".into());
    click_by_id(&mut plane, 100, "quantize-apply-button");
    assert!(
        window.get_humanize_open(),
        "强度 0 时弹窗不关（用户还能改强度再试）"
    );
    assert!(
        window.get_show_floating_toast(),
        "强度 0 时必须有可见回执（⛔ 不能静默）"
    );
    assert_eq!(
        window.get_toast_message().as_str(),
        "量化未改动：强度为 0",
        "强度 0 的回执必须说清原因（⛔ 不能谎称已对齐）"
    );
    assert!(
        !window.get_toast_is_error(),
        "强度 0 的回执是成功态（⛔ 不能用红色失败样式冒充）"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before,
        "强度 0 ⇒ ⛔ 不提交空批次"
    );
    assert_eq!(
        note_starts(&live_project(&port), clip_id),
        vec![100, 340, 580, 820],
        "强度 0 时音符一位不动"
    );
}

/// 判据 ⑤：`humanize-applying` 开着时点「应用量化」⇒ 一次提交都没有、
/// 弹窗不关、toast 不变；门关上后再点 ⇒ 正常成功。
///
/// 这是「第二次点击不可用」在同步回调下的唯一可观测形态：门由宿主守卫置位，
/// `.slint` 侧三条触发路径（点击 / 键盘 / 无障碍动作）全被拦住，宿主侧
/// 重入检查再拦一道 —— 两层里任何一层生效，提交数都是 0。
#[test]
fn applying_flag_blocks_a_second_click() {
    let (window, port, mut plane, clip_id, ids) = assemble_with_notes(&[
        (100, 60, None, 120),
        (340, 61, None, 120),
        (580, 62, None, 120),
        (820, 63, None, 120),
    ]);
    let placement_ulid = first_midi_clip(&live_project(&port)).0;
    select_clip(&window, &placement_ulid);
    select_notes(&window, &ids);
    let commits_before = port.display().commit_count;
    window.invoke_open_quantize();
    assert!(window.get_humanize_open(), "量化入口必须打开对话框");
    assert!(!window.get_humanize_applying(), "夹具前提：门默认是关着的");
    window.set_humanize_applying(true);
    click_by_id(&mut plane, 100, "quantize-apply-button");
    assert!(
        window.get_humanize_open(),
        "门开着时点应用 ⇒ 弹窗必须不关（这次点击没有生效）"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before,
        "门开着时点应用 ⇒ ⛔ 一次提交都没有"
    );
    assert!(
        !window.get_show_floating_toast(),
        "门开着时点应用 ⇒ ⛔ 不能弹任何回执"
    );
    assert_eq!(
        note_starts(&live_project(&port), clip_id),
        vec![100, 340, 580, 820],
        "门开着时点应用 ⇒ 音符一位不动"
    );
    window.set_humanize_applying(false);
    click_by_id(&mut plane, 200, "quantize-apply-button");
    assert!(
        !window.get_humanize_open(),
        "门关上后再点 ⇒ 正常成功、弹窗关闭"
    );
    assert_eq!(
        window.get_toast_message().as_str(),
        "已量化 4 颗音符",
        "门关上后再点 ⇒ 成功回执带颗数"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "门关上后再点 ⇒ 恰好一步撤销（⛔ 不是两步）"
    );
}

/// 判据 ⑥：摇摆 101（非法输入）⇒ 失败写进 error-line，弹窗不关、
/// ⛔ 不提交、⛔ 不弹成功 toast。
#[test]
fn quantize_bad_swing_fails_loudly_on_the_error_line() {
    let (window, port, mut plane, _clip_id, ids) = assemble_with_notes(&[
        (100, 60, None, 120),
        (340, 61, None, 120),
        (580, 62, None, 120),
        (820, 63, None, 120),
    ]);
    let placement_ulid = first_midi_clip(&live_project(&port)).0;
    select_clip(&window, &placement_ulid);
    select_notes(&window, &ids);
    let commits_before = port.display().commit_count;
    window.invoke_open_quantize();
    assert!(window.get_humanize_open(), "量化入口必须打开对话框");
    window.set_quantize_swing("101".into());
    click_by_id(&mut plane, 100, "quantize-apply-button");
    assert!(
        window.get_humanize_open(),
        "失败时弹窗必须不关（用户还能改输入再试）"
    );
    assert_eq!(
        window.get_humanize_error().as_str(),
        "摇摆必须在 0..=100 之间",
        "失败原因必须写进 error-line（可操作的原因）"
    );
    assert!(
        !window.get_show_floating_toast(),
        "失败时 ⛔ 不能弹成功 toast"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before,
        "失败 ⇒ ⛔ 不提交"
    );
}
