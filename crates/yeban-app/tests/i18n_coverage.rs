//! i18n 覆盖门禁（T-FIX-2016210 / ISS-MXGT4JV4-5AAB00）：用户可见的源串必须出现在
//! **每一份**词表里。
//!
//! 抽取三个来源（与运行期真正查表的入口一一对应）：
//! - `ui/**/*.slint` 的 `@tr("…")`
//! - `src/**/*.rs` 的 `tr!("…")` / `trf!("…" …)` / `etr!("…" …)`（含 `crate::` 前缀）
//! - `src/**/*.rs` 的 `tr_in(lang, "…")` / `trf_in(lang, "…", args)`：动态查表的字面量首参
//!   （语言值是首位实参，字面量紧随其后；T-FIX-2016669 纳入口径）
//!
//! 与 `translations/<lang>/LC_MESSAGES/yeban-app.po` 的 `msgid` 集合比对：任何一条源串
//! 缺任何一语言 ⇒ 判据红，并逐条列出「哪条 msgid 缺在哪 8 语言里」。
//!
//! 同时守**未译**：源串含 CJK 时，`msgstr` 与 `msgid` 逐字相同即红（登记齐全不等于
//! 译出；新增未译条目不得静默入表）。确有合法逐字相同者必须逐条登记并写理由。
//! 并守**非空译文**：除文件头外，八语每条词目的 `msgstr` 不得为空或纯空白。
//! 并守**PO 语法边界**：当前解析器不支持的 `#, fuzzy`、`msgid_plural`、`msgstr[n]`
//! 必须响亮拒绝，不能静默当成普通词条误判。
//!
//! 还守**占位符一致**：每条 `msgstr` 的 Rust 格式占位符多重集必须与 `msgid` 一致
//! （只允许语序重排，不允许增删/改写；`{{`/`}}` 为字面花括号，不算占位符）。
//!
//! 方向说明：本门禁查缺登（源串 → 词表）与 CJK 未译；词表里多出来的旧条目不在
//! 门禁范围（清理旧条目是另一类工作，混进来会让每次删除文案都要改 8 份表）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const LANGS: [&str; 8] = [
    "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// 收集目录下所有扩展名匹配的文件（递归）。
fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

