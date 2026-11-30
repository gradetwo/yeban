//! **装载期 `save_state` 失败必须沿 `Result` 回到 GUI 错误条**（T-FIX-2003168）。
//!
//! 修前 `plugin_panel::load_device` 只 `eprintln!` 后把 `Vec::new()` 塞进
//! `PluginBinding::state`，`on_plugin_load` 仍显示"已装载 …"；重开工程回到插件
//! 默认值。本判据钉住：同一失败必须让 `load_device` 返回 `Err`，GUI 因此显示
//! 错误、且不提交 `Op::InsertDevice`。
//!
//! 夹具用 `stub:save-state-fails`（`StubInstrument::with_save_state_error`），
//! 只替换 `save_state` 的失败，不改变 `Host::load` 的其余成功路径。

use yeban_app::plugin_panel::load_device;

#[test]
fn load_device_refuses_when_save_state_fails_instead_of_saving_empty_state() {
    let error = load_device("stub:save-state-fails", None, "instrument")
        .expect_err("save_state 失败时装载必须失败，不能把空状态写进工程");
    assert!(
        error.contains("插件状态抓取失败"),
        "GUI 错误条必须出现用户可见的失败原因，实测 {error:?}"
    );
    assert!(
        error.contains("拒绝装载"),
        "错误原文必须说明拒绝装载，实测 {error:?}"
    );
    assert!(
        error.contains("save_state 必败"),
        "必须保留宿主错误原文，实测 {error:?}"
    );
    assert!(
        !error.contains("已装载"),
        "失败路径不得复用成功文案，实测 {error:?}"
    );
}
