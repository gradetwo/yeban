//! 用户可见英文错误文案的美式拼写门禁。
//!
//! 只拦「引号紧跟英式词 + 空白」这种英文文案起始形态，以及 `#[error(...)]`
//! 属性里的英式词；`unrecognisedParams` / `unrecognisedEffectParam` 这类
//! 已发布契约标识符不是错误文案，不在本门禁范围内。

use std::path::{Path, PathBuf};

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).expect("读取源码目录");
    for entry in entries {
        let entry = entry.expect("读取目录项");
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn starts_british_word(rest: &str) -> bool {
    ["unrecognised", "normalised"].iter().any(|word| {
        rest.starts_with(word)
            && rest[word.len()..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
    })
}

fn violations(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        for (idx, _) in line.match_indices('"') {
            if starts_british_word(&line[idx + 1..]) {
                found.push((line_no + 1, line.trim().to_owned()));
            }
        }
        if line.contains("#[error(")
            && (line.contains("unrecognised") || line.contains("normalised"))
        {
            found.push((line_no + 1, line.trim().to_owned()));
        }
    }
    found.sort();
    found.dedup();
    found
}

#[test]
fn user_facing_english_errors_are_american_spelling() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates_dir = crate_dir.join("../..").join("crates");
    let mut files = Vec::new();
    collect_rs(&crates_dir, &mut files);
    assert!(!files.is_empty(), "门禁没有扫到任何源码文件");

    let mut bad = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).expect("读取源码文件");
        for (line_no, line) in violations(&text) {
            bad.push(format!("{}:{}: {}", file.display(), line_no, line));
        }
    }
    assert!(
        bad.is_empty(),
        "用户可见英文错误文案必须使用美式拼写（unrecognized / normalized）；\
         契约标识符如 unrecognisedParams 不受此门禁约束。违规:\n{}",
        bad.join("\n")
    );
}