/// 从一个字符串字面量的**开引号之后**读到闭引号；`\n`/`\t`/`\r`/`\"`/`\\` 按 Rust 语义解码。
fn read_literal(chars: &mut std::str::Chars<'_>) -> Option<String> {
    let mut out = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                // Rust 的续行：`\` 后直接换行（兼容 LF 与 Windows CRLF），换行与下一行缩进都被吃掉。
                '\n' | '\r' => {
                    let mut peek = chars.clone();
                    while let Some(c) = peek.next() {
                        if c.is_whitespace() {
                            *chars = peek.clone();
                        } else {
                            break;
                        }
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
}

/// 在源码里找所有调用点紧随的字符串字面量。
fn msgids_in_source(path: &Path, tokens: &[&str]) -> BTreeSet<String> {
    let Ok(raw_src) = std::fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    // 与 rustc 词法分析器同口径：源码里的 CRLF 在解析字面量前归一为 LF（Windows `core.autocrlf=true`）。
    let src = raw_src.replace("\r\n", "\n");
    let mut found = BTreeSet::new();
    for token in tokens {
        for (at, _) in src.match_indices(token) {
            // 拒绝 `include_str!(` 这类「函数名尾巴恰好是 tr!(」的假调用点。
            if src[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            if let Some(literal) = first_literal_arg(&src[at + token.len()..]) {
                found.insert(literal);
            }
        }
    }
    found
}

/// 第 `index` 个字符的字节偏移（越界取串尾）：把字符位置换算成可以切片的字节位置。
fn byte_at(s: &str, index: usize) -> usize {
    s.char_indices()
        .nth(index)
        .map_or(s.len(), |(byte, _)| byte)
}

/// 取一次调用里**第一个字符串字面量实参**：`tr!("…")` / `@tr("…")` 的字面量就在首位，
/// `tr_in(lang, "…")` / `trf_in(lang, "…", args)` 的首位是语言值，跳到下一个实参再取。
/// 实参不是字面量（常量、标识符间接引用）时继续往后看；整串没有字面量就返回 `None`
/// —— 这类调用点靠各自的 `*_MSGID` 常量登记，门禁不强行重构调用点。
fn first_literal_arg(rest: &str) -> Option<String> {
    let chars: Vec<char> = rest.chars().collect();
    let mut depth = 0usize;
    let mut at_arg_start = true;
    for (i, ch) in chars.iter().enumerate() {
        match *ch {
            '(' | '[' | '{' => {
                depth += 1;
                at_arg_start = false;
            }
            ')' | ']' | '}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                at_arg_start = false;
            }
            // 顶层逗号：下一个实参开始。
            ',' if depth == 0 => at_arg_start = true,
            c if c.is_whitespace() => {}
            '"' if at_arg_start => return read_literal(&mut rest[byte_at(rest, i + 1)..].chars()),
            'r' if at_arg_start && chars.get(i + 1) == Some(&'"') => {
                return read_literal(&mut rest[byte_at(rest, i + 2)..].chars());
            }
            _ => at_arg_start = false,
        }
    }
    None
}

/// 按 PO 语法解码一个已拼好续行的 `msgid`：`\n`/`\t`/`\r`/`\"`/`\\`。
fn unescape_po(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 一条 `.po` 词条（解码后的 `msgid` / `msgstr`；略过文件头空 `msgid`）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CatalogEntry {
    msgid: String,
    msgstr: String,
}

/// 一份 `.po` 里按出现顺序的全部词条（含续行拼接；跳过文件头那条空 `msgid`）。
///
/// 保留重复：同一条 `msgid` 出现两次时译文取哪条全看顺序，所以「集合里有没有」
/// 之外还要能数出「出现几次」。缺登、重复与未译共用这一套解析，不另写第二套。
fn catalog_entries(path: &Path) -> Vec<CatalogEntry> {
    #[derive(PartialEq)]
    enum Slot {
        None,
        Msgid,
        Msgstr,
    }
    fn finish(raw_id: &mut String, raw_str: &mut String, out: &mut Vec<CatalogEntry>) {
        if !raw_id.is_empty() {
            out.push(CatalogEntry {
                msgid: unescape_po(raw_id),
                msgstr: unescape_po(raw_str),
            });
        }
        raw_id.clear();
        raw_str.clear();
    }
    let text = std::fs::read_to_string(path).expect("读词表");
    let mut entries: Vec<CatalogEntry> = Vec::new();
    let mut slot = Slot::None;
    let mut msgid = String::new();
    let mut msgstr = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("msgid \"") {
            finish(&mut msgid, &mut msgstr, &mut entries);
            slot = Slot::Msgid;
            msgid.push_str(rest.strip_suffix('"').unwrap_or(rest));
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgstr \"") {
            slot = Slot::Msgstr;
            msgstr.push_str(rest.strip_suffix('"').unwrap_or(rest));
            continue;
        }
        if line.starts_with("msgstr") {
            slot = Slot::Msgstr;
            continue;
        }
        if let Some(rest) = line.strip_prefix('"') {
            let piece = rest.strip_suffix('"').unwrap_or(rest);
            match slot {
                Slot::Msgid => msgid.push_str(piece),
                Slot::Msgstr => msgstr.push_str(piece),
                Slot::None => {}
            }
            continue;
        }
        if line.trim().is_empty() {
            slot = Slot::None;
        }
    }
    finish(&mut msgid, &mut msgstr, &mut entries);
    entries
}

/// 一份 `.po` 里按出现顺序的全部 `msgid`。
fn catalog_msgid_occurrences(path: &Path) -> Vec<String> {
    catalog_entries(path)
        .into_iter()
        .map(|entry| entry.msgid)
        .collect()
}

/// 一份 `.po` 里的全部 `msgid` 集合（覆盖门禁只关心有没有）。
fn catalog_msgids(path: &Path) -> BTreeSet<String> {
    catalog_msgid_occurrences(path).into_iter().collect()
}

/// 出现不止一次的 `msgid`，按次数降序、同数按字典序，便于判据逐条报出。
fn repeated_msgids(ids: &[String]) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for id in ids {
        *counts.entry(id.as_str()).or_insert(0) += 1;
    }
    let mut repeated: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(id, count)| (id.to_owned(), count))
        .collect();
    repeated.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    repeated
}

