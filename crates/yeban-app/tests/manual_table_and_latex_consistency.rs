//! T-FIX-2005114：manual 表格守卫与 manual-latex 前言一致性守卫。
//!
//! 两半：
//!
//! 1. `docs/manual/*.md` 在代码围栏外不得出现 Markdown 表格行。应用内
//!    阅读器是行渲染器（`manual.rs` 的渲染子集：标题 / `- ` 列表 / 普通段落 /
//!    代码围栏），`docs/manual/README.md` 明文“不支持表格与图片”。围栏内的
//!    `|` 是代码原文，不算表格（05 参数表即以围栏形式保留内容）。
//!
//! 2. `docs/manual-latex` 五册前言一致：每册每语 `main.tex` 的 `\date` 非空
//!    且等于本语 2026 年 12 月表述；`\author` 为 Yeban（ko 为本地化 예반）；
//!    `\input` 章节清单等于 en 参考。唯一的已知例外是 user-guide/ja 有意
//!    多出的 `chapters/ch01-sample`（样章：執筆規約，ja/main.tex:2 注释明言）。
//!
//! 日期按语钉死是故意的：下次改月必须九语同改，响亮失败而非悄悄漂移
//! （本次缺陷正是悄悄漂移的产物：4 册空日期、music-theory 11 月、ja 12 月）。

use std::collections::BTreeSet;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn manual_dir() -> PathBuf {
    repo_root().join("docs").join("manual")
}

fn latex_dir() -> PathBuf {
    repo_root().join("docs").join("manual-latex")
}

/// 抽取 `\cmd{...}` 的花括号内容；无该命令返回 None。
fn brace_arg(text: &str, cmd: &str) -> Option<String> {
    let pat = format!("\\{cmd}{{");
    let start = text.find(&pat)? + pat.len();
    let end = text[start..].find('}')? + start;
    Some(text[start..end].to_owned())
}

/// 抽取全部 `\input{...}` 目标。
fn input_targets(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(pos) = rest.find("\\input{") {
        let start = pos + "\\input{".len();
        if let Some(end) = rest[start..].find('}') {
            out.insert(rest[start..start + end].to_owned());
            rest = &rest[start + end + 1..];
        } else {
            break;
        }
    }
    out
}

#[test]
fn manual_docs_contain_no_markdown_tables_outside_code_fences() {
    let dir = manual_dir();
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("docs/manual 必须在仓里")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "md").unwrap_or(false))
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "docs/manual 下必须有 .md 文件");

    let mut violations: Vec<String> = Vec::new();
    for path in &entries {
        let text =
            std::fs::read_to_string(path).unwrap_or_else(|_| panic!("{} 必须可读", path.display()));
        let mut in_fence = false;
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if !in_fence && trimmed.starts_with('|') {
                violations.push(format!(
                    "{}:{}: {}",
                    path.file_name().unwrap().to_string_lossy(),
                    idx + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "docs/manual 含围栏外 Markdown 表格行（README 口径：阅读器不支持表格）：\n{}",
        violations.join("\n")
    );
}

/// 本语 2026 年 12 月的表述；沿用各语 music-theory 11 月表述只换月。
fn expected_date(lang: &str) -> &'static str {
    match lang {
        "de" => "Dezember 2026",
        "en" => "December 2026",
        "es" => "diciembre de 2026",
        "fr" => "Décembre 2026",
        "ja" => "2026 年 12 月",
        "ko" => "2026년 12월",
        "pt-BR" => "December 2026",
        "ru" => "December 2026",
        "zh" => "2026 年 12 月",
        _ => panic!("未登记语言 {lang} 的期望日期"),
    }
}

fn expected_author(lang: &str) -> &'static str {
    match lang {
        "ko" => "예반",
        _ => "Yeban",
    }
}

#[test]
fn manual_latex_front_matter_is_consistent_across_volumes_and_languages() {
    const VOLUMES: [&str; 5] = [
        "arrangement",
        "instruments",
        "mixing",
        "music-theory",
        "user-guide",
    ];
    let base = latex_dir();
    let mut violations: Vec<String> = Vec::new();

    for volume in VOLUMES {
        let vol_dir = base.join(volume);
        let mut lang_dirs: Vec<_> = std::fs::read_dir(&vol_dir)
            .unwrap_or_else(|_| panic!("{volume} 必须在仓里"))
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        lang_dirs.sort();

        // en 为章节清单参考。
        let en_main = std::fs::read_to_string(vol_dir.join("en").join("main.tex"))
            .expect("每册必须有 en/main.tex");
        let en_inputs = input_targets(&en_main);

        for lang_dir in &lang_dirs {
            let lang = lang_dir.file_name().unwrap().to_string_lossy().into_owned();
            let main_path = lang_dir.join("main.tex");
            if !main_path.exists() {
                continue;
            }
            let text = std::fs::read_to_string(&main_path)
                .unwrap_or_else(|_| panic!("{} 必须可读", main_path.display()));
            let tag = format!("{volume}/{lang}");

            match brace_arg(&text, "date") {
                Some(d) if d == expected_date(&lang) => {}
                Some(d) => violations.push(format!(
                    "{tag}: \\date 须为 {:?}，实为 {:?}",
                    expected_date(&lang),
                    d
                )),
                None => violations.push(format!("{tag}: 缺 \\date")),
            }
            match brace_arg(&text, "author") {
                Some(a) if a == expected_author(&lang) => {}
                Some(a) => violations.push(format!(
                    "{tag}: \\author 须为 {:?}，实为 {:?}",
                    expected_author(&lang),
                    a
                )),
                None => violations.push(format!("{tag}: 缺 \\author")),
            }

            let inputs = input_targets(&text);
            let missing: Vec<_> = en_inputs.difference(&inputs).collect();
            let extra: Vec<_> = inputs.difference(&en_inputs).collect();
            // user-guide/ja 的 ch01-sample 是有意的样章（ja/main.tex:2 注释）。
            let extra_allowed = volume == "user-guide"
                && lang == "ja"
                && extra.len() == 1
                && extra[0] == "chapters/ch01-sample";
            if !missing.is_empty() {
                violations.push(format!(
                    "{tag}: 章节清单比 en 少 {:?}",
                    missing.iter().map(|s| s.as_str()).collect::<Vec<_>>()
                ));
            }
            if !extra.is_empty() && !extra_allowed {
                violations.push(format!(
                    "{tag}: 章节清单比 en 多 {:?}",
                    extra.iter().map(|s| s.as_str()).collect::<Vec<_>>()
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "manual-latex 五册前言不一致：\n{}",
        violations.join("\n")
    );
}
