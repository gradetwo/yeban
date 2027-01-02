//! T-FIX-2021035 / ISS-MYBSB4XB-BC1071：音源管理已安装行「用到当前轨」
//! 绑定含缺失样本的 SFZ 时必须在当刻响亮拒绝并披露缺失件数与文件名，
//! 不得只报成功并称「按播放就有声音」；原音源保持不变。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::host::{SoundCatalogHook, SoundInstalledScanHook, SoundInstalledSnapshot};
use yeban_app::scene::DemoScene;
use yeban_app::sound_library::Catalog;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban_t2021035_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn tiny_wav() -> Vec<u8> {
    let frames = 8_u32;
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&44_100_u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100_u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for index in 0..frames {
        let value = (index as i16 - 4) * 1000;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn snapshot_for(partial_dir: &Path, valid_dir: &Path) -> SoundInstalledSnapshot {
    SoundInstalledSnapshot {
        ids: vec![
            "user:sfz_partial_missing".to_owned(),
            "user:sfz_valid".to_owned(),
        ],
        names: vec!["sfz_partial_missing".to_owned(), "sfz_valid".to_owned()],
        locations: vec![
            partial_dir.display().to_string(),
            valid_dir.display().to_string(),
        ],
        paths: vec![partial_dir.to_path_buf(), valid_dir.to_path_buf()],
        sizes: vec!["1 KiB".to_owned(), "1 KiB".to_owned()],
        scan_failed: vec![false, false],
        deletable: vec![true, true],
        doctor_needed: vec![false, false],
        doctor_result: vec![String::new(), String::new()],
        corrupt_names: Vec::new(),
        quarantine_failed: Vec::new(),
    }
}

fn setup(partial_dir: &Path, valid_dir: &Path) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    yeban_ui_test_port::enable_event_loop_proxy();
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let view_rc = Rc::new(RefCell::new(view.clone()));
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("window");
    host::apply_language(port.ui(), Language::ZhCn);
    port.ui().set_selected_track_index(1);
    let session = UndoSession::open("t2021035", "ui-test", project, 1).expect("session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_sidebar_contents(port.ui(), view_rc);
    let snapshot = snapshot_for(partial_dir, valid_dir);
    let scan_hook: SoundInstalledScanHook =
        std::sync::Arc::new(move |_, _, _| Ok(Some(snapshot.clone())));
    let catalog_hook: SoundCatalogHook = std::sync::Arc::new(|| {
        Ok::<_, yeban_app::sound_library::CatalogError>(Catalog { packs: Vec::new() })
    });
    host::wire_sound_library_dialog_with_installed_scan(
        port.ui(),
        Some(Rc::clone(&undo)),
        scan_hook,
        catalog_hook,
    );
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("init tree");
    open_soundlib(&mut port);
    (port, undo)
}

fn open_soundlib(port: &mut LivePort<MainWindow>) {
    port.ui().invoke_open_sound_library();
    port.window().request_redraw();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        std::thread::sleep(Duration::from_millis(5));
        port.ui().invoke_sound_library_drain_requested();
        yeban_ui_test_port::pump_event_loop();
        let _ = port.refresh_tree(None).expect("tree");
        if !port.ui().get_sound_library_scanning()
            && port.ui().get_sound_installed_ids().row_count() == 2
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sound library timeout scanning={} installed_rows={}",
            port.ui().get_sound_library_scanning(),
            port.ui().get_sound_installed_ids().row_count()
        );
    }
}

fn wait_use_pack_status(port: &mut LivePort<MainWindow>) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        std::thread::sleep(Duration::from_millis(5));
        port.ui().invoke_sound_library_drain_requested();
        yeban_ui_test_port::pump_event_loop();
        let _ = port.refresh_tree(None).expect("tree");
        let status = port.ui().get_sound_library_status().to_string();
        if !status.is_empty() && !status.starts_with("正在把") {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "use-pack callback timeout: {status:?}"
        );
    }
}

fn track_sampler_path(undo: &UndoPort, track_index: usize) -> Option<String> {
    let ids = undo.with_project(|project| {
        project
            .display_track_ids()
            .into_iter()
            .map(|id| id.to_canonical_string())
            .collect::<Vec<_>>()
    });
    let track_id = ids
        .and_then(|ids| ids.get(track_index).cloned())
        .expect("target track id");
    undo.with_project(|project| {
        project
            .tracks
            .get(&track_id.parse().expect("entity id"))
            .and_then(|track| track.sampler.as_ref())
            .map(|sampler| sampler.path.clone())
    })
    .flatten()
}

#[test]
fn missing_sample_installed_pack_is_rejected_loudly_and_valid_pack_still_binds() {
    let partial_dir = temp_dir("partial");
    std::fs::write(partial_dir.join("present_tone.wav"), tiny_wav()).expect("write present wav");
    std::fs::write(
        partial_dir.join("partial_missing.sfz"),
        b"<region> sample=present_tone.wav lokey=60 hikey=60 pitch_keycenter=60\n\
          <region> sample=missing_b.wav lokey=62 hikey=62 pitch_keycenter=62\n",
    )
    .expect("write partial sfz");
    let valid_dir = temp_dir("valid");
    std::fs::write(valid_dir.join("present_tone.wav"), tiny_wav()).expect("write present wav");
    std::fs::write(
        valid_dir.join("valid.sfz"),
        b"<region> sample=present_tone.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write valid sfz");

    let (mut port, undo) = setup(&partial_dir, &valid_dir);
    assert_eq!(track_sampler_path(&undo, 0), None, "fixture starts unbound");

    port.ui()
        .invoke_sound_library_use_pack("user:sfz_partial_missing".into(), true);
    let status = wait_use_pack_status(&mut port);
    assert!(
        port.ui().get_sound_library_status_is_error(),
        "missing-sample bind must be a loud error status: {status:?}"
    );
    assert!(
        status.contains("缺少 1 个引用样本") && status.contains("missing_b.wav"),
        "status must disclose missing count and file name: {status:?}"
    );
    assert!(
        !status.contains("按播放就有声音") && !status.contains("已把"),
        "must not claim success/audible: {status:?}"
    );
    assert_eq!(
        track_sampler_path(&undo, 0),
        None,
        "rejected bind must leave the track sampler unchanged"
    );

    port.ui()
        .invoke_sound_library_use_pack("user:sfz_valid".into(), true);
    let status = wait_use_pack_status(&mut port);
    assert!(
        !port.ui().get_sound_library_status_is_error(),
        "valid pack must still bind successfully: {status:?}"
    );
    assert!(
        status.contains("已把") && status.contains("按播放就有声音"),
        "valid bind success text unexpected: {status:?}"
    );
    let sampler = track_sampler_path(&undo, 0).expect("valid bind must set track sampler");
    assert!(sampler.ends_with("valid.sfz"), "sampler path: {sampler}");

    let _ = std::fs::remove_dir_all(&partial_dir);
    let _ = std::fs::remove_dir_all(&valid_dir);
}
