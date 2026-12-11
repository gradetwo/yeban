// declaration-guard: 静态源码钉——`main.rs` 不得再有固定假进度与定时隐藏。
//! T-FIX-2016290 假进度删除钉：`main.rs` 不得再有固定 0.08/0.9 进度与 700 ms 定时隐藏，
//! 且 `--open` 占位建窗后走 `wire_startup_open_load` + `begin_file`。
//!
//! 本文件是纯静态源码检查（include_str! + contains），按
//! `scripts/gates/check_test_criteria_presence.py` 的口径归类为合法声明守卫
//! （`*_removed.rs` 后缀 + 文件头显式声明），不计入真实行为判据。
//! 行为面由同任务的 `t2016290_open_async_progress.rs` 两条真实测试覆盖。

/// 假进度删除钉：`main.rs` 不得再有固定 0.08/0.9 进度与 700 ms 定时隐藏，
/// 且 `--open` 占位建窗后走 `wire_startup_open_load` + `begin_file`。
#[test]
fn main_rs_has_no_fake_open_progress() {
    let main_rs = include_str!("../src/main.rs");
    assert!(
        !main_rs.contains("set_open_project_progress(0.08)")
            && !main_rs.contains("set_open_project_progress(0.9)"),
        "固定假进度 0.08/0.9 必须删除"
    );
    assert!(
        !main_rs.contains("from_millis(700)"),
        "700 ms 定时隐藏假进度必须删除"
    );
    assert!(
        main_rs.contains("wire_startup_open_load") && main_rs.contains("begin_file"),
        "--open 必须复用启动异步打开管线"
    );
}
