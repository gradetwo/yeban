//! ⭐⭐ **T-FIX-2005076 的判据：轨道 arm（录音就绪）进模型——可观测、可撤销、可落盘。**
//!
//! ## 它补的是哪一格
//!
//! 修前 `wire_track_arm` 只翻一个 Slint 数组（`track-arms`）：
//! - 界面真正读的红底 R 在 `tracks[i].armed` 上，而那一行**写死 `false`** ⇒ 点了不红；
//! - 没有 `Op`、没有回执、没有撤销步 ⇒ 点了不知道算不算数；
//! - 工程文件里没有这个字段 ⇒ 重开之后无从判断。
//!
//! 修后：`TrackV3::armed`（`Option<bool>`）是唯一事实源，写入只走
//! `Op::SetTrackArmed`，投影到 `tracks[i].armed`，落点解析的**第一优先级**读它。
//!
//! ## 四条判据（对应工单【验收判据】）
//!
//! | 工单 | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | 置位可见 | 点击后模型 `armed == Some(true)`、`tracks[i].armed` 为真、提示条给回执 | 不再"点了没反应" |
//! | 可落盘 | 写容器 ⇒ `open_project_document_file` 重开 ⇒ `armed == Some(true)` | 重开后可判断 |
//! | 可撤销 | `UiAction::Undo` 之后 `armed` 回到 `None` | 一条点击 = 一步撤销 |
//! | 落点①通道 | arm 一条音频轨、**再选中另一条**，录音仍落在 arm 的那条 | ① 通道真的被消费 |
//!
//! ## 无头（工单【开工纪律】）
//!
//! 窗口用 Tier-1 平台；录音走脚本化非静音源（⛔ 不碰声卡）；临时目录 `Drop` 清理。

#![allow(unused)]
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::Model as _;

use yeban_app::bridge::{TrackView, ViewState};
use yeban_app::host;
use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::record_device::InputSourceFactory;
use yeban_app::record_wav::{InputSource, RecordOptions, RecordPlan};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::container::write_project_container;
use yeban_model::samples::filled_project;
use yeban_model::{AssetHash, EntityId, TrackKind, TrackV3, YebanProjectV1};

const NOW: u64 = 1_760_000_000_000;
const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);
const PLAYHEAD_TICK: u64 = 0;
/// 提示条回执的判据标记（修前这里恒为空）。
const ARM_MARKER: &str = "录音就绪";
const DISARM_MARKER: &str = "已取消录音准备";

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-2005076-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn options() -> RecordOptions {
    RecordOptions {
        seconds: 1.0,
        sample_rate: 48_000,
        channels: 2,
        capacity_frames: 8192,
        drain_batch: 512,
        ..RecordOptions::default()
    }
}

/// 夹具：`filled_project()` ＋ 清空摆放 ＋ 预备拍清零（与本目录其他录音判据同口径）。
fn fixture_project() -> YebanProjectV1 {
    let mut project = filled_project();
    project.transport.count_in_bars = 0;
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    project
}

/// 往夹具里加一条**音频**轨（新 ULID ⇒ `BTreeMap` 键序排在既有轨之后）。
fn add_audio_track(project: &mut YebanProjectV1, name: &str) -> EntityId {
    let id = EntityId::new();
    project.tracks.insert(
        id,
        TrackV3 {
            id,
            name: name.to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        },
    );
    id
}

/// 轨道在**编排行**里的下标（`ViewState::tracks` 顺序 = `display_track_ids` 顺序）。
fn row_index(project: &YebanProjectV1, track: EntityId) -> i32 {
    let view = ViewState::from_project(project).expect("夹具投影");
    let index = view
        .tracks
        .iter()
        .position(|row| row.id == track.to_string())
        .expect("目标轨必须在视图里");
    i32::try_from(index).expect("行号")
}

struct ToneSource {
    channels: u16,
    frame: u64,
}

impl InputSource for ToneSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
        for index in 0..frames {
            let value = ((self.frame + index as u64) % 32) as f32 / 64.0;
            for channel in 0..channels {
                out[index * channels + channel] = value;
            }
        }
        self.frame += frames as u64;
        frames
    }

    fn label(&self) -> &'static str {
        "criterion-tone-source"
    }
}

struct ToneFactory;

impl InputSourceFactory for ToneFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        Ok(Box::new(ToneSource {
            channels: options.channels.max(1),
            frame: 0,
        }))
    }

    fn label(&self) -> &'static str {
        "criterion-tone-factory"
    }
}

