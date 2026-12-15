//! `--open` 异步加载的声明守卫：钉住 `main.rs` 没有固定假进度与定时隐藏。
// declaration-guard: T-3 — `main.rs` 不得再有固定假进度与定时隐藏的静态源码守卫。
// 从 t2016290_open_async_progress.rs 拆出：该判据本身是 include_str! 源码字符串
// 检查（非运行时行为），按 check_test_criteria_presence.py 的 declaration_guard
// 命名/文件头约定单列为合法声明守卫，不冒充行为判据。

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
