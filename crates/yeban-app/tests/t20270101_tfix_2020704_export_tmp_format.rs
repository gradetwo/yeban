//! T-FIX-2020704：ISS-MYACM2TE-CFBB18（导出强杀残留 .yeban.tmp 清理/披露）
//! + ISS-MY6ID5JH-00502C（导出 pending 期间格式切换口径一致）。
//!
//! 判据：
//! 1. 同目标/同目录清扫只删自家命名模式的残留普通文件，不碰用户文件/目录；
//!    删除失败必须回执 stale_temp_failed 并在 UI 警告行里带路径+字节数；
//! 2. 下次同路径导出/启动清扫真的清掉残留，成功导出回执 stale_temp_removed=1 且告警披露；
//! 3. 导出在途时格式控件锁定（点击不改格式）并显示锁定原因；结束后解锁，en/zh 均本地化。

use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::export_wav::{
    stale_export_temp_receipt_fields, stale_export_temp_warning_lines, sweep_stale_export_temps,
    sweep_stale_export_temps_in_dir,
};
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<MainWindow>;

/// 同进程内 LivePort 的 EventLoopProxy 是进程级 OnceCell；判据串行并最先启用代理。
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_and_enable_proxy() -> std::sync::MutexGuard<'static, ()> {
    let guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    yeban_ui_test_port::enable_event_loop_proxy();
    guard
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020704-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn pump_for(d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn node_value(port: &mut Port, id: &str) -> String {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

fn has_node(port: &mut Port, id: &str) -> bool {
    port.window().request_redraw();
    port.refresh_tree(None)
        .expect("tree")
        .iter()
        .any(|node| node.id == id)
}

fn click_id(port: &mut Port, id: &str) {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("missing node {id}"));
    let b = node.bounds.unwrap_or_else(|| panic!("no bounds for {id}"));
    let pos = LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    );
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
}

fn run_sweep_checks() {
    let dir = scratch_dir("sweep");
    let target = dir.join("out.wav");
    let own = [
        dir.join("out.wav.yeban.tmp-123-456-7"),
        dir.join(".out.wav.yeban-lossy-tmp-123-456"),
        dir.join(".out.wav.yeban-bw64-tmp-1-2"),
    ];
    for path in &own {
        std::fs::write(path, b"stale").unwrap();
    }
    // 防误删对照组：非自家命名 / 别的目标 / 用户文件 / 同名目录。
    let decoys = [
        dir.join("out.wav.yeban.tmp-notours"),
        dir.join("out.wav.yeban.tmp-1-2"),
        dir.join("other.wav.yeban.tmp-1-2-3"),
        dir.join("user-backup.wav"),
    ];
    for path in &decoys {
        std::fs::write(path, b"keep").unwrap();
    }
    let decoy_dir = dir.join("out.wav.yeban.tmp-9-9-9");
    std::fs::create_dir_all(&decoy_dir).unwrap();

    let sweep = sweep_stale_export_temps(&target);
    assert_eq!(sweep.removed.len(), 3, "sweep={sweep:?}");
    assert!(sweep.failed.is_empty());
    for path in &own {
        assert!(
            !path.exists(),
            "own stale temp must be removed: {}",
            path.display()
        );
    }
    for path in &decoys {
        assert!(path.exists(), "decoy must be kept: {}", path.display());
    }
    assert!(decoy_dir.is_dir(), "directory must never be swept");

    let fields = stale_export_temp_receipt_fields(&sweep);
    assert!(fields.iter().any(|f| f == "stale_temp_removed=3"));
    let zh = stale_export_temp_warning_lines(&sweep, Language::ZhCn).join(" ");
    assert!(zh.contains("已清理上次导出残留的临时文件 3 个"), "zh={zh}");
    let en = stale_export_temp_warning_lines(&sweep, Language::EnUs).join(" ");
    assert!(en.contains("Cleaned 3 stale temporary file"), "en={en}");

    // 目录级启动清扫：多目标自家残留一并清掉，用户文件仍保留。
    std::fs::write(dir.join("mix.wav.yeban.tmp-2-3-4"), b"x").unwrap();
    std::fs::write(dir.join("out.wav.yeban.tmp-2-3-4"), b"x").unwrap();
    let dir_sweep = sweep_stale_export_temps_in_dir(&dir);
    assert_eq!(dir_sweep.removed.len(), 3, "dir_sweep={dir_sweep:?}");
    assert!(dir.join("user-backup.wav").exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = dir.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        let blocked = locked.join("blocked.wav.yeban.tmp-5-6-7");
        std::fs::write(&blocked, vec![0u8; 64]).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let failed_sweep = sweep_stale_export_temps(&locked.join("blocked.wav"));
        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755));
        if failed_sweep.failed.is_empty() {
            // 以 root 跑时写权限位不生效；跳过删除失败分支的严格断言。
            assert!(failed_sweep.removed.len() <= 1);
        } else {
            assert_eq!(failed_sweep.failed.len(), 1);
            assert_eq!(failed_sweep.failed[0].bytes, 64);
            assert_eq!(failed_sweep.failed[0].path, blocked);
            let fields = stale_export_temp_receipt_fields(&failed_sweep);
            assert!(
                fields
                    .iter()
                    .any(|f| f.starts_with("stale_temp_failed=\"") && f.contains("64 bytes")),
                "fields={fields:?}"
            );
            let zh = stale_export_temp_warning_lines(&failed_sweep, Language::ZhCn).join(" ");
            assert!(
                zh.contains(&blocked.display().to_string()) && zh.contains("64 字节"),
                "failure disclosure must name path and bytes: {zh}"
            );
            let en = stale_export_temp_warning_lines(&failed_sweep, Language::EnUs).join(" ");
            assert!(
                en.contains("Could not remove stale export temporary file"),
                "en={en}"
            );
        }
        let _ = std::fs::remove_dir_all(&locked);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

