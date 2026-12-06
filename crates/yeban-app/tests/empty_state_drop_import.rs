//! T-FIX-2005342 / T-FIX-2005993：空态拖放导入的行为判据。
//!
//! 1. 纯函数分派：`drop_import_kind` 区分 WAV / MIDI / 不支持类型；
//! 2. 活窗口空态：`arrangement-empty-drop-zone` 在空工程的活控件树中可见且具正尺寸，
//!    `wire_drop_import` 面对空载荷响亮报错，`drop_import_path` 面对不支持类型响亮报错且不改工程；
//! 3. 真实导入：`drop_import_path` 拖入真实 WAV 与 `.mid` 文件后，工程产生音频/MIDI 片段并给出成功回执。

use std::path::Path;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, DropImportKind, drop_import_kind};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::samples::{default_project, filled_project};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::{Permission, UiTestPort as _};
use yeban_ui_test_port::render::LivePort;

fn build_empty_ui() -> (LivePort<yeban_app::ui::MainWindow>, Rc<UndoPort>) {
    let project = default_project();
    let view = ViewState::from_project(&project).expect("空工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1280, 720), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 空工程窗口");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<empty-drop-import>",
            "yeban-app",
            project,
            1_700_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    ));
    (port, undo)
}

fn minimal_wav_bytes() -> Vec<u8> {
    let sample_rate: u32 = 44_100;
    let num_samples: u32 = 441;
    let data_bytes = num_samples * 2;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_samples {
        let sample: i16 = if i % 2 == 0 { 1200 } else { -1200 };
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

fn minimal_midi_bytes() -> Vec<u8> {
    // Format 0, 1 track, 480 PPQ; single C4 note (delta=0 NoteOn, delta=480 NoteOff, EndOfTrack).
    let track_data: [u8; 15] = [
        0x00, 0x90, 0x3C, 0x64, // delta 0, Note On ch0 pitch 60 vel 100
        0x83, 0x60, 0x80, 0x3C, 0x00, // delta 480 (0x83 0x60), Note Off ch0 pitch 60
        0x00, 0xFF, 0x2F, 0x00, // End of track
        0x00, 0x00,
    ];
    let payload = &track_data[..13];
    let mut midi = Vec::with_capacity(14 + 8 + payload.len());
    midi.extend_from_slice(b"MThd");
    midi.extend_from_slice(&6u32.to_be_bytes());
    midi.extend_from_slice(&0u16.to_be_bytes()); // format 0
    midi.extend_from_slice(&1u16.to_be_bytes()); // 1 track
    midi.extend_from_slice(&480u16.to_be_bytes()); // 480 ppq
    midi.extend_from_slice(b"MTrk");
    midi.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    midi.extend_from_slice(payload);
    midi
}

#[test]
fn classifies_supported_and_unsupported_files() {
    assert_eq!(
        drop_import_kind(Path::new("loop.wav")),
        DropImportKind::Audio
    );
    assert_eq!(
        drop_import_kind(Path::new("LOOP.WAV")),
        DropImportKind::Audio
    );
    assert_eq!(
        drop_import_kind(Path::new("song.mid")),
        DropImportKind::Midi
    );
    assert_eq!(
        drop_import_kind(Path::new("song.MIDI")),
        DropImportKind::Midi
    );
    assert_eq!(
        drop_import_kind(Path::new("notes.txt")),
        DropImportKind::Unsupported
    );
    assert_eq!(
        drop_import_kind(Path::new("no-extension")),
        DropImportKind::Unsupported
    );
}

#[test]
fn empty_state_renders_drop_zone_and_rejects_empty_or_unsupported_drop() {
    let (mut port, undo) = build_empty_ui();
    port.window().capture().expect("空工程渲染一帧");
    port.refresh_tree(None).expect("抓取空工程控件树");

    let drop_zone = port
        .tree()
        .find_by_id("arrangement-empty-drop-zone")
        .and_then(|node| node.bounds)
        .expect("空工程编排区必须暴露 arrangement-empty-drop-zone 且具有几何边界");
    assert!(
        drop_zone.width > 0 && drop_zone.height > 0,
        "空态拖放区尺寸必须为正，实得 {:?}",
        drop_zone
    );

    host::wire_drop_import(port.ui(), &undo);
    port.ui().invoke_drop_files(Default::default());
    assert!(
        port.ui().get_toast_is_error(),
        "空拖放载荷必须标记为错误回执"
    );
    let empty_msg = port.ui().get_toast_message().to_string();
    assert!(
        empty_msg.contains("拖入内容里没有可导入的文件路径"),
        "空拖放载荷必须响亮报错，实得 {empty_msg:?}"
    );

    let tracks_before = undo.try_project().expect("工程可读").tracks.len();
    host::drop_import_path(port.ui(), &undo, Path::new("notes.txt"));
    assert!(
        port.ui().get_toast_is_error(),
        "不支持的文件类型必须标记为错误回执"
    );
    let unsupported_msg = port.ui().get_toast_message().to_string();
    assert!(
        unsupported_msg.contains("不支持拖入的文件类型"),
        "不支持类型必须给出清晰原因，实得 {unsupported_msg:?}"
    );
    assert_eq!(
        undo.try_project().expect("工程可读").tracks.len(),
        tracks_before,
        "不支持类型不得修改工程轨道"
    );
}

#[test]
fn drop_import_path_creates_clips_for_wav_and_midi_files() {
    let (port, undo) = build_empty_ui();
    port.window().capture().expect("渲染一帧");

    let dir = std::env::temp_dir().join(format!("yeban-drop-import-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let wav_path = dir.join("sample.wav");
    let midi_path = dir.join("melody.mid");
    std::fs::write(&wav_path, minimal_wav_bytes()).expect("写入临时 WAV");
    std::fs::write(&midi_path, minimal_midi_bytes()).expect("写入临时 MIDI");

    host::drop_import_path(port.ui(), &undo, &wav_path);
    assert!(
        !port.ui().get_toast_is_error(),
        "WAV 拖入导入必须成功，实得 {:?}",
        port.ui().get_toast_message()
    );
    assert!(
        port.ui()
            .get_toast_message()
            .to_string()
            .contains("已从拖入音频创建片段"),
        "WAV 拖入后必须给出成功回执，实得 {:?}",
        port.ui().get_toast_message()
    );
    let after_wav = undo.try_project().expect("工程可读");
    let audio_clips = after_wav
        .clip_pool
        .values()
        .filter(|c| matches!(c.content, ClipContent::Audio { .. }))
        .count();
    assert!(
        audio_clips >= 1,
        "WAV 拖入后工程必须包含至少一条音频片段，实得 {audio_clips}"
    );

    // MIDI 拖入需要工程里有 MIDI 目标轨；在样例工程上验证导入新增音符与成功回执。
    let midi_project = filled_project();
    let midi_notes_before: usize = midi_project
        .clip_pool
        .values()
        .map(|c| match &c.content {
            ClipContent::Midi { notes } => notes.len(),
            _ => 0,
        })
        .sum();
    let midi_undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<midi-drop-import>",
            "yeban-app",
            midi_project,
            1_700_000_000_000,
        )
        .expect("MIDI 撤销会话必须能打开"),
    ));
    host::drop_import_path(port.ui(), &midi_undo, &midi_path);
    assert!(
        !port.ui().get_toast_is_error(),
        "MIDI 拖入导入必须成功，实得 {:?}",
        port.ui().get_toast_message()
    );
    assert!(
        port.ui()
            .get_toast_message()
            .to_string()
            .contains("已从拖入 MIDI 创建片段"),
        "MIDI 拖入后必须给出成功回执，实得 {:?}",
        port.ui().get_toast_message()
    );
    let after_midi = midi_undo.try_project().expect("工程可读");
    let midi_notes_after: usize = after_midi
        .clip_pool
        .values()
        .map(|c| match &c.content {
            ClipContent::Midi { notes } => notes.len(),
            _ => 0,
        })
        .sum();
    assert!(
        midi_notes_after > midi_notes_before,
        "MIDI 拖入后工程音符数必须增加（{midi_notes_before} -> {midi_notes_after}）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