/// 活窗口 ＋ 活会话（与 `run_gui` 同一条构造入口）。
fn assemble(
    project: YebanProjectV1,
) -> (
    yeban_ui_test_port::render::Tier1Window,
    yeban_app::ui::MainWindow,
    Rc<UndoPort>,
) {
    let tier1 =
        yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
    let view = ViewState::from_project(&project).expect("装配时投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口构造入口");
    tier1.resize(WINDOW).expect("注入布局");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("arm-model", "yeban-app", project, NOW).expect("打开撤销会话"),
    ));
    (tier1, ui, port)
}

/// 把录音控制装到窗口上（`RECORD_CONTROL_FOR_ARM` 由此写入 ⇒ arm 走 `Op` 路径）。
fn wire_record(ui: &yeban_app::ui::MainWindow, port: &Rc<UndoPort>, project: &YebanProjectV1) {
    host::wire_record_at(
        ui,
        Some(Rc::new(RefCell::new(project.clone()))),
        Some(Rc::clone(port)),
        RecordPlan {
            path: std::env::temp_dir().join("yeban-2005076-take.wav"),
            options: options(),
        },
        Rc::new(ToneFactory),
        Rc::new(host::UiRecordOutcome),
        Rc::new(|| PLAYHEAD_TICK),
    );
}

