//! T-FIX-2003169：GUI 额外扫描路径拼错时必须响亮反馈，不能静默跳过。
//!
//! 修前 `plugin_panel::scan` 把不存在的额外目录塞进扫描根，底层扫描器静默跳过；
//! 当默认路径仍解析出插件时，状态行只报类计数 ⇒ 用户以为那个目录也被扫过。
//! 本判据钉住“缺失路径进报告 + 状态行逐条点名”，与是否有插件无关。

use yeban_app::plugin_panel::scan;

#[test]
fn nonexistent_extra_scan_path_is_reported_even_when_defaults_find_plugins() {
    let missing = "/tmp/yeban-t-fix-2003169-no-such-plugin-dir";
    let report = scan(missing);
    assert!(
        report
            .missing_roots
            .iter()
            .any(|path| path.to_str() == Some(missing)),
        "报告必须记下不存在的额外扫描路径，实得 {:?}",
        report.missing_roots
    );
    let status = report.status_text();
    assert!(
        status.contains("额外扫描目录不存在") && status.contains(missing),
        "状态行必须逐条点名缺失目录，实得 `{status}`"
    );
}
