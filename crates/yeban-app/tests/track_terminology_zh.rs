//! track 中文术语统一判据（ISS-MX3XCHXR-41B1B7 / T-FIX-2003351）。
//!
//! 产品口径：`@tr(...)` 里 track 对象一律叫「轨道」，不再叫「音轨」。
//! 「音轨」只在确属独立概念（音频轨 audio track）时可保留；本仓库当前
//! 没有这样的 UI 文案，故判据为 **@tr 字面「音轨」零命中**。
//!
//! 三层，各自能独立变红：
//! | # | 判据 | 观测面 |
//! | :-- | :--- | :--- |
//! | ① | 全部 `.slint` 的 `@tr` msgid 中字面「音轨」零命中；命中则点名 文件:行号 + 原文 | `.slint` 源码文本 |
//! | ② | `arrangement.slint` / `lower_dock.slint` / `left_panel.slint` 三文件内部不得同时出现「音轨」与「轨道」（内部混用）；各自只许出现「轨道」 | 三份 `.slint` |
//! | ③ | 判据自身的合成变异自检：喂一段含 `@tr("添加新音轨")` 的合成源码，①必须当场红；改走 `@tr("添加新轨道")` 后放行 | 本文件检查函数 |
//!
//! 范围外（不在本判据观测面）：Rust 侧宿主 `eprintln!` / 常量里的「音轨」
//! （诊断类文案，按 i18n 口径不翻译）、测试断言消息文本、`.slint` 注释。
//! 这些在回执里响亮登记，不静默略过。

use std::path::{Path, PathBuf};

/// 逐行扫 `@tr("...")`，返回 (行号, msgid)；常量字符串，不解析 Slint 语义。
fn tr_msgids_with_lines(source: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (idx, line) in source.lines().enumerate() {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i + 4 <= bytes.len() {
            if &bytes[i..i + 4] == b"@tr(" && bytes[i + 4] == b'"' {
                // 先找闭合引号（记录转义位置），再按 UTF-8 字节区间一次性解码，
                // ⛔ 不逐字节 `as char`——中文是多字节，逐字节转会产生假阴性。
                let mut j = i + 5;
                let mut escaped = false;
                let mut close = None;
                while j < bytes.len() {
                    let c = bytes[j];
                    if escaped {
                        escaped = false;
                    } else if c == b'\\' {
                        escaped = true;
                    } else if c == b'"' {
                        close = Some(j);
                        break;
                    }
                    j += 1;
                }
                let end = close.unwrap_or(bytes.len());
                let raw =
                    std::str::from_utf8(&bytes[i + 5..end]).expect("@tr 字面量须为合法 UTF-8");
                let value = raw.replace("\\\"", "\"").replace("\\\\", "\\");
                out.push((idx + 1, value));
                i = end + 1;
            } else {
                i += 1;
            }
        }
    }
    out
}

fn slint_files() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut files = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("读 ui 目录失败 {}: {e}", dir.display()))
            .map(|e| e.expect("ui 目录项").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "slint") {
                let name = path
                    .strip_prefix(&root)
                    .expect("ui 子路径")
                    .to_string_lossy()
                    .replace('\\', "/");
                let content = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()));
                files.push((format!("ui/{name}"), content));
            }
        }
    }
    files.sort();
    files
}

/// 判据 ① 的检查函数（纯函数，供变异自检复用）。返回违规清单。
fn unified_term_violations(files: &[(String, String)]) -> Vec<String> {
    let mut v = Vec::new();
    for (name, source) in files {
        for (line, msgid) in tr_msgids_with_lines(source) {
            if msgid.contains("音轨") {
                v.push(format!("{name}:{line}: @tr(\"{msgid}\")"));
            }
        }
    }
    v
}

/// 判据 ② 的检查函数：三文件内部「音轨」与「轨道」不得并存。
fn mixed_term_violations(files: &[(String, String)]) -> Vec<String> {
    let targets = [
        "ui/arrangement.slint",
        "ui/lower_dock.slint",
        "ui/left_panel.slint",
    ];
    let mut v = Vec::new();
    for (name, source) in files {
        if targets.contains(&name.as_str()) {
            let has_yin = source.contains("音轨");
            let has_gui = source.contains("轨道");
            if has_yin && has_gui {
                v.push(format!("{name}: 同时出现「音轨」与「轨道」（内部混用）"));
            }
        }
    }
    v
}

#[test]
fn no_yinzhui_in_tr_msgids() {
    let files = slint_files();
    let v = unified_term_violations(&files);
    assert!(
        v.is_empty(),
        "@tr 里仍有「音轨」（track 对象须统一为「轨道」）:\n{}",
        v.join("\n")
    );
}

#[test]
fn three_files_not_mixing_terms() {
    let files = slint_files();
    let v = mixed_term_violations(&files);
    assert!(
        v.is_empty(),
        "arrangement/lower_dock/left_panel 内部术语混用:\n{}",
        v.join("\n")
    );
}

#[test]
fn checker_catches_synthetic_yinzhui_mutation() {
    // 变异：喂一段含旧术语的源码，判据 ① 必须当场红。
    let bad = vec![(
        "ui/synthetic.slint".to_owned(),
        "text: @tr(\"添加新音轨\");".to_owned(),
    )];
    let v = unified_term_violations(&bad);
    assert_eq!(v.len(), 1, "合成「音轨」变异必须被判据 ① 抓住: {v:?}");
    assert!(v[0].contains("添加新音轨"), "必须点名违规 msgid: {v:?}");

    // 改走新术语后必须放行。
    let good = vec![(
        "ui/synthetic.slint".to_owned(),
        "text: @tr(\"添加新轨道\");".to_owned(),
    )];
    assert!(
        unified_term_violations(&good).is_empty(),
        "改成「轨道」后判据 ① 必须放行"
    );

    // 判据 ② 的合成变异：同一文件内两种叫法并存 ⇒ 红。
    let mixed = vec![(
        "ui/lower_dock.slint".to_owned(),
        "@tr(\"静音此音轨\") @tr(\"静音此轨道\")".to_owned(),
    )];
    assert_eq!(
        mixed_term_violations(&mixed).len(),
        1,
        "合成内部混用变异必须被判据 ② 抓住"
    );
}
