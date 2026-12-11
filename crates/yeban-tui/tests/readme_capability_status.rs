//! TUI README 能力表与源码命令对账守卫（B8 恢复）：
//! 确保 `crates/yeban-tui/README.md` 宣称已接的核心 `:命令` 在 `src/app.rs` 中均有对应分派入口。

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