/// 源串是否含汉字（CJK Unified Ideographs 及扩展/兼容区）。
fn contains_cjk(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
        )
    })
}

/// 合法 `msgstr == msgid` 的逐条豁免：(语言, msgid, 理由)。
/// 只允许专名等确实不该翻译的条目；不得整表豁免或设基线。当前无此类条目。
const IDENTICAL_CJK_ALLOWLIST: &[(&str, &str, &str)] = &[];

/// 找出一份词表里「源串含 CJK 且 `msgstr` 与 `msgid` 逐字相同」的未译条目。
fn untranslated_cjk_entries(
    entries: &[CatalogEntry],
    allowlist: &[(&str, &str, &str)],
    lang: &str,
) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.msgstr == entry.msgid && contains_cjk(&entry.msgid))
        .filter(|entry| {
            !allowlist.iter().any(|(entry_lang, msgid, reason)| {
                *entry_lang == lang && *msgid == entry.msgid && !reason.trim().is_empty()
            })
        })
        .map(|entry| entry.msgid.clone())
        .collect()
}

/// 从 Rust 格式串提取占位符多重集：占位符按原文整段保留（含花括号，
/// 如 `{}` / `{0}` / `{name}` / `{text:?}` / `{:+}`），`{{` / `}}` 是字面
/// 花括号、不算占位符；未闭合或未配对的裸花括号响亮报错，不静默忽略。
fn placeholder_multiset(template: &str) -> Result<BTreeMap<&str, usize>, String> {
    let mut counts = BTreeMap::new();
    let mut chars = template.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        match ch {
            '{' => {
                if chars.peek().is_some_and(|(_, next)| *next == '{') {
                    chars.next();
                    continue;
                }
                let mut end = None;
                for (byte, inner) in chars.by_ref() {
                    match inner {
                        '}' => {
                            end = Some(byte + inner.len_utf8());
                            break;
                        }
                        '{' => {
                            return Err(format!("占位符内出现未转义 `{{`（字节偏移 {byte}）"));
                        }
                        _ => {}
                    }
                }
                let Some(end) = end else {
                    return Err(format!("未闭合的 `{{`（字节偏移 {start}）"));
                };
                *counts.entry(&template[start..end]).or_insert(0) += 1;
            }
            '}' => {
                if chars.peek().is_some_and(|(_, next)| *next == '}') {
                    chars.next();
                    continue;
                }
                return Err(format!("未配对的 `}}`（字节偏移 {start}）"));
            }
            _ => {}
        }
    }
    Ok(counts)
}

/// 多重集的人类可读形态（按占位符字典序，始终带次数）。
fn format_placeholder_multiset(counts: &BTreeMap<&str, usize>) -> String {
    use std::fmt::Write;
    let mut out = String::from("[");
    for (index, (placeholder, count)) in counts.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        write!(&mut out, "{placeholder}×{count}").expect("writing to String cannot fail");
    }
    out.push(']');
    out
}

/// 占位符检查结果：差异条目（逐条可读消息）与带占位符的条目数（反空虚）。
struct PlaceholderCheck {
    failures: Vec<String>,
    entries_with_placeholders: usize,
}

/// 找出一份词表里 `msgstr` 与 `msgid` 占位符多重集不一致（含格式非法）的条目。
fn placeholder_mismatches(entries: &[CatalogEntry], lang: &str) -> PlaceholderCheck {
    let mut check = PlaceholderCheck {
        failures: Vec::new(),
        entries_with_placeholders: 0,
    };
    for entry in entries {
        let msgid = placeholder_multiset(&entry.msgid);
        let msgstr = placeholder_multiset(&entry.msgstr);
        if matches!(&msgid, Ok(counts) if !counts.is_empty()) {
            check.entries_with_placeholders += 1;
        }
        match (msgid, msgstr) {
            (Ok(msgid), Ok(msgstr)) if msgid == msgstr => {}
            (Ok(msgid), Ok(msgstr)) => check.failures.push(format!(
                "{lang}: 占位符不一致 msgid={:?}；msgid 占位符={}；msgstr 占位符={}",
                entry.msgid,
                format_placeholder_multiset(&msgid),
                format_placeholder_multiset(&msgstr),
            )),
            (msgid, msgstr) => {
                let describe = |placed: Result<BTreeMap<&str, usize>, String>| match placed {
                    Ok(counts) => format!("合法 {}", format_placeholder_multiset(&counts)),
                    Err(error) => format!("非法（{error}）"),
                };
                check.failures.push(format!(
                    "{lang}: 占位符格式非法 msgid={:?}；msgid 占位符 {}；msgstr 占位符 {}",
                    entry.msgid,
                    describe(msgid),
                    describe(msgstr),
                ));
            }
        }
    }
    check
}

