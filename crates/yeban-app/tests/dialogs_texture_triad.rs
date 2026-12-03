//! 对话框控件面的质感三元判据（T-FIX-1501，2026-11-29）。
//!
//! 口径：对话框的控件面在 physical 下必须走质感刷令牌，flat 支保持现行
//! `Tokens.bg-*` 取值逐字不动。覆盖面 = 活树里所有尚未接三元的对话框。
//!
//! 只钉"会改变面色的背景令牌"：`bg-panel` / `bg-panel-alt` / `bg-raised` /
//! `bg-void` / `bg-control`。`bg-lane` / `bg-lane2` 自身的令牌已经按
//! `texture-physical` 分叉（质感差收在令牌内），不是漏接，不在此列。
//! `gold` / `line` / `accent` / `transparent` 是语义色与结构色，也不在列。

use std::path::Path;

// 目录级发现：新增对话框自动纳入，漏接会直接红；不维护手抄白名单。

const MAPPED_BG: &[&str] = &[
    "Tokens.bg-panel",
    "Tokens.bg-panel-alt",
    "Tokens.bg-raised",
    "Tokens.bg-void",
    "Tokens.bg-control",
];

// 这三种是已登记豁免：`bg-lane` / `bg-lane2` 令牌自身按
// `texture-physical` 分叉；`bg-shell` 在对话框里只参与 `accent.mix()`
// 的实色混算，不能换成 brush。其余任何 `Tokens.bg-*` 都必须显式登记，
// 否则判据直接红 —— 不认识不等于可以静默放过。
const EXEMPT_BG: &[&str] = &["Tokens.bg-lane", "Tokens.bg-lane2", "Tokens.bg-shell"];

fn backgrounds(src: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = src[from..].find("background:") {
        let start = from + rel;
        // 注释里的说明不是赋值；本判据只认从行首（忽略缩进）开始的属性。
        let line_start = src[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prefix = &src[line_start..start];
        if prefix.trim().is_empty() {
            let body_start = start + "background:".len();
            if let Some(end) = src[body_start..].find(';') {
                let body = src[body_start..body_start + end].trim().replace('\n', " ");
                let line = src[..start].lines().count();
                out.push((line, body));
                from = body_start + end + 1;
                continue;
            }
        }
        from = start + "background:".len();
    }
    out
}

fn bg_tokens(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("Tokens.bg-") {
        let prefix = "Tokens.bg-";
        let tail = &rest[i + prefix.len()..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(tail.len());
        out.push(&rest[i..i + prefix.len() + end]);
        rest = &tail[end..];
    }
    out
}

fn has_mapped_bg(tokens: &[&str]) -> bool {
    tokens.iter().any(|token| MAPPED_BG.contains(token))
}

#[test]
fn every_dialog_control_surface_binds_the_texture_triad() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/dialogs");
    let mut files: Vec<_> = std::fs::read_dir(&ui_dir)
        .unwrap_or_else(|e| panic!("读 {}: {e}", ui_dir.display()))
        .map(|entry| entry.expect("dialogs 目录项").path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("slint"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "dialogs 目录里没有 .slint 文件");
    let mut failures = Vec::new();
    for path in files {
        let file = path.file_name().and_then(|n| n.to_str()).expect("文件名");
        let src =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读 {}: {e}", path.display()));
        for (line, body) in backgrounds(&src) {
            let tokens = bg_tokens(&body);
            for token in &tokens {
                if !MAPPED_BG.contains(token) && !EXEMPT_BG.contains(token) {
                    failures.push(format!(
                        "{file}:{line}: 未登记的背景令牌 {token}（不认识不得静默放过）: {body}"
                    ));
                }
            }
            if has_mapped_bg(&tokens) && !body.contains("Tokens.texture-physical") {
                failures.push(format!("{file}:{line}: 控件面漏接质感三元: {body}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "对话框控件面漏接质感三元（physical 会掉回平色）:\n{}",
        failures.join("\n")
    );
}