struct ExportHarness {
    port: Port,
    _undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot_export() -> ExportHarness {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1920, 1080), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open("t20270101_tfix_2020704", "ui-test", project, 1).expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(yeban_model::samples::filled_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    pump_for(Duration::from_millis(60));
    ExportHarness {
        port,
        _undo: undo,
        _midi: midi,
    }
}

fn wait_export_done(h: &mut ExportHarness, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        let status = h.port.ui().get_module_status();
        if !host::wav_export_in_flight() && status.contains("outcome=") && !status.is_empty() {
            pump_for(Duration::from_millis(40));
            return status.to_string();
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting export; status={} exporting={}",
                status,
                host::wav_export_in_flight()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn same_path_export_cleans_stale_temp_and_discloses_in_receipt_and_warning(h: &mut ExportHarness) {
    assert!(host::apply_language(h.port.ui(), Language::ZhCn));
    let dir = scratch_dir("export");
    let target = dir.join("out.wav");
    let stale = dir.join("out.wav.yeban.tmp-999-888-7");
    std::fs::write(&stale, b"leftover-from-killed-export").unwrap();
    let user_file = dir.join("user-notes.txt");
    std::fs::write(&user_file, b"keep").unwrap();
    {
        let ui = h.port.ui();
        ui.set_module_status("".into());
        ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
        ui.set_export_wav_path_auto(false);
        ui.set_export_wav_format("wav".into());
        ui.set_export_wav_sample_rate("auto".into());
        ui.set_export_wav_bit_depth("32f".into());
        ui.set_export_wav_channels("2".into());
        ui.set_export_wav_seconds("0.2".into());
        ui.set_export_wav_seconds_auto(false);
        ui.set_export_wav_limiter(false);
        ui.invoke_export_wav();
    }
    let status = wait_export_done(&mut *h, Duration::from_secs(60));
    assert!(status.contains("outcome=ok"), "status={status}");
    assert!(
        !stale.exists(),
        "stale temp must be cleaned before/with next same-path export"
    );
    assert!(target.exists(), "real export output must exist");
    assert!(user_file.exists(), "unrelated user file must stay");
    assert!(
        status.contains("stale_temp_removed=1"),
        "receipt must record stale cleanup: {status}"
    );
    let warning = h.port.ui().get_module_clipping_warning().to_string();
    assert!(
        warning.contains("已清理上次导出残留的临时文件 1 个"),
        "ui warning must disclose stale cleanup: {warning}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn format_is_locked_with_disclosure_while_exporting_and_unlocks_after(h: &mut ExportHarness) {
    let port: &mut Port = &mut h.port;
    assert!(host::apply_language(port.ui(), Language::ZhCn));
    port.ui().set_export_wav_open(true);
    port.ui().set_export_wav_format("wav".into());
    port.ui().set_export_wav_exporting(true);
    pump_for(Duration::from_millis(30));

    assert!(has_node(port, "export-wav-format-lock-disclosure"));
    let hint = node_value(port, "export-wav-format-lock-disclosure");
    assert!(
        hint.contains("导出进行中：格式已锁定为 WAV"),
        "zh hint={hint}"
    );

    // 在途期间点格式按钮不得改格式/位深。
    click_id(port, "export-wav-format-flac");
    assert_eq!(
        port.ui().get_export_wav_format(),
        "wav",
        "format must stay locked during export"
    );
    click_id(port, "export-wav-format-mp3");
    assert_eq!(port.ui().get_export_wav_format(), "wav");
    assert_ne!(port.ui().get_export_wav_bit_depth(), "");

    // 英文 locale 下披露也必须是英文（不残留中文）。
    assert!(host::apply_language(port.ui(), Language::EnUs));
    pump_for(Duration::from_millis(30));
    let en_hint = node_value(port, "export-wav-format-lock-disclosure");
    assert!(
        en_hint.contains("Exporting: format is locked to WAV"),
        "en hint={en_hint}"
    );
    assert!(
        !en_hint
            .chars()
            .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}')),
        "en hint has Han: {en_hint}"
    );

    // 导出结束后解锁：提示消失，格式按钮恢复可点。
    port.ui().set_export_wav_exporting(false);
    pump_for(Duration::from_millis(30));
    assert!(!has_node(port, "export-wav-format-lock-disclosure"));
    click_id(port, "export-wav-format-flac");
    assert_eq!(
        port.ui().get_export_wav_format(),
        "flac",
        "format must unlock after export settles"
    );
}

fn startup_sweep_cleans_dir_and_reports_notice(port: &mut Port) {
    let port = &mut *port;
    assert!(host::apply_language(port.ui(), Language::ZhCn));
    let dir = scratch_dir("startup");
    let stale = dir.join("out.wav.yeban.tmp-11-22-33");
    std::fs::write(&stale, b"old").unwrap();
    let user = dir.join("keep.txt");
    std::fs::write(&user, b"keep").unwrap();
    host::spawn_startup_stale_export_temp_sweep(port.ui(), dir.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        pump_for(Duration::from_millis(20));
        if !stale.exists() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup sweep did not remove stale temp"
        );
    }
    assert!(user.exists());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        pump_for(Duration::from_millis(20));
        let status = port.ui().get_module_status().to_string();
        if status.contains("已清理上次导出残留的临时文件 1 个") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup sweep notice missing; status={status}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_tmp_cleanup_and_format_lock_regression() {
    let _guard = lock_and_enable_proxy();
    run_sweep_checks();
    let mut h = boot_export();
    format_is_locked_with_disclosure_while_exporting_and_unlocks_after(&mut h);
    startup_sweep_cleans_dir_and_reports_notice(&mut h.port);
    same_path_export_cleans_stale_temp_and_discloses_in_receipt_and_warning(&mut h);
}
