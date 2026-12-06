//! T-FIX-739：旁挂恢复文件的检测/提示/清理两路判据。
//!
//! ⭐ T-FIX-2003155：20 s `.recover` 写盘器已退役，本文件只钉**旧版旁挂的只读
//! 检测/提示/清理**（`detect` / `startup_notice` / `discard`）；夹具改用
//! `save::save_archive_file` 直接写旧版旁挂文件（原 `write_snapshot` 已删除）。
//! 唯一的写盘器是 60 s 草稿定时器（见 `autosave_recovery_guard.rs` 的统一判据）。
//!
//! | 路 | 断言 |
//! | - | ---- |
//! | 有恢复文件 | `detect` = Available；`startup_notice` 点名 sidecar 与 `--open` 恢复入口 |
//! | 无恢复文件 | `detect` = None；`startup_notice` = None（不误报） |
//! | 正常保存/退出 | 宿主保存成功调 `discard` 删旁挂、调 `autosave::note_saved` 删草稿 |
//! | 坏文件 | 非 ZIP 头 ⇒ `Invalid`，提示里响亮说"无法读取"，⛔ 不冒充可恢复 |

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
#[cfg(unix)]
use std::time::Duration;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::recovery::{RecoveryState, detect, discard, sidecar_path, startup_notice};
use yeban_app::scene::DemoScene;
use yeban_model::EntityId;
use yeban_model::samples::filled_project;

/// 写一份旧版 `.recover` 旁挂文件（T-FIX-2003155：原 `write_snapshot` 已随 20 s
/// 写盘器退役）。`recovery::detect` 只按「存在 ＋ 非空 ＋ ZIP 头」三条判定，
/// 因此夹具按同一形态写最小字节；本文件钉的是检测/提示/清理，不打开文件内容。
fn write_legacy_sidecar(target: &std::path::Path) -> PathBuf {
    let sidecar = sidecar_path(target);
    std::fs::write(&sidecar, b"PK\x03\x04yeban-legacy-sidecar-fixture").expect("写旧版旁挂");
    sidecar
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-739-{tag}-{}-{}",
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

#[test]
fn a_recovery_sidecar_is_detected_and_offers_an_entry() {
    let scratch = Scratch::new("available");
    let target = scratch.dir.join("song.yeban");

    // 旧版旁挂文件：与真实自动保存同一条原子写入口（save::save_archive_file）。
    let sidecar = write_legacy_sidecar(&target);
    assert_eq!(sidecar, sidecar_path(&target));
    assert!(sidecar.exists());
    assert!(
        !target.exists(),
        "夹具前提：主文件还没被正常保存过（不然 mtime 规则会判旁挂失效）"
    );

    assert_eq!(
        detect(&target),
        RecoveryState::Available {
            sidecar: sidecar.clone()
        }
    );
    let notice = startup_notice(&target).expect("有恢复文件必须提示");
    assert!(notice.contains(&sidecar.display().to_string()), "{notice}");
    assert!(notice.contains("--open"), "必须给恢复入口: {notice}");
    assert!(
        notice.contains("原文件"),
        "必须说明原文件未被覆盖: {notice}"
    );
}

#[test]
fn no_sidecar_means_no_prompt() {
    let scratch = Scratch::new("missing");
    let target = scratch.dir.join("song.yeban");
    assert_eq!(detect(&target), RecoveryState::None);
    assert_eq!(startup_notice(&target), None);
}

#[test]
fn a_normal_save_invalidates_the_sidecar() {
    let scratch = Scratch::new("saved");
    let target = scratch.dir.join("song.yeban");
    write_legacy_sidecar(&target);
    assert!(startup_notice(&target).is_some());

    // host::wire_save_with_engine 在 SaveOutcome::Saved 分支调的就是这一条
    // （T-FIX-2003155：`note_saved` 已随写盘器退役，保存成功直接调 `discard`）。
    discard(&target).expect("正常保存后的旁挂清理必须成功");

    assert_eq!(detect(&target), RecoveryState::None);
    assert_eq!(startup_notice(&target), None, "正常保存后不得再提示恢复");
    assert!(!sidecar_path(&target).exists());
}

/// 主文件已更新 ⇒ 旁挂文件已过期；删除失败时必须报告“过期且清理失败”，
/// 不能静默返回 None，更不能在下次启动把它当成可恢复副本。
#[cfg(unix)]
#[test]
fn stale_sidecar_cleanup_failure_is_reported_as_stale_not_recoverable() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("stale-cleanup");
    let target = scratch.dir.join("song.yeban");
    let sidecar = write_legacy_sidecar(&target);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&target, b"newer-main").expect("写主文件");

    let original = std::fs::metadata(&scratch.dir)
        .expect("目录元信息")
        .permissions();
    let mut readonly = original.clone();
    readonly.set_mode(0o555);
    std::fs::set_permissions(&scratch.dir, readonly).expect("目录只读");

    let notice = startup_notice(&target);
    let state = detect(&target);

    std::fs::set_permissions(&scratch.dir, original).expect("恢复目录权限");
    let notice = notice.unwrap_or_default();
    assert!(
        sidecar.exists(),
        "目录不可写时清理必须失败并保留旁挂；实际已被删除，夹具失败"
    );
    assert!(
        notice.contains("过期"),
        "过期旁挂清理失败必须用人话报告，不能返回空提示: {notice:?}"
    );
    assert!(
        notice.contains("清理失败"),
        "提示必须说明删除失败: {notice:?}"
    );
    assert!(
        !notice.contains("--open"),
        "过期旁挂不得给恢复入口: {notice:?}"
    );
    assert!(
        !matches!(state, RecoveryState::Available { .. }),
        "过期旁挂绝不能判成可恢复: {state:?}"
    );
}

