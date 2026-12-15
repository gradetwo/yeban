//! TUI README 能力表与源码命令对账守卫（B8 恢复 + R1724-2 F1/F2）：
//! 1. README 宣称已接的核心 `:命令` 在 `src/app.rs` 中必须有对应分派入口；
//! 2. 能力表证据列里写的 `src/...rs` / `tests/...rs` 路径必须真实存在
//!    （相对 crate 根），失效路径响亮失败并报出路径；
//! 3. README 里不得再出现已删除的 `tui_fixes` 引用。

use std::path::Path;

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

#[test]
fn readme_claimed_commands_exist_in_tui_app() {
    let readme = read_crate_file("README.md");
    let app_src = read_crate_file("src/app.rs");

    let claimed_commands = [
        "new",
        "template",
        "save-as-template",
        "track",
        "clip",
        "browse",
        "mix",
        "macro",
        "rack",
        "preset",
        "device",
        "sfz",
        "console",
        "ai",
        "tool",
        "history",
        "autosave",
    ];

    for cmd in claimed_commands {
        assert!(
            readme.contains(&format!(":{cmd}")),
            "README.md should document :{cmd}"
        );
        assert!(
            app_src.contains(&format!("\"{cmd}\"")),
            "README.md claims :{cmd} is wired, but src/app.rs has no \"{cmd}\" command branch"
        );
    }
}

/// R1724-2 F2：README 里不得再引用已删除的 `tui_fixes` 测试文件。
#[test]
fn readme_has_no_stale_tui_fixes_reference() {
    let readme = read_crate_file("README.md");
    assert!(
        !readme.contains("tui_fixes"),
        "README.md 仍在引用不存在的 tests/tui_fixes.rs"
    );
}

/// 从 README 里抽出证据列写到的 crate 内源码/测试路径（`src/…rs`、`tests/…rs`），
/// 逐个核对文件存在。只认 `.rs` 结尾的字面路径，避免把命令名当成路径。
fn claimed_paths(readme: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in readme.split(|c: char| c.is_whitespace() || "`（）()，,；;".contains(c)) {
        let token = raw.trim_matches(|c: char| c == '`' || c == '。' || c == '.');
        let is_rs = token.ends_with(".rs");
        let is_crate_rel = (token.starts_with("src/") || token.starts_with("tests/"))
            && !token.contains("..")
            && !token.starts_with("tests/t20");
        if is_rs && is_crate_rel && !out.iter().any(|seen| seen == token) {
            out.push(token.to_owned());
        }
    }
    out
}

/// R1724-2 F1：能力表证据列的每个路径都必须真实存在。
#[test]
fn readme_evidence_paths_exist() {
    let readme = read_crate_file("README.md");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let paths = claimed_paths(&readme);
    assert!(
        !paths.is_empty(),
        "README 证据列没有任何 src/tests 路径，守卫会空转，必须报错"
    );
    let missing: Vec<&str> = paths
        .iter()
        .filter(|rel| !root.join(rel).is_file())
        .map(String::as_str)
        .collect();
    assert!(
        missing.is_empty(),
        "README 能力表引用了不存在的文件（相对 crate 根）：{missing:?}"
    );
}
