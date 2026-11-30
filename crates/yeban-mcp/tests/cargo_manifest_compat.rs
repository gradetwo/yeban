// declaration-guard: 纯文本 Cargo.toml 契约守卫（零编译），按 T-FIX-1984 登记。
//! T-FIX-1113：workspace manifest 必须在旧 cargo（1.93）下可解析。
//!
//! 根 `workspace.dependencies.objc2-app-kit` 必须显式 `default-features = false`，
//! 成员才能以 `workspace = true, default-features = false` 继承；cargo 1.93 起，
//! 成员的 `default-features = false` 不得覆盖未显式声明的 workspace 默认集，
//! 否则整个 workspace 的 manifest 解析失败（连无关 crate 的 check 都进不去）。
//!
//! 本判据是纯文本守卫（零编译、任何机器可跑）：红对照 = 把根那行的
//! `default-features = false` 删掉，`cargo +1.93.0 metadata --no-deps` 当场失败。

// declaration-guard: manifest 文本守卫（旧 cargo 可解析性是声明面判据，红对照见文件头）。
use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = crates/yeban-mcp；上两级到 workspace 根。
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/yeban-mcp 的上两级必须是 workspace 根")
        .to_path_buf()
}

fn line_containing(text: &str, needle: &str) -> String {
    text.lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("找不到含 {needle} 的行"))
        .to_owned()
}

#[test]
fn workspace_objc2_app_kit_disables_default_features_for_inheritance() {
    let root = std::fs::read_to_string(workspace_root().join("Cargo.toml"))
        .expect("根 Cargo.toml 必须可读");
    let root_line = line_containing(&root, "objc2-app-kit = { version");
    assert!(
        root_line.contains("default-features = false"),
        "根依赖必须显式 default-features = false，成员才能继承 default-features=false: {root_line}"
    );

    let app = std::fs::read_to_string(workspace_root().join("crates/yeban-app/Cargo.toml"))
        .expect("yeban-app Cargo.toml 必须可读");
    let member_line = line_containing(&app, "objc2-app-kit = { workspace = true");
    assert!(
        member_line.contains("default-features = false"),
        "macOS 成员必须保持 default-features = false: {member_line}"
    );
    assert!(
        app.contains("\"NSScreen\""),
        "macOS 成员的 NSScreen 特性集必须保留（T-FIX-224 屏幕工作区读取）"
    );
}

#[test]
fn toolchain_pin_is_unchanged_at_1_99() {
    let pin = std::fs::read_to_string(workspace_root().join("rust-toolchain.toml"))
        .expect("rust-toolchain.toml 必须可读");
    assert!(
        pin.contains("channel = \"1.99.0\""),
        "L1 声学确定性钉（ARCH-DET-001）不得改动: {pin}"
    );
}