/// 占位符一致性门禁（ISS-MY998T6C-7EC1F1）：八语词表每条译文的 Rust 格式
/// 占位符多重集必须与 msgid 一致（只允许语序重排，不允许增删/改写占位符），
/// 差异逐条列出语言、msgid 与两侧占位符多重集；`{{ }}` 字面花括号不算占位符。
#[test]
fn placeholder_multisets_match_msgid_in_every_catalog() {
    let root = manifest_dir();
    let mut failures: Vec<String> = Vec::new();
    let mut counts: Vec<String> = Vec::new();
    let mut checked = 0usize;
    let mut with_placeholders = 0usize;
    for lang in LANGS {
        let path = root.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let entries = catalog_entries(&path);
        checked += entries.len();
        let check = placeholder_mismatches(&entries, lang);
        with_placeholders += check.entries_with_placeholders;
        counts.push(format!("{lang}={}", check.failures.len()));
        failures.extend(check.failures);
    }
    assert!(
        checked > 1000 && with_placeholders > 1000,
        "八语词表只解析出 {checked} 条、其中带占位 {with_placeholders} 条 —— 判据可能失效，不能当绿"
    );
    println!(
        "i18n-placeholders: checked={checked} with_placeholders={with_placeholders} {}",
        counts.join(" ")
    );
    if !failures.is_empty() {
        panic!(
            "i18n 占位符门禁红：{} 条（{}）\n{}",
            failures.len(),
            counts.join(" "),
            failures.join("\n")
        );
    }
}

/// 判据自检：漏写/改写/多写占位符必须红，纯重排与 `{{ }}` 字面花括号必须绿。
#[test]
fn placeholder_gate_checks_red_and_green_inputs() {
    let entry = |msgid: &str, msgstr: &str| CatalogEntry {
        msgid: msgid.to_owned(),
        msgstr: msgstr.to_owned(),
    };
    let check = placeholder_mismatches(
        &[
            entry("缺少 {} 和 {0}", "缺少 {0}"),
            entry("实际收到 {text:?}", "实际收到 {}"),
            entry("参数 {}", "参数 {} {}"),
            entry("{0} / {} / {text:?}", "{text:?} / {} / {0}"),
            entry("字面 {{text}} 和 {{}}：{}", "字面 {{}} 和 {{text}}：{}"),
        ],
        "xx-XX",
    );
    assert_eq!(check.entries_with_placeholders, 5);
    let failures = check.failures;
    assert_eq!(failures.len(), 3, "{failures:#?}");
    assert!(
        failures.iter().any(|failure| {
            failure.contains("xx-XX")
                && failure.contains("缺少 {} 和 {0}")
                && failure.contains("msgid 占位符=[{0}×1, {}×1]")
                && failure.contains("msgstr 占位符=[{0}×1]")
        }),
        "漏写占位符必须逐条列出语言、msgid 与两侧多重集：{failures:#?}"
    );
    assert!(
        failures.iter().any(|failure| {
            failure.contains("实际收到 {text:?}")
                && failure.contains("{text:?}×1")
                && failure.contains("msgstr 占位符=[{}×1]")
        }),
        "改写占位符必须红：{failures:#?}"
    );
    assert!(
        failures.iter().any(|failure| {
            failure.contains("参数 {}")
                && failure.contains("msgid 占位符=[{}×1]")
                && failure.contains("msgstr 占位符=[{}×2]")
        }),
        "多写占位符必须红：{failures:#?}"
    );
}