/// `discard` 失败必须返回 Err，让调用点有机会进 UI；不能像旧实现那样返回 ()。
#[cfg(unix)]
#[test]
fn failed_discard_returns_err_and_preserves_the_sidecar() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("discard-fail");
    let target = scratch.dir.join("song.yeban");
    let sidecar = write_legacy_sidecar(&target);
    let original = std::fs::metadata(&scratch.dir)
        .expect("目录元信息")
        .permissions();
    let mut readonly = original.clone();
    readonly.set_mode(0o555);
    std::fs::set_permissions(&scratch.dir, readonly).expect("目录只读");

    let result = discard(&target);
    std::fs::set_permissions(&scratch.dir, original).expect("恢复目录权限");

    assert!(sidecar.exists(), "删除失败时现场必须保留");
    let message = result.expect_err("删除失败必须返回 Err，不能吞成 ()");
    assert!(message.contains("无法删除恢复副本"), "{message}");
}

#[test]
fn a_corrupt_sidecar_is_reported_loudly_not_as_recoverable() {
    let scratch = Scratch::new("corrupt");
    let target = scratch.dir.join("song.yeban");
    std::fs::write(sidecar_path(&target), b"not a zip").expect("写坏文件");

    match detect(&target) {
        RecoveryState::Invalid { reason, .. } => {
            assert!(reason.contains("ZIP"), "原因必须点名不是容器: {reason}");
        }
        other => panic!("坏恢复文件必须判 Invalid，不得当真: {other:?}"),
    }
    let notice = startup_notice(&target).expect("坏文件也要响亮提示");
    assert!(notice.contains("无法读取"), "{notice}");
    assert!(
        !notice.contains("--open"),
        "坏文件不得给误导性的恢复入口: {notice}"
    );
}

/// 真实保存路径 + 旁挂无法删除（这里用同名目录模拟）⇒ 保存仍成功，但宿主必须
/// 把清理失败写进可见的模块回执行，不能只留 stderr。
#[test]
fn a_real_save_with_unremovable_sidecar_reports_visible_notice() {
    let scratch = Scratch::new("host-save-cleanup-fail");
    let target = scratch.dir.join("song.yeban");
    let project = filled_project();
    // 同名目录让 `remove_file(&sidecar)` 返回 IsADirectory；主文件保存不受影响。
    std::fs::create_dir(sidecar_path(&target)).expect("旁挂同名目录");

    let shared = Rc::new(RefCell::new(project));
    let view = ViewState::from_project(&shared.borrow()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = yeban_ui_test_port::render::LivePort::new(
        yeban_ui_test_port::Size::new(1440, 900),
        yeban_ui_test_port::port::Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    host::wire_save_with_engine(
        ui,
        host::SaveStatus {
            target: Some(target.clone()),
            project: Rc::clone(&shared),
        },
        None,
        Rc::new(yeban_app::file_picker::NoPicker),
        None,
        None,
    );

    ui.invoke_save_project();
    assert!(target.exists(), "主文件必须照常保存成功");
    assert!(
        ui.get_save_status().contains("已保存"),
        "保存回执必须仍是成功: {:?}",
        ui.get_save_status()
    );
    let notice = ui.get_module_status_text().to_string();
    assert!(
        notice.contains("工程已保存，但"),
        "清理失败必须进可见模块回执行: {notice:?}"
    );
    assert!(
        notice.contains("恢复副本"),
        "可见回执必须点名恢复副本: {notice:?}"
    );
    assert!(sidecar_path(&target).is_dir(), "夹具现场必须保留");
}

/// 正常保存的**接线**级判据：宿主保存成功后必须让旁挂文件失效，不只是 API 自觉。
#[test]
fn a_real_save_removes_the_sidecar_through_the_host_wiring() {
    let scratch = Scratch::new("host-save");
    let target = scratch.dir.join("song.yeban");
    let project = filled_project();
    write_legacy_sidecar(&target);
    assert!(startup_notice(&target).is_some(), "夹具前提：旁挂可用");

    let shared = Rc::new(RefCell::new(project));
    let view = ViewState::from_project(&shared.borrow()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = yeban_ui_test_port::render::LivePort::new(
        yeban_ui_test_port::Size::new(1440, 900),
        yeban_ui_test_port::port::Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    host::wire_save_with_engine(
        ui,
        host::SaveStatus {
            target: Some(target.clone()),
            project: Rc::clone(&shared),
        },
        None,
        Rc::new(yeban_app::file_picker::NoPicker),
        None,
        None,
    );

    ui.invoke_save_project();
    assert!(
        ui.get_save_status().contains("已保存"),
        "{:?}",
        ui.get_save_status()
    );
    assert!(target.exists(), "正常保存必须写出主文件");
    assert!(
        !sidecar_path(&target).exists(),
        "宿主保存成功后必须删除旁挂恢复文件"
    );
    assert_eq!(detect(&target), RecoveryState::None);
}
