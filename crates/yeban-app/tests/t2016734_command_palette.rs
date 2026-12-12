//! T-FIX-2016734 回归判据：命令面板三处清单一致性。
//!
//! 面板清单（modals.slint）、无障碍注册表（elements.rs）、分发器
//! （app.slint execute-command 显式分支 + fallback command-execute 的
//! aether_help.rs 真实分发臂）逐项一致；34 项高频命令在位、
//! action-add-track 三处均已删除。
//!
//! 2016698 未合入登记：tab-routing 已在注册表与分发器、toggle-undo-tree
//! 已在分发器，但两者均不在面板清单（补齐属 2016698）。本判据以具名
//! 例外守卫此状态：2016698 合入后两项进面板，例外自动失效（见下断言）。

use std::collections::BTreeSet;
use std::path::PathBuf;

const ADDED_34: [&str; 34] = [
    "file-open",
    "file-save",
    "file-save-as",
    "file-new-from-template",
    "open-export-wav",
    "export-stems",
    "export-midi",
    "import-audio",
    "import-midi",
    "edit-copy",
    "edit-cut",
    "edit-paste",
    "undo-step",
    "redo-step",
    "open-quantize",
    "open-humanize",
    "transport-play",
    "transport-stop",
    "transport-loop",
    "transport-metronome",
    "transport-rewind",
    "transport-count-in",
    "track-add-audio",
    "track-add-aux",
    "track-delete",
    "toggle-inspector",
    "toggle-browser",
    "toggle-automation",
    "toggle-clip-matrix",
    "toggle-control-room",
    "zoom-to-fit",
    "help-manual",
    "help-shortcuts",
    "open-sound-library",
];

fn read(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// 取 `start` 标记之后、`end` 标记之前的片段。
fn slice<'a>(s: &'a str, start: &str, end: &str) -> &'a str {
    let a = s.find(start).unwrap_or_else(|| panic!("marker {start}"));
    let rest = &s[a..];
    let b = rest.find(end).unwrap_or_else(|| panic!("marker {end}"));
    &rest[..b]
}

fn quoted_ids(fragment: &str, needle: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in fragment.lines() {
        if let Some(pos) = line.find(needle) {
            let rest = &line[pos + needle.len()..];
            if let Some(end) = rest.find('"') {
                out.insert(rest[..end].to_string());
            }
        }
    }
    out
}

#[test]
fn command_palette_lists_consistent() {
    let modals = read("ui/modals.slint");
    let palette = quoted_ids(slice(&modals, "commands: [", "];"), "{ id: \"");

    let elements = read("src/elements.rs");
    let registry = quoted_ids(slice(&elements, "for cmd_id in [", "] {"), "\"");

    let app = read("ui/app.slint");
    let dispatcher = quoted_ids(
        slice(
            &app,
            "execute-command(id) => {",
            "else { root.command-execute(id); }",
        ),
        "id == \"",
    );

    // 34 项在位、action-add-track 三处删除。
    for id in ADDED_34 {
        assert!(palette.contains(id), "palette missing {id}");
        assert!(registry.contains(id), "registry missing {id}");
    }
    for (name, set) in [
        ("palette", &palette),
        ("registry", &registry),
        ("dispatcher", &dispatcher),
    ] {
        assert!(
            !set.contains("action-add-track"),
            "{name} still has action-add-track"
        );
    }
    assert!(!modals.contains("action-add-track"));
    assert!(!elements.contains("\"action-add-track\""));

    // 面板 = 注册表，具名例外 tab-routing（2016698 未合入：注册表已有、
    // 面板未补）。2016698 合入后面板含 tab-routing，例外分支自动走等式。
    if palette.contains("tab-routing") {
        assert_eq!(palette, registry, "palette set != registry set");
    } else {
        let mut expected = registry.clone();
        assert!(expected.remove("tab-routing"), "registry lost tab-routing");
        assert_eq!(
            palette, expected,
            "palette set != registry set minus tab-routing"
        );
    }

    // 分发器显式分支 ⊆ 面板 ∪ {tab-routing, toggle-undo-tree}
    // （后两者为 2016698 预留分支，面板补齐前具名例外）。
    for id in &dispatcher {
        assert!(
            palette.contains(id) || id == "tab-routing" || id == "toggle-undo-tree",
            "dispatcher branch {id} not in palette"
        );
    }
    // 面板每一项：或有显式分支，或经 fallback 在 aether_help.rs 有真实分发臂。
    let aether = read("src/host/aether_help.rs");
    for id in &palette {
        if dispatcher.contains(id) {
            continue;
        }
        assert!(
            aether.contains(&format!("\"{id}\" =>")) || aether.contains(&format!("\"{id}\" |")),
            "palette {id} has no dispatch arm in aether_help.rs"
        );
    }
}