/// 判据自检：Rust 转义花括号与未闭合/未配对花括号的口径。
#[test]
fn placeholder_parser_handles_escaped_and_malformed_braces() {
    assert!(placeholder_multiset("{{}} 与 {{name}}").unwrap().is_empty());
    assert_eq!(
        placeholder_multiset("{{}} {} {{{}}} {0} {text:?}")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        vec![("{0}", 1), ("{text:?}", 1), ("{}", 2)]
    );
    assert!(placeholder_multiset("裸 {").unwrap_err().contains("未闭合"));
    assert!(placeholder_multiset("裸 }").unwrap_err().contains("未配对"));
    assert!(
        placeholder_multiset("{a{b}")
            .unwrap_err()
            .contains("未转义")
    );
}

/// 未译门禁（T-FIX-2020373 / ISS-MY965DND-D1A636）：八语词表里源串含 CJK 的条目
/// 不得以 `msgstr == msgid` 冒充已译；allowlist 条目必须逐条存在且有理由。
#[test]
fn no_untranslated_cjk_msgid_in_any_catalog() {
    let root = manifest_dir();
    let mut failures: Vec<String> = Vec::new();
    let mut counts: Vec<String> = Vec::new();
    for lang in LANGS {
        let path = root.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let entries = catalog_entries(&path);
        let untranslated = untranslated_cjk_entries(&entries, IDENTICAL_CJK_ALLOWLIST, lang);
        counts.push(format!("{lang}={}", untranslated.len()));
        for msgid in &untranslated {
            failures.push(format!("{lang}: 未译 msgid「{msgid}」"));
        }
        for (entry_lang, msgid, reason) in IDENTICAL_CJK_ALLOWLIST {
            if *entry_lang != lang {
                continue;
            }
            if reason.trim().is_empty() {
                failures.push(format!("{lang}: allowlist「{msgid}」缺理由"));
            }
            let Some(entry) = entries.iter().find(|entry| entry.msgid == *msgid) else {
                failures.push(format!("{lang}: allowlist 条目「{msgid}」不在词表里"));
                continue;
            };
            if !(entry.msgstr == entry.msgid && contains_cjk(&entry.msgid)) {
                failures.push(format!(
                    "{lang}: allowlist 条目「{msgid}」已非未译，删除过期豁免"
                ));
            }
        }
    }
    println!("i18n-untranslated: {}", counts.join(" "));
    if !failures.is_empty() {
        panic!(
            "i18n 未译门禁红：{} 条（{}）\n{}",
            failures.len(),
            counts.join(" "),
            failures.join("\n")
        );
    }
}

/// 判据自检：CJK 逐字相等被咬住，非 CJK 旧条目与真实译文不误报，显式 allowlist 生效。
#[test]
fn untranslated_cjk_gate_checks_equal_source_and_allowlist() {
    let entries = vec![
        CatalogEntry {
            msgid: "音频文件".to_owned(),
            msgstr: "音频文件".to_owned(),
        },
        CatalogEntry {
            msgid: "Plugin".to_owned(),
            msgstr: "Plugin".to_owned(),
        },
        CatalogEntry {
            msgid: "夜半".to_owned(),
            msgstr: "夜半".to_owned(),
        },
        CatalogEntry {
            msgid: "轨道".to_owned(),
            msgstr: "Track".to_owned(),
        },
    ];
    assert_eq!(
        untranslated_cjk_entries(&entries, &[], "en-US"),
        vec!["音频文件".to_owned(), "夜半".to_owned()]
    );
    assert_eq!(
        untranslated_cjk_entries(&entries, &[("ja-JP", "夜半", "proper noun")], "ja-JP"),
        vec!["音频文件".to_owned()]
    );
    assert_eq!(
        untranslated_cjk_entries(&entries, &[("en-US", "夜半", "proper noun")], "ja-JP"),
        vec!["音频文件".to_owned(), "夜半".to_owned()]
    );
    assert_eq!(
        untranslated_cjk_entries(&entries, &[("en-US", "夜半", "  ")], "en-US"),
        vec!["音频文件".to_owned(), "夜半".to_owned()]
    );
}

/// 找出一份词表里 `msgstr` 为空或纯空白的非文件头词条，逐条返回可读错误。
fn empty_msgstr_entries(entries: &[CatalogEntry], lang: &str) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.msgstr.trim().is_empty())
        .map(|entry| format!("{lang}: 空译文 msgid「{}」", entry.msgid))
        .collect()
}

