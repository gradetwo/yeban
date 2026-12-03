//! **分轨导出的 GUI 入口不再是 stub**（ADR-0076 B5）。
//!
//! 修前：`app.slint` 写「导出分轨 (Stems, 请用 CLI)」，`dispatch_aether_command` 里
//! 只 `invoke_open_export_wav()` + toast「CLI 可用 --export-stems」⇒ GUI 没有分轨导出。
//!
//! 修法：`on_command_execute` 特判 `export-stems`（与 `place-audio-clip` 同款）：
//! 输出目录 = WAV 导出路径同级 `stems/` → `create_dir_all` → 工作线程调
//! `crate::export_stems::export_stems_with_progress`（与 CLI / MCP **同一份**后端，
//! 带进度回调版；无回调的 `export_stems` 只是它的薄 wrapper）→ 回 UI 写回执。
//! 前置已核：`in-process-mcp` 默认开、`rfd` 已是依赖、`ModulePaths: Clone`。
//!
//! ⚠ 纯 `include_str!` 判据（本机编不了 Slint）；行为由 CI 的 yeban-app 腿真跑。

const HOST: &str = include_str!("../src/host.rs");
const APP: &str = include_str!("../ui/app.slint");

#[test]
fn export_stems_gui_calls_the_real_backend() {
    assert!(
        HOST.contains(r#""export-stems" =>"#),
        "on_command_execute 必须有 export-stems 特判"
    );
    assert!(
        HOST.contains("crate::export_stems::export_stems_with_progress_cancellable("),
        "GUI 必须调与 CLI/MCP 同一份 export_stems 后端（可取消＋进度回调版）"
    );
    assert!(
        HOST.contains("std::thread::spawn"),
        "渲染必须在工作线程（否则 UI 冻结，同 P1-A）"
    );
    assert!(
        HOST.contains("upgrade_in_event_loop"),
        "结果必须回 UI 线程写回执"
    );
    // T-FIX-2003176：单飞、取消入口、终局清态都必须接在真实分派点上。
    assert!(
        HOST.contains("STEMS_EXPORT_IN_FLIGHT") && HOST.contains("stems-export-in-progress"),
        "在途重复触发必须被单飞拒绝"
    );
    assert!(
        HOST.contains("\"cancel-stems-export\" =>")
            && HOST.contains("cancel_and_wait_stems_export"),
        "取消入口与退出等待必须存在"
    );
    assert!(
        HOST.contains("set_export_stems_exporting(&ui, true)")
            && HOST.contains("set_export_stems_exporting(&ui, false)"),
        "顶栏导出中态必须同步置位/清除"
    );
}

#[test]
fn export_stems_menu_no_longer_says_use_cli() {
    assert!(
        !APP.contains("导出分轨 (Stems, 请用 CLI)"),
        "菜单不得再让用户「请用 CLI」"
    );
    assert!(APP.contains("导出分轨 (Stems)..."), "菜单应有真实入口");
}

/// T-FIX-2005080：分轨成功终局必须发 `module_trace("export-stems", …)`。
///
/// 判据：臂入口先取 `started`（工作线程带进回 UI 闭包），成功臂里回执先绑变量、
/// 再 `apply_module_receipt`、再 `module_trace`，且三者都在 `export-stems` 命令臂内、
/// 都在渲染失败臂之前 —— 否则 `YEBAN_UI_MODULE_TRACE=1` 下成功终局不落 trace
///（export-wav 有、export-stems 无，回执却已有 `outcome=ok` + `stems=`/`bytes=`/`dir=`）。
/// 行为（stderr 那一行 `ui-module-trace: action=export-stems …`）由 CI 的 yeban-app 腿
/// 真跑；本判据钉的是调用本身（同文件既有口径：纯 `include_str!` 判据）。
#[test]
fn export_stems_success_terminal_emits_a_module_trace() {
    // `"export-stems" => {`（带 `{`）只命中命令臂，不命中 21903 行的显示名映射臂。
    let arm = HOST
        .find(r#""export-stems" => {"#)
        .expect("on_command_execute 必须有 export-stems 命令臂");
    let after_arm = &HOST[arm..];
    // 墙钟起点在臂入口取，且在 spawn 之前（否则带不进工作线程）。
    let started = after_arm
        .find("let started = std::time::Instant::now();")
        .expect("export-stems 臂入口必须取 started");
    let spawn = after_arm
        .find("std::thread::spawn")
        .expect("export-stems 必须在工作线程渲染");
    assert!(
        started < spawn,
        "started 必须在 spawn 之前取（否则带不进工作线程）"
    );
    // 成功终局：回执绑变量 → trace，三者按序（apply 在两者之间，不单列断言）。
    let receipt = after_arm
        .find("let receipt = module_receipt(\"export-stems\", &fields);")
        .expect("成功终局必须把回执绑到变量");
    let trace = after_arm
        .find("module_trace(\"export-stems\", started, &receipt);")
        .expect("成功终局必须发 module_trace(\"export-stems\", …)");
    assert!(trace > receipt, "trace 必须在回执建成之后");
    // 必须在成功臂里，不在失败臂里：失败臂以 `stems-render-failed` 起。
    let failure = after_arm
        .find("\"stems-render-failed\"")
        .expect("渲染失败臂必须存在");
    assert!(
        trace < failure,
        "trace 必须在成功臂里（渲染失败臂之前），不在失败臂里"
    );
}
