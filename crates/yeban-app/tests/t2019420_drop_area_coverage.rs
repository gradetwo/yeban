// declaration-guard: T-FIX-2019420 — 拖放落点覆盖整个编排区、`.yeban` 拖入走打开工程的静态源码守卫。
//! T-FIX-2019420（裁决 4839，审计 T-AUDIT-20261213-174 B1+B2）：
//!
//! * B1（Windows `.yeban` 拖入被拒）已由 T-FIX-2019100 合入修复：
//!   `drop_import_kind` 把 Project 一对一映射、Slint 落点走
//!   `open_dropped_project`、打开运行时三平台统一装入。本文件把这条
//!   分派钉住，防止回退成「Project 与 Unsupported 合并拒绝」。
//! * B2：Slint `DropArea` 此前只嵌在编排区底栏 38px 条内，与手册 ch05
//!   「拖入编排区或窗口」不符。本单把唯一 `DropArea` 移到编排区根层
//!   全覆盖（`root.width` × `root.height`）；`DropArea` 对非拖放鼠标
//!   事件一律 `EventIgnored`（Slint 1.18 `items/drag_n_drop.rs`），
//!   全覆盖不吞点击/拖拽编辑。旧代码下本文件 B2 判据必红（落点在
//!   28 空格缩进的底栏内、无 `root.width` 几何）。

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    // Windows 检出为 CRLF；源码守卫按 LF 比对，先归一化行尾。
    fs::read_to_string(manifest().join(rel))
        .unwrap_or_else(|e| panic!("{rel} 必须可读: {e}"))
        .replace("\r\n", "\n")
}

#[test]
fn drop_area_covers_whole_arrangement_viewport() {
    let src = read("ui/arrangement.slint");
    assert_eq!(
        src.matches("DropArea {").count(),
        1,
        "编排区只能有一个 DropArea（多处落点会重复处理同一拖放）"
    );
    // 根层声明（4 空格缩进），不是嵌在底栏 Rectangle 里。
    let start = src
        .find("\n    DropArea {")
        .expect("DropArea 必须声明在编排区根层（4 空格缩进），不得嵌回 38px 底栏");
    let mut end = usize::min(src.len(), start + 900);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    let block = &src[start..end];
    for needle in [
        "x: 0px;",
        "y: 0px;",
        "width: root.width;",
        "height: root.height;",
        "root.drop-files(event.data)",
    ] {
        assert!(
            block.contains(needle),
            "根层 DropArea 缺少 `{needle}`，落点未全覆盖编排区:\n{block}"
        );
    }
    // 底栏提示区（提示文案到双击触区之间）不得再有自己的 DropArea。
    let hint = src.find("在此区域拖拽").expect("底栏拖放提示文案必须保留");
    let touch = src
        .find("arrangement-empty-drop-zone")
        .expect("底栏双击新增轨道触区必须保留");
    assert!(
        !src[hint..touch].contains("DropArea"),
        "底栏内不得再嵌 DropArea（唯一落点在根层）"
    );
}

#[test]
fn yeban_drop_dispatches_to_project_open_not_rejection() {
    let project_io = read("src/host/project_io.rs");
    assert!(
        project_io.contains("DropRoute::Project => DropImportKind::Project"),
        "drop_import_kind 必须把 .yeban 分派为 Project，不得与 Unsupported 合并"
    );
    assert!(
        project_io
            .contains("DropImportKind::Project => {\n            open_dropped_project(ui, path);"),
        "Slint 落点的 Project 分支必须走 open_dropped_project（与 macOS 原生同一入口）"
    );
    // 打开运行时三平台统一装入：装入点不得被 cfg(target_os = "macos") 门住，
    // 否则 Windows 拖入 .yeban 只会得到「未装运行时」的响亮拒绝而非打开工程。
    let main = read("src/main.rs");
    let install = main
        .find("host::install_drop_open_runtime")
        .expect("main.rs 必须装入拖入打开运行时");
    let before = &main[install.saturating_sub(200)..install];
    assert!(
        !before.contains("#[cfg(target_os = \"macos\")]"),
        "install_drop_open_runtime 不得只在 macOS 装入"
    );
}