/// 空译文门禁：八语词表除文件头外的每条词目 `msgstr` 均不得为空或纯空白。
#[test]
fn non_header_msgstr_is_non_empty_in_all_eight_catalogs() {
    let root = manifest_dir();
    let mut failures: Vec<String> = Vec::new();
    let mut counts: Vec<String> = Vec::new();
    for lang in LANGS {
        let path = root.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let entries = catalog_entries(&path);
        let empty = empty_msgstr_entries(&entries, lang);
        counts.push(format!("{lang}={}", empty.len()));
        failures.extend(empty);
    }
    println!("i18n-nonempty-msgstr: {}", counts.join(" "));
    if !failures.is_empty() {
        panic!(
            "i18n 空译文门禁红：{} 条（{}）\n{}",
            failures.len(),
            counts.join(" "),
            failures.join("\n")
        );
    }
}

/// 找出一份 PO 文本中当前解析器不支持或会静默误判的构造，逐条带行号返回。
fn unsupported_po_constructs(text: &str) -> Vec<String> {
    let mut issues: Vec<String> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        let trimmed = line.trim_start();
        if let Some(flags) = trimmed.strip_prefix("#,")
            && flags.split(',').any(|flag| flag.trim() == "fuzzy")
        {
            issues.push(format!(
                "line {line_no}: fuzzy 标记（gettext 会忽略该译文）"
            ));
        }
        if trimmed.starts_with("msgid_plural ") {
            issues.push(format!("line {line_no}: 复数形式 msgid_plural 未受支持"));
        }
        if trimmed.starts_with("msgstr[") {
            issues.push(format!("line {line_no}: 复数译文 msgstr[n] 未受支持"));
        }
    }
    issues
}

