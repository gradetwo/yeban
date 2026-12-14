//! T-FIX-2019481 — the fixed stems folder must exist before the picker sees it,
//! and it must only be the `%USERPROFILE%\Documents\Yeban\stems` shape on Windows.
//!
//! The manual (ch08, all nine translations) says two things that this file pins:
//!   1. the stems folder picker opens at the fixed default folder — which only holds
//!      if that folder exists before `in_directory(...)` is handed to rfd, because
//!      rfd silently skips `SetFolder` when the path does not resolve;
//!   2. every platform other than Windows uses the temp directory, even if
//!      `USERPROFILE` happens to be set.
//!
//! Everything is process-level (`std::env`), so the checks run in one test body,
//! restoring each variable it touches.

use std::path::Path;

/// Remove the directory and any ancestors we created under a temporary root.
fn cleanup(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
}

fn set_env(key: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: 本测试二进制内只有本测试读写这些环境变量，且顺序执行、末尾恢复。
    unsafe { std::env::set_var(key, value) };
}

fn remove_env(key: &str) {
    // SAFETY: 同 set_env。
    unsafe { std::env::remove_var(key) };
}

#[test]
fn stems_default_dir_is_created_before_use_and_is_platform_scoped() {
    // --- 1. ensure_stems_output_dir() actually creates the folder it returns.
    // Point TMPDIR at a scratch root so the assertion does not depend on whatever
    // the machine's real temp directory already holds.
    let scratch = std::env::temp_dir().join(format!(
        "yeban-stems-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&scratch).expect("scratch temp root");
    let saved_tmpdir = std::env::var_os("TMPDIR");
    set_env("TMPDIR", &scratch);
    // USERPROFILE is deliberately set to a decoy: on non-Windows it must be ignored.
    let saved_profile = std::env::var_os("USERPROFILE");
    let decoy = scratch.join("decoy-profile");
    set_env("USERPROFILE", &decoy);

    let dir = yeban_app::host::ensure_stems_output_dir().expect("ensure fixed stems dir");
    assert!(
        dir.is_dir(),
        "ensure_stems_output_dir must leave the returned directory existing: {}",
        dir.display()
    );

    // --- 2. platform scoping: never the decoy profile path off Windows.
    let reported = yeban_app::host::stems_output_dir();
    assert_eq!(reported, dir, "both helpers must agree on the fixed folder");
    if cfg!(windows) {
        assert!(
            reported.starts_with(&decoy),
            "on Windows the fixed folder follows USERPROFILE: {}",
            reported.display()
        );
    } else {
        assert!(
            !reported.starts_with(&decoy),
            "USERPROFILE must not steer the stems folder off Windows: {}",
            reported.display()
        );
        assert!(
            reported.ends_with("yeban-stems"),
            "off Windows the fixed folder is <temp>/yeban-stems: {}",
            reported.display()
        );
    }

    // --- 3. a failing create is reported, not swallowed into a fallback folder.
    // A path *under a regular file* cannot be created on any platform.
    let blocker = scratch.join("not-a-dir");
    std::fs::write(&blocker, b"x").expect("write blocker file");
    if cfg!(windows) {
        // Windows 的固定文件夹跟 USERPROFILE 走，TMPDIR 拦不住它。
        set_env("USERPROFILE", blocker.join("child"));
    } else {
        set_env("TMPDIR", blocker.join("child"));
    }
    let failure = yeban_app::host::ensure_stems_output_dir();
    assert!(
        failure.is_err(),
        "ensure_stems_output_dir must surface the io error instead of pretending success"
    );

    // restore and clean up
    match saved_tmpdir {
        Some(v) => set_env("TMPDIR", v),
        None => remove_env("TMPDIR"),
    }
    match saved_profile {
        Some(v) => set_env("USERPROFILE", v),
        None => remove_env("USERPROFILE"),
    }
    cleanup(&scratch);
}