fn record_once(
    ui: &yeban_app::ui::MainWindow,
    port: &Rc<UndoPort>,
    project: &YebanProjectV1,
    path: &std::path::Path,
) {
    let _ = std::fs::remove_file(path);
    host::wire_record_at(
        ui,
        Some(Rc::new(RefCell::new(project.clone()))),
        Some(Rc::clone(port)),
        RecordPlan {
            path: path.to_path_buf(),
            options: options(),
        },
        Rc::new(ToneFactory),
        Rc::new(host::UiRecordOutcome),
        Rc::new(|| PLAYHEAD_TICK),
    );
    ui.invoke_toggle_record();
    assert!(ui.get_recording(), "起录必须成功（工厂能开）");
    std::thread::sleep(Duration::from_millis(80));
    ui.invoke_toggle_record();
    assert!(!ui.get_recording(), "停录之后必须归零");
    let settle_until = std::time::Instant::now() + Duration::from_millis(3000);
    while std::time::Instant::now() < settle_until {
        slint::platform::update_timers_and_animations();
        if port
            .project()
            .tracks
            .values()
            .any(|track| !track.clips.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn row_of(ui: &yeban_app::ui::MainWindow, index: i32) -> yeban_app::ui::TrackData {
    ui.get_tracks()
        .row_data(usize::try_from(index).expect("行号"))
        .expect("行必须存在")
}

// ==================== 判据 ① 置位可见（模型 + 投影 + 回执） ====================

#[test]
fn arming_writes_the_model_projects_the_row_and_reports_back() {
    let mut base = fixture_project();
    let armed_id = add_audio_track(&mut base, "Armed Audio");
    let (_tier1, ui, port) = assemble(base.clone());
    wire_record(&ui, &port, &base);
    host::wire_track_arm(&ui);
    let index = row_index(&base, armed_id);

    // 修前：模型里根本没有 armed 这个字段，行上恒 false，提示条不动。
    assert_eq!(
        port.project().tracks[&armed_id].armed,
        None,
        "前置：新轨未待录"
    );
    assert!(!row_of(&ui, index).armed, "前置：行上未待录");
    assert!(!ui.get_show_floating_toast(), "前置：没有提示条");

    ui.invoke_track_arm_toggle(index);

    let after = port.project();
    assert_eq!(
        after.tracks[&armed_id].armed,
        Some(true),
        "点击 arm 必须写进模型（`Some(true)`）"
    );
    assert!(
        row_of(&ui, index).armed,
        "模型待录必须投影到编排行（R 的红底读的就是这一格）"
    );
    assert!(
        ui.get_track_arms()
            .row_data(usize::try_from(index).expect("行号"))
            .expect("数组必须覆盖全部轨道"),
        "`track-arms` 数组必须与模型同源"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        ui.get_show_floating_toast() && toast.contains(ARM_MARKER),
        "置位必须给回执（实测 toast={toast:?}）"
    );

    // 再点一次：取消 ⇒ 模型归一成 `None`（⛔ 不留 `Some(false)`），行回落，回执换文案。
    ui.invoke_track_arm_toggle(index);
    let disarmed = port.project();
    assert_eq!(
        disarmed.tracks[&armed_id].armed, None,
        "取消待录必须归一到 `None`（缺省即未待录）"
    );
    assert!(!row_of(&ui, index).armed, "取消后行必须回落");
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains(DISARM_MARKER),
        "取消也要给回执（实测 toast={toast:?}）"
    );
}

// ==================== 判据 ② 可落盘（保存 ⇒ 重开保留） ====================

#[test]
fn armed_state_survives_a_save_and_reopen() {
    let mut base = fixture_project();
    let armed_id = add_audio_track(&mut base, "Armed Audio");
    let (_tier1, ui, port) = assemble(base.clone());
    wire_record(&ui, &port, &base);
    host::wire_track_arm(&ui);
    let index = row_index(&base, armed_id);
    ui.invoke_track_arm_toggle(index);
    assert_eq!(
        port.project().tracks[&armed_id].armed,
        Some(true),
        "前置：已置位"
    );

    let scratch = Scratch::new("save");
    let after = port.project();
    let assets: BTreeMap<AssetHash, Vec<u8>> = port.assets().into_iter().collect();
    let container = write_project_container(&after, b"", &assets).expect("写容器");
    let path = scratch.dir.join("armed.yeban");
    std::fs::write(&path, container).expect("落容器");

    let reopened =
        open_project_document_file(&path, &ProjectOpenOptions::default()).expect("重开容器");
    assert_eq!(
        reopened.archive.project.tracks[&armed_id].armed,
        Some(true),
        "重开之后待录状态必须还在（修前这里连字段都没有）"
    );
}

// ==================== 判据 ③ 可撤销 ====================

#[test]
fn arming_is_one_undo_step() {
    let mut base = fixture_project();
    let armed_id = add_audio_track(&mut base, "Armed Audio");
    let (_tier1, ui, port) = assemble(base.clone());
    wire_record(&ui, &port, &base);
    host::wire_track_arm(&ui);
    let index = row_index(&base, armed_id);
    ui.invoke_track_arm_toggle(index);
    assert_eq!(
        port.project().tracks[&armed_id].armed,
        Some(true),
        "前置：已置位"
    );

    let outcome = port.perform(UiAction::Undo);
    assert_eq!(
        port.project().tracks[&armed_id].armed,
        None,
        "撤销一步必须回退待录（{outcome:?}）"
    );
    let outcome = port.perform(UiAction::Undo);
    assert_eq!(
        port.project().tracks[&armed_id].armed,
        None,
        "已回到起点 ⇒ 再撤一次不得变出待录"
    );
}

// ==================== 判据 ④ 落点走①通道（arm 压过选中） ====================

#[test]
fn a_recording_lands_on_the_armed_track_not_the_selected_one() {
    let mut base = fixture_project();
    let armed_id = add_audio_track(&mut base, "Armed Audio");
    let selected_id = base
        .tracks
        .iter()
        .find(|(id, track)| **id != base.master_bus_track_id && track.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .expect("夹具必须有音频轨");
    assert_ne!(armed_id, selected_id, "夹具要求两条不同的音频轨");

    let (_tier1, ui, port) = assemble(base.clone());
    wire_record(&ui, &port, &base);
    host::wire_track_arm(&ui);
    host::wire_track_select(&ui, &port);

    // 先选中**另一条**音频轨（②通道的候选），再 arm 目标轨（①通道）。
    ui.invoke_track_selected(row_index(&base, selected_id));
    ui.invoke_track_arm_toggle(row_index(&base, armed_id));
    assert_eq!(
        port.project().tracks[&armed_id].armed,
        Some(true),
        "前置：目标轨已待录"
    );

    let scratch = Scratch::new("landing");
    let path = scratch.dir.join("take.wav");
    record_once(&ui, &port, &base, &path);

    let after = port.project();
    let before_ids: std::collections::BTreeSet<EntityId> = base.clip_pool.keys().copied().collect();
    let new_ids: Vec<EntityId> = after
        .clip_pool
        .keys()
        .copied()
        .filter(|id| !before_ids.contains(id))
        .collect();
    assert_eq!(new_ids.len(), 1, "一次停录必须恰好新增一条 clip");
    let placed_on: Vec<EntityId> = after
        .tracks
        .iter()
        .flat_map(|(track_id, track)| {
            track
                .clips
                .values()
                .filter(|placement| placement.clip_id == new_ids[0])
                .map(move |_| *track_id)
        })
        .collect();
    assert_eq!(placed_on.len(), 1, "新 clip 必须恰好有一条摆放");
    assert_ne!(selected_id, armed_id, "两条轨必须不同");
    assert_eq!(
        placed_on[0], armed_id,
        "① 通道必须压过②（选中轨）：录音要落在 arm 的那条，而不是刚选中的那条"
    );
}

// ==================== 判据 ⑤ 非音频轨 Arm 响亮拒绝（T-FIX-2012140） ====================
//
// 审计 T-AUDIT-20261206-234 观察三：修前 `toggle_track_arm` 对非音频轨直接
// `return`，用户点了 MIDI/Aux 轨的 Arm 却得不到任何可见反馈。
//
// 修后：非音频轨给可见回执（`report_rejected_with_reason`），不改 armed 状态，
// 不提交 `SetTrackArmed`（撤销步不前进）；混音条路径乐观翻转的行格翻回模型值。
//
// 夹具 `filled_project()` 自带一条 MIDI 轨（lead）、一条音频轨（bass）、一条
// AuxReturn 轨。主总线不在 `display_track_ids()` 里（project.rs:3523），行号
// 永远指不到它 ⇒ 不在本判据的行覆盖内；种类门 `kind != Audio` 本身覆盖它。

/// 拒绝回执的判据标记（`report_rejected_with_reason` 的 reason 原样透传）。
const REJECT_MARKER: &str = "仅音频轨支持录音准备";

fn track_id_of_kind(project: &YebanProjectV1, kind: TrackKind) -> EntityId {
    project
        .tracks
        .values()
        .find(|track| track.kind == kind)
        .map(|track| track.id)
        .unwrap_or_else(|| panic!("夹具必须有一条 {kind:?} 轨"))
}

#[test]
fn arming_a_non_audio_track_is_rejected_loudly_and_changes_nothing() {
    let base = fixture_project();
    let midi_id = track_id_of_kind(&base, TrackKind::Midi);
    let aux_id = track_id_of_kind(&base, TrackKind::AuxReturn);
    let audio_id = track_id_of_kind(&base, TrackKind::Audio);
    let (_tier1, ui, port) = assemble(base.clone());
    wire_record(&ui, &port, &base);
    host::wire_track_arm(&ui);
    let midi_index = row_index(&base, midi_id);
    let aux_index = row_index(&base, aux_id);
    let audio_index = row_index(&base, audio_id);

    assert_eq!(
        port.project().tracks[&midi_id].armed,
        None,
        "前置：MIDI 轨未待录"
    );
    assert_eq!(
        port.project().tracks[&aux_id].armed,
        None,
        "前置：Aux 轨未待录"
    );
    assert_eq!(port.display().undoable, 0, "前置：无撤销步");
    assert!(!ui.get_show_floating_toast(), "前置：没有提示条");

    // —— 编排行路径：MIDI 轨点 Arm ⇒ 拒绝有回执、模型与行都不变、无撤销步 ——
    ui.invoke_track_arm_toggle(midi_index);
    assert_eq!(
        port.project().tracks[&midi_id].armed,
        None,
        "MIDI 轨点 Arm 不得写模型"
    );
    assert!(!row_of(&ui, midi_index).armed, "MIDI 轨行上不得翻红");
    assert_eq!(
        port.display().undoable,
        0,
        "拒绝不得产生撤销步（没有提交 `SetTrackArmed`）"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        ui.get_show_floating_toast() && toast.contains(REJECT_MARKER),
        "拒绝必须给可见回执（实测 toast={toast:?}）"
    );

    // —— Aux 轨同样拒绝 ——
    ui.invoke_track_arm_toggle(aux_index);
    assert_eq!(
        port.project().tracks[&aux_id].armed,
        None,
        "Aux 轨点 Arm 不得写模型"
    );
    assert!(!row_of(&ui, aux_index).armed, "Aux 轨行上不得翻红");
    assert_eq!(port.display().undoable, 0, "Aux 拒绝也不得产生撤销步");
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains(REJECT_MARKER),
        "Aux 拒绝也要给可见回执（实测 toast={toast:?}）"
    );

    // —— 混音条路径：先乐观翻转行、再进 `toggle_track_arm` ⇒ 行必须被翻回去 ——
    // （没有翻回代码时这一段就失败：行会停在 armed=true 的假态。）
    ui.invoke_track_toggle_arm(midi_index + 1);
    assert!(
        !row_of(&ui, midi_index).armed,
        "混音条点 MIDI 轨 Arm 后行必须翻回未待录（不得留假态）"
    );
    assert_eq!(
        port.project().tracks[&midi_id].armed,
        None,
        "混音条路径同样不得写模型"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains(REJECT_MARKER),
        "混音条路径的拒绝也要给可见回执（实测 toast={toast:?}）"
    );

    // —— 对照组：音频轨仍可切换 ——
    ui.invoke_track_arm_toggle(audio_index);
    assert_eq!(
        port.project().tracks[&audio_id].armed,
        Some(true),
        "音频轨点 Arm 仍须写进模型"
    );
    assert!(row_of(&ui, audio_index).armed, "音频轨行上须翻红");
    assert_eq!(port.display().undoable, 1, "音频轨切换仍是一步撤销");
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains(ARM_MARKER),
        "音频轨切换仍须给置位回执（实测 toast={toast:?}）"
    );
}
