//! ⭐ T-FIX-2005122：nightly 打包必须带齐 `yeban-tui` 可执行文件。
//!
//! 背景：nightly（g636b9ce）不含 yeban-tui.exe，GUI 与 TUI 会话锁核查
//! （T-FIX-2004577）无法执行。本判据钉住 nightly 侧的打包接线：构建、
//! stage、BUILD-INFO 哈希、冒烟（--help）与三个安装包脚本的条件纳入。
//! 任何一处回退都会变红。
//!
//! 范围：release.yml 的 staging 不动（release 包何时带齐 yeban-tui 须管理侧
//! 另行定夺）；安装包脚本对 yeban-tui 是“stage 里有就带上、没有就跳过”的
//! 条件纳入，强制要求会让 release 构建红。

fn workspace_file(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("读 {rel} 失败: {error}"))
}

/// nightly.yml：构建、打包进 stage、BUILD-INFO 哈希、打包断言、冒烟、低 glibc 冒烟。
#[test]
fn nightly_builds_stages_and_smokes_yeban_tui() {
    let nightly = workspace_file(".github/workflows/nightly.yml");
    // 构建步：与 app/mcp 同一条 cargo build 行（默认 feature）。
    assert!(
        nightly.contains("-p yeban-app -p yeban-mcp -p yeban-tui"),
        "nightly 构建步必须加 -p yeban-tui"
    );
    // 打包步：装进 stage。
    assert!(
        nightly.contains("install -m 0755 \"${{ matrix.bindir }}/yeban-tui${{ matrix.exe }}\" \"stage/$NAME/yeban-tui${{ matrix.exe }}\""),
        "nightly 打包步必须把 yeban-tui 装进 stage"
    );
    // BUILD-INFO：写哈希。
    assert!(
        nightly.contains("sha256(yeban-tui):"),
        "nightly 的 BUILD-INFO 必须写 sha256(yeban-tui)"
    );
    // 打包断言：stage 里可执行 + BUILD-INFO 有哈希。
    assert!(
        nightly.contains("test -x \"stage/$NAME/yeban-tui${{ matrix.exe }}\""),
        "nightly 打包步必须断言 stage 里的 yeban-tui 可执行"
    );
    assert!(
        nightly.contains("grep -q '^sha256(yeban-tui): '"),
        "nightly 打包步必须断言 BUILD-INFO 有 sha256(yeban-tui)"
    );
    // 冒烟：包里可执行 + --help 能跑（yeban-tui 没有 --version，不能照搬 app 的版本对账）。
    assert!(
        nightly.contains("test -x \"$root/yeban-tui${{ matrix.exe }}\""),
        "nightly 冒烟必须断言包里的 yeban-tui 可执行"
    );
    assert!(
        nightly.contains("python3 - \"$root/yeban-tui${{ matrix.exe }}\""),
        "nightly 冒烟必须跑包里的 yeban-tui --help"
    );
    // 低 glibc 容器冒烟：同理加 --help 一行。
    assert!(
        nightly.contains("\"$root/yeban-tui\" --help"),
        "低 glibc 容器冒烟必须跑 yeban-tui --help"
    );
}

/// 三个安装包脚本 + bundle-macos.sh + 两份 .wxs：条件纳入 yeban-tui。
#[test]
fn installer_scripts_include_yeban_tui_when_staged() {
    // DEB：stage 里有就装本体 + /usr/bin 软链 + 自验。
    let deb = workspace_file("scripts/dev/package-linux-deb.sh");
    for needle in [
        "yeban-tui",
        "\"$stage_dir/yeban-tui\"",
        "/usr/bin/yeban-tui",
    ] {
        assert!(deb.contains(needle), "package-linux-deb.sh 缺 `{needle}`");
    }
    // DMG：stage 里有就经 bundle-macos.sh 随 .app 带上。
    let dmg = workspace_file("scripts/dev/package-macos-dmg.sh");
    for needle in ["yeban-tui", "YEBAN_BUNDLE_TUI_BINARY"] {
        assert!(dmg.contains(needle), "package-macos-dmg.sh 缺 `{needle}`");
    }
    // bundle-macos.sh：YEBAN_BUNDLE_TUI_BINARY 给定时装进 Contents/MacOS/yeban-tui。
    let bundle = workspace_file("scripts/dev/bundle-macos.sh");
    for needle in ["YEBAN_BUNDLE_TUI_BINARY", "Contents/MacOS/yeban-tui"] {
        assert!(bundle.contains(needle), "bundle-macos.sh 缺 `{needle}`");
    }
    // MSI：脚本以 WiX 预处理变量 YEBAN_INCLUDE_TUI 传入，两份 .wxs 各有一个同 GUID 的条件组件。
    let msi = workspace_file("scripts/dev/package-windows-msi.sh");
    for needle in ["YEBAN_INCLUDE_TUI", "yeban-tui.exe"] {
        assert!(msi.contains(needle), "package-windows-msi.sh 缺 `{needle}`");
    }
    let wxs = workspace_file("resources/windows/yeban.wxs");
    let wxs3 = workspace_file("resources/windows/yeban-v3.wxs");
    for needle in [
        "yeban-tui.exe",
        "YEBAN_INCLUDE_TUI",
        "cmp.Tui",
        "{1D3BD20B-2FB6-42B2-B1CE-6DC0F67D0CE1}",
    ] {
        assert!(wxs.contains(needle), "yeban.wxs 缺 `{needle}`");
        assert!(wxs3.contains(needle), "yeban-v3.wxs 缺 `{needle}`");
    }
}

/// 范围钉死：release.yml 的 staging 不含 yeban-tui（本单只动 nightly 侧）。
/// release 包何时带齐须管理侧另行定夺；改这里前先更新本判据并说明理由。
#[test]
fn release_yml_staging_unchanged() {
    let release = workspace_file(".github/workflows/release.yml");
    assert!(
        !release.contains("yeban-tui"),
        "release.yml 现阶段不得含 yeban-tui（本单只动 nightly；要动 release 先经管理侧定夺并更新本判据）"
    );
}
