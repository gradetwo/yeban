//! ⭐ T-FIX-1979（发行包形态冒烟 · app 侧）：清单路径必须运行时解析，
//! ⛔ 不能把编译期构建机路径（CARGO_MANIFEST_DIR）带进发行包。
//!
//! 模拟"解包后无源码树"：把一个最小清单放进临时资源目录，用
//! `YEBAN_ASSETS_ROOT` 指向它；`builtin_sounds::manifest_path()` 必须落在
//! 这个运行时目录里，且错误信息不含构建机绝对路径。
//!
//! 本文件只有一个 `#[test]`（env 是进程级状态，避免并行判据互相污染）。

// @ui-declaration-guard: 发行横幅与打包接线是声明面判据，运行时路径解析由同文件另一判据覆盖。
use std::fs;

/// 仅做路径解析判据；清单内容只需是合法 JSON，不必是 8.7 MB 真表。
const MIN_MANIFEST: &str = r#"{"instruments":[],"licence_whitelist":["CC0-1.0"]}"#;

#[test]
fn manifest_path_resolves_from_runtime_asset_root() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-1979-app-{}-{}",
        std::process::id(),
        yeban_model::EntityId::new().to_canonical_string()
    ));
    let samples = dir.join("assets").join("samples");
    fs::create_dir_all(&samples).expect("建临时资源目录");
    fs::write(samples.join("manifest.json"), MIN_MANIFEST).expect("写最小清单");

    // SAFETY: 单线程测试入口设置本文件专用 env，无并发读者。
    unsafe {
        std::env::set_var("YEBAN_ASSETS_ROOT", &dir);
    }
    let path = yeban_app::builtin_sounds::manifest_path();
    assert!(
        path.starts_with(&dir),
        "清单必须来自运行时资源根 `{dir:?}`，实得 `{path:?}`"
    );
    assert!(path.is_file(), "运行时清单必须真的可读: {path:?}");
    let shown = path.display().to_string();
    assert!(
        !shown.contains("CARGO_MANIFEST_DIR") && !shown.contains("/home/dawang/"),
        "清单路径不得暴露构建机绝对路径: {shown}"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// 横幅「去音源管理」与发行包打包的源码守卫（不碰 env，可并行）。
#[test]
fn declares_release_banner_and_packaging_wiring() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let app = std::fs::read_to_string(root.join("ui/app.slint")).expect("app.slint");
    let host = std::fs::read_to_string(root.join("src/host.rs")).expect("host.rs");
    let nightly = std::fs::read_to_string(root.join("../../.github/workflows/nightly.yml"))
        .expect("nightly.yml");
    let banner = app
        .find("accessible-id: \"engine-error-open-sound-library\"")
        .expect("横幅音源管理按钮");
    let after = &app[banner..banner + 800];
    assert!(
        after.contains("root.open-sound-library()"),
        "横幅按钮必须调 open-sound-library: {after}"
    );
    assert!(
        host.contains("on_open_sound_library"),
        "宿主必须注册 on_open_sound_library（否则按钮空转）"
    );
    assert!(
        nightly.contains("assets/samples/manifest.json"),
        "nightly 发行包必须随包带内置音源清单与许可白名单"
    );
    // T-FIX-852：release workflow 与三平台安装包脚本/清单同样必须随包带内置音源清单。
    for (rel, needle) in [
        (
            "../../.github/workflows/release.yml",
            "assets/samples/manifest.json",
        ),
        (
            "../../resources/windows/yeban.wxs",
            "assets\\samples\\manifest.json",
        ),
        (
            "../../resources/windows/yeban-v3.wxs",
            "assets\\samples\\manifest.json",
        ),
        (
            "../../scripts/dev/package-windows-msi.sh",
            "assets/samples/manifest.json",
        ),
        (
            "../../scripts/dev/package-linux-deb.sh",
            "assets/samples/manifest.json",
        ),
        (
            "../../scripts/dev/bundle-macos.sh",
            "assets/samples/manifest.json",
        ),
    ] {
        let text = std::fs::read_to_string(root.join(rel)).expect(rel);
        assert!(
            text.contains(needle),
            "{rel} 必须随包带内置音源清单（缺 `{needle}`）"
        );
    }
}