/// PO 语法边界门禁：八语词表不得出现解析器尚未支持的 fuzzy / 复数构造。
#[test]
fn catalogs_use_no_unsupported_po_constructs() {
    let root = manifest_dir();
    let mut failures: Vec<String> = Vec::new();
    for lang in LANGS {
        let path = root.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let text = std::fs::read_to_string(&path).expect("读词表");
        for issue in unsupported_po_constructs(&text) {
            failures.push(format!("{lang}: {issue}"));
        }
    }
    if !failures.is_empty() {
        panic!(
            "i18n PO 语法门禁红：{} 条不支持构造\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

/// 空译文门禁自检：正常译文放行，空串与纯空白逐条报错。
#[test]
fn empty_msgstr_gate_checks_empty_and_whitespace() {
    let entries = vec![
        CatalogEntry {
            msgid: "Close".to_owned(),
            msgstr: "Schließen".to_owned(),
        },
        CatalogEntry {
            msgid: "Empty label".to_owned(),
            msgstr: String::new(),
        },
        CatalogEntry {
            msgid: "Blank label".to_owned(),
            msgstr: " \n\t ".to_owned(),
        },
    ];
    let failures = empty_msgstr_entries(&entries, "de-DE");
    assert_eq!(failures.len(), 2, "{failures:?}");
    assert!(failures[0].starts_with("de-DE:"));
    assert!(failures[0].contains("Empty label"));
    assert!(failures[1].contains("Blank label"));
    assert!(empty_msgstr_entries(&entries[..1], "de-DE").is_empty());
}

/// 判据自检：fuzzy 标记与 plural 行必须逐条带行号报出，普通词条零误报。
#[test]
fn po_construct_gate_reports_fuzzy_and_plural() {
    let text = "msgid \"one\"\nmsgid_plural \"many\"\nmsgstr[0] \"eins\"\nmsgstr[1] \"viele\"\n\n#, fuzzy\nmsgid \"Close\"\nmsgstr \"Schließen\"\n";
    let issues = unsupported_po_constructs(text);
    assert_eq!(issues.len(), 4, "{issues:?}");
    assert!(issues[0].contains("line 2") && issues[0].contains("msgid_plural"));
    assert!(issues[1].contains("line 3") && issues[1].contains("msgstr[n]"));
    assert!(issues[2].contains("line 4") && issues[2].contains("msgstr[n]"));
    assert!(issues[3].contains("line 6") && issues[3].contains("fuzzy"));
    assert!(unsupported_po_constructs("msgid \"One\"\nmsgstr \"Eins\"\n").is_empty());
}

#[test]
fn every_user_visible_msgid_is_in_all_eight_catalogs() {
    let root = manifest_dir();
    let mut slint_files = Vec::new();
    walk(&root.join("ui"), "slint", &mut slint_files);
    let mut rs_files = Vec::new();
    walk(&root.join("src"), "rs", &mut rs_files);

    let mut used: BTreeSet<String> = BTreeSet::new();
    for path in &slint_files {
        used.extend(msgids_in_source(path, &["@tr("]));
    }
    for path in &rs_files {
        used.extend(msgids_in_source(
            path,
            &["tr!(", "trf!(", "etr!(", "tr_in(", "trf_in("],
        ));
    }
    println!(
        "i18n-coverage: slint={} rs={} unique_msgids={}",
        slint_files.len(),
        rs_files.len(),
        used.len()
    );
    assert!(
        used.len() > 1000,
        "源串抽取只拿到 {} 条 —— 扫描规则失效了，门禁不能当绿",
        used.len()
    );

    let mut failures: Vec<String> = Vec::new();
    for lang in LANGS {
        let path = root.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let ids = catalog_msgids(&path);
        for msgid in &used {
            if !ids.contains(msgid) {
                failures.push(format!("{lang}: 缺 msgid「{msgid}」"));
            }
        }
    }
    if !failures.is_empty() {
        panic!(
            "i18n 覆盖门禁红：{} 条缺登\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

/// 裁决 4993 残余（T-FIX-2019320 后在册，源 T-FIX-2017262 附带）：「一条 msgid
/// 一份词表里恰好一次」必须全量成立，而不是只在那几条手写清单上成立。
///
/// 覆盖门禁 `every_user_visible_msgid_is_in_all_eight_catalogs` 用集合比对，同一条
/// msgid 写两遍（译文不同）会静默并成一条，运行期按 `parse_po` 的后写覆盖先写取值，
/// 于是「译错了」会伪装成「译对了」。这里逐份词表按出现次数计数，任何一条出现
/// 两次及以上都判红并列出次数，再由 `repeated_msgids_counts_every_occurrence`
/// 用构造输入证明判据本身咬得住。
#[test]
fn every_msgid_appears_exactly_once_in_each_catalog() {
    let root = manifest_dir();
    let mut failures: Vec<String> = Vec::new();
    let mut total = 0usize;
    for lang in LANGS {
        let path = root.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let ids = catalog_msgid_occurrences(&path);
        total += ids.len();
        for (msgid, count) in repeated_msgids(&ids) {
            failures.push(format!("{lang}: msgid「{msgid}」出现 {count} 次"));
        }
    }
    assert!(
        total > 1000,
        "八份词表只解析出 {total} 条 msgid —— 解析规则失效了，判据不能当绿"
    );
    if !failures.is_empty() {
        panic!(
            "词表出现重复 msgid：{} 条\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

/// 判据自检：`repeated_msgids` 必须按次数报出每一条重复项，且不误报唯一的条目。
#[test]
fn repeated_msgids_counts_every_occurrence() {
    let ids = vec![
        "甲".to_owned(),
        "乙".to_owned(),
        "甲".to_owned(),
        "丙".to_owned(),
        "乙".to_owned(),
        "甲".to_owned(),
    ];
    assert_eq!(
        repeated_msgids(&ids),
        vec![("甲".to_owned(), 3), ("乙".to_owned(), 2)]
    );
    assert!(repeated_msgids(&["丁".to_owned()]).is_empty());
}

#[test]
fn catalogs_reference_the_real_gate() {
    let gate = manifest_dir().join("tests/i18n_coverage.rs");
    assert!(gate.exists(), "门禁文件本身必须存在");
    for lang in LANGS {
        let path = manifest_dir().join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let text = std::fs::read_to_string(&path).expect("读词表");
        let head: String = text.lines().take(8).collect::<Vec<_>>().join("\n");
        assert!(
            head.contains("crates/yeban-app/tests/i18n_coverage.rs"),
            "{lang} 的词表头必须指向真实存在的门禁文件，实际表头：\n{head}"
        );
    }
}

#[test]
fn read_literal_handles_crlf_line_continuations() {
    let lf = "hello \\\n    world\"";
    let crlf = "hello \\\r\n    world\"";
    assert_eq!(
        read_literal(&mut lf.chars()).as_deref(),
        Some("hello world")
    );
    assert_eq!(
        read_literal(&mut crlf.chars()).as_deref(),
        Some("hello world")
    );
}

/// T-FIX-2020733（ISS-MYADV1TE-774732）：钢琴卷帘双击添加音符后属性为
/// 跟随轨道的单音被选中，状态行查「通道 跟随轨道（右键可改）」；en-US 与
/// ru-RU 词表曾把该 msgid 误写成「通道已到 0..=15 边界」告警，导致正常
/// 选中/添加后被误报为通道边界或音符不存在。此回归按语义与精确译文锁定。
#[test]
fn follow_track_channel_status_does_not_reuse_boundary_warning() {
    use yeban_app::cli::Language;
    use yeban_app::i18n::tr_in;

    const FOLLOW_TRACK: &str = "通道 跟随轨道（右键可改）";
    const BOUNDARY: &str = "通道已到 0..=15 边界（或音符已不存在）";
    for lang in Language::ALL {
        let follow = tr_in(lang, FOLLOW_TRACK);
        let boundary = tr_in(lang, BOUNDARY);
        assert!(
            !follow.contains("0..=15"),
            "{lang:?} 的跟随轨道状态不得复用通道边界告警：{follow}"
        );
        assert!(
            !follow.to_lowercase().contains("boundary")
                && !follow.to_lowercase().contains("no longer exists")
                && !follow.contains("не существует"),
            "{lang:?} 的跟随轨道状态不得含音符不存在/边界告警语义：{follow}"
        );
        assert_ne!(follow, boundary, "{lang:?} 的两条状态文案不得相同");
    }
    assert_eq!(
        tr_in(Language::EnUs, FOLLOW_TRACK),
        "Channel: follow track (right-click to change)"
    );
    assert_eq!(
        tr_in(Language::RuRu, FOLLOW_TRACK),
        "Канал: следовать за дорожкой (правый клик для изменения)"
    );
    assert_eq!(
        tr_in(Language::EnUs, BOUNDARY),
        "The channel has reached the 0..=15 limit (or the note no longer exists)"
    );
    assert!(tr_in(Language::RuRu, BOUNDARY).contains("0..=15"));
}

/// 裁决 4918（D1/D2）：MIDI 通道/设备状态行十条 msgid 在八语里都必须
/// **真的译出来**（非空、不等于源串），带占位的两条还要按参数渲染出值。
/// 只查「词表里有没有这条」是门禁，查「查表结果是不是译文」才是这条判据。
#[test]
fn midi_channel_and_device_status_terms_render_translated() {
    use yeban_app::cli::Language;
    use yeban_app::i18n::{tr_in, trf_in};

    const TERMS: [&str; 10] = [
        "先选中音符，再改通道",
        "通道已到 0..=15 边界（或音符已不存在）",
        "通道 {}（右键可改）",
        "通道 跟随轨道（右键可改）",
        "启动时钟",
        "发送时钟脉冲",
        "停止时钟",
        "MIDI 时钟发送失败（累计 {} 次）：{}；输出口按不在场处理",
        "无法确认 MIDI 输出设备「{}」：{}",
        "MIDI 输出设备「{}」已不在场，MIDI 时钟停止发送；重新接入后会自动重连",
    ];
    for lang in Language::ALL {
        if lang == Language::ZhCn {
            for term in TERMS {
                assert_eq!(tr_in(lang, term), term, "中文源串必须原样");
            }
            continue;
        }
        for term in TERMS {
            let text = tr_in(lang, term);
            assert!(!text.is_empty(), "{lang:?} 的「{term}」译文为空");
            assert_ne!(text, term, "{lang:?} 的「{term}」没有译文（回退成了源串）");
        }
        let channel = trf_in(Language::EnUs, "通道 {}（右键可改）", &["7".into()]);
        assert!(channel.contains('7'), "占位必须被替换：{channel}");
        let clock = trf_in(
            Language::EnUs,
            "MIDI 时钟发送失败（累计 {} 次）：{}；输出口按不在场处理",
            &["3".into(), "port lost".into()],
        );
        assert!(
            clock.contains('3') && clock.contains("port lost"),
            "两个占位都必须被替换：{clock}"
        );
    }
}
