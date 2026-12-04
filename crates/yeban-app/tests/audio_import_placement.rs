// T-FIX-2005213：导入音频后的**摆放闭环**与新建轨焦点。
//
// 本判据覆盖工单的三条现场：
//   ① 导入后可以从导入回执一键放到当前音频轨；
//   ② 没有音频轨时，双击素材池条目会新建音频轨并在播放头摆放（而不是“没反应”）；
//   ③ 摆放成功后，同一素材的导入旧提示「尚未摆放到轨道」被就地改成「已摆放」；
//   ④ 新建第二条 MIDI 轨后，`selected-track-index` 跟着新轨走（焦点不留在第一轨）。
//
// 全部走生产同一条 `host::wire_import_audio` / `wire_asset_pool_placement` /
// `wire_track_strip`；WAV 用仓库既有写出器，不手写假字节。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::ScriptedPicker;
use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use yeban_app::file_picker::FilePicker;
use yeban_app::host;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_ui_test_port::port::Permission;

#[path = "common/mod.rs"]
mod common;

const NOW_MS: u64 = 1_760_000_000_000;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-audio-placement-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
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

fn write_wav(dir: &Path) -> PathBuf {
    let path = dir.join("take.wav");
    let samples: Vec<i16> = (0..4800)
        .map(|index| i16::try_from(index % 64).expect("夹具样本") * 100 - 3_000)
        .collect();
    yeban_render::wav::write_plain_wav(
        &path,
        &PcmFormat::integer(1, 48_000, 16),
        &PcmBuffer::Int16(samples),
    )
    .expect("写夹具 WAV");
    path
}

fn assemble() -> (yeban_app::ui::MainWindow, Rc<UndoPort>) {
    let project = yeban_app::host::new_project_archive().project;
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<audio-import-placement>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (live.ui().clone_strong(), port)
}

fn import_wav(ui: &yeban_app::ui::MainWindow, port: &Rc<UndoPort>, path: &Path) {
    let picker = ScriptedPicker::answering_open(path);
    let owned: Rc<ScriptedPicker> = Rc::clone(&picker);
    let picker: Rc<dyn FilePicker> = owned;
    host::wire_import_audio(ui, Rc::clone(port), picker);
    ui.invoke_import_audio();
}

fn imported_clip_id(port: &UndoPort) -> yeban_model::EntityId {
    *port
        .try_project()
        .expect("权威工程")
        .clip_pool
        .keys()
        .next()
        .expect("导入后素材池必须有一条")
}

fn selected_track_index(project: &yeban_model::YebanProjectV1, id: yeban_model::EntityId) -> i32 {
    project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id)
        .position(|track| track.id == id)
        .and_then(|index| i32::try_from(index + 1).ok())
        .expect("新轨必须在展示轨序列里")
}

#[test]
fn double_click_creates_an_audio_track_and_places_the_imported_clip_at_playhead() {
    let scratch = Scratch::new();
    let wav = write_wav(&scratch.dir);
    let (ui, port) = assemble();

    import_wav(&ui, &port, &wav);
    let clip_id = imported_clip_id(&port);
    assert!(
        ui.get_module_status()
            .contains("已加入素材池，尚未摆放到轨道"),
        "导入回执必须仍如实说尚未摆放: {}",
        ui.get_module_status()
    );
    assert!(ui.get_module_audio_placement_available());
    assert_eq!(
        ui.get_module_audio_placement_clip().to_string(),
        clip_id.to_canonical_string()
    );

    // 空工程（只有主总线）⇒ 双击素材池第 0 行：建音频轨 + 在播放头摆放。
    ui.set_playhead_ticks(960);
    ui.invoke_asset_pool_place(0);

    let project = port.try_project().expect("权威工程");
    let audio_track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Audio)
        .expect("双击素材必须新建一条音频轨");
    let placement = audio_track
        .clips
        .values()
        .find(|placement| placement.clip_id == clip_id)
        .expect("音频片段必须落在新建音频轨上");
    assert_eq!(placement.start_tick, 960, "摆放起点必须是播放头");

    // 焦点：新轨成为当前编辑轨（身份与下标都要跟）。
    assert_eq!(
        ui.get_selected_track_id().to_string(),
        audio_track.id.to_canonical_string()
    );
    assert_eq!(
        ui.get_selected_track_index(),
        selected_track_index(&project, audio_track.id)
    );
    assert_eq!(
        ui.get_selected_clip_ulid().to_string(),
        placement.id.to_canonical_string(),
        "当前编辑片段也必须是刚落下的那一个"
    );

    // 同一素材的旧提示必须就地更新，不能再留「尚未摆放」。
    let status = ui.get_module_status().to_string();
    assert!(
        status.contains("已加入素材池，并新建音频轨"),
        "status={status}"
    );
    assert!(!status.contains("尚未摆放到轨道"), "status={status}");
    assert!(
        !ui.get_module_audio_placement_available(),
        "动作按钮必须收起"
    );
}

#[test]
fn receipt_action_places_into_the_current_audio_track_and_clears_the_old_prompt() {
    let scratch = Scratch::new();
    let wav = write_wav(&scratch.dir);
    let (ui, port) = assemble();

    // 先建一条音频轨，再导入：回执动作应放到**这条**当前音频轨。
    ui.invoke_track_create_audio();
    let audio_track_id = ui.get_selected_track_id().to_string();
    import_wav(&ui, &port, &wav);
    let clip_id = imported_clip_id(&port);
    ui.set_playhead_ticks(1920);

    ui.invoke_module_audio_place_current();

    let project = port.try_project().expect("权威工程");
    let placement = project
        .tracks
        .get(&audio_track_id.parse().expect("音频轨身份"))
        .expect("音频轨还在")
        .clips
        .values()
        .find(|placement| placement.clip_id == clip_id)
        .expect("片段必须在当前音频轨上");
    assert_eq!(placement.start_tick, 1920);
    let status = ui.get_module_status().to_string();
    assert!(
        status.contains("已加入素材池，并摆放到音频轨"),
        "status={status}"
    );
    assert!(!status.contains("尚未摆放到轨道"), "status={status}");
}

#[test]
fn the_second_new_midi_track_takes_the_focus() {
    let (ui, port) = assemble();
    ui.invoke_track_create_midi();
    let first = ui.get_selected_track_id().to_string();
    ui.invoke_track_create_midi();
    let second = ui.get_selected_track_id().to_string();
    assert_ne!(first, second, "连续建两条 MIDI 轨必须换当前轨");
    let project = port.try_project().expect("权威工程");
    assert_eq!(
        ui.get_selected_track_index(),
        selected_track_index(&project, second.parse().expect("第二条轨身份")),
        "selected-track-index 必须指向第二条轨"
    );
}
