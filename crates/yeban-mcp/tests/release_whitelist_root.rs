//! ⭐ T-FIX-1979（发行包形态冒烟 · MCP 侧）：`yeban_import_audio` 的许可白名单
//! 必须来自运行时资源根；发行包里无源码树时 ⛔ 不能因
//! `licenseWhitelistUnavailable` 全拒，错误信息也不得暴露构建机路径。
//!
//! 本文件只有一个 `#[test]`（env 是进程级状态）。

use std::fs;

use yeban_mcp::domain::import_audio::require_allowed_licence;

const MANIFEST: &str = r#"{"instruments":[],"licence_whitelist":["CC0-1.0","Public Domain"]}"#;

#[test]
fn licence_whitelist_is_read_from_runtime_asset_root() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-1979-mcp-{}-{}",
        std::process::id(),
        yeban_model::EntityId::new().to_canonical_string()
    ));
    let samples = dir.join("assets").join("samples");
    fs::create_dir_all(&samples).expect("建临时资源目录");
    fs::write(samples.join("manifest.json"), MANIFEST).expect("写最小清单");

    // SAFETY: 单线程测试入口设置本文件专用 env，无并发读者。
    unsafe {
        std::env::set_var("YEBAN_ASSETS_ROOT", &dir);
    }

    // 白名单里的合法许可必须放行（发行包形态下不再因读不到白名单全拒）。
    require_allowed_licence("CC0-1.0").expect("运行时清单里的 CC0-1.0 必须被接受");

    // 不在白名单的许可仍要响亮拒绝，且报文不暴露构建机路径。
    let text = match require_allowed_licence("PROPRIETARY-NO") {
        Err(fault) => format!("{fault:?}"),
        Ok(()) => panic!("不在白名单的许可必须拒绝"),
    };
    assert!(
        !text.contains("CARGO_MANIFEST_DIR") && !text.contains("/home/dawang/"),
        "错误信息不得暴露构建机绝对路径: {text}"
    );

    let _ = fs::remove_dir_all(&dir);
}
