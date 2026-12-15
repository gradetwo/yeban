//! 模板扫描诊断必须同步落到 `--log-file` 的回归测试（裁决 1823 F-07）。

use yeban_app::debug_out;
use yeban_app::templates::{TemplateRoots, list_templates};

#[test]
fn template_diagnostics_reach_log_file() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时钟早于 UNIX_EPOCH")
        .as_nanos();
    let base = std::env::temp_dir().join(format!("yeban-template-log-{stamp}"));
    std::fs::create_dir_all(&base).expect("建临时目录");
    let log = base.join("debug.log");

    debug_out::init(true, Some(&log)).expect("打开临时 --log-file");
    let roots = TemplateRoots {
        factory: base.join("factory-missing"),
        user: base.join("user-missing"),
    };
    let listing = list_templates(&roots);
    debug_out::set_enabled(false);

    let written = std::fs::read_to_string(&log).expect("读回 --log-file");
    assert_eq!(listing.diagnostics.len(), 2, "两根都不存在应各报一条");
    assert!(
        written.contains("模板扫描诊断 2 条"),
        "日志缺诊断汇总行：\n{written}"
    );
    assert!(
        written.contains("还没有自定义模板"),
        "日志缺用户根诊断正文：\n{written}"
    );
    // T-FIX-2019842 F3：工厂根缺失是安装问题，文案须与用户根区分，
    // 不得两条同文「还没有自定义模板」。
    assert!(
        written.contains("工厂模板根") && written.contains("安装不完整"),
        "日志缺工厂根诊断正文：\n{written}"
    );
    assert_ne!(
        listing.diagnostics[0], listing.diagnostics[1],
        "两根诊断文案必须区分"
    );
    assert!(
        written.contains("factory-missing") && written.contains("user-missing"),
        "日志没有点名两条根：\n{written}"
    );
}
