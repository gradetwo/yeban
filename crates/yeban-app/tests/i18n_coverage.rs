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
//! 方向说明：本门禁只查**缺登**（源串 → 词表）。词表里多出来的旧条目不在门禁范围
//! （清理旧条目是另一类工作，混进来会让每次删除文案都要改 8 份表）。

use std::collections::BTreeSet;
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

/// 一条 `msgid` 拼完了：解码后入集合。
fn flush_po(raw: &mut String, ids: &mut Vec<String>) {
    if !raw.is_empty() {
        ids.push(unescape_po(raw));
        raw.clear();
    }
}

/// 一份 `.po` 里按出现顺序的全部 `msgid`（含续行拼接；跳过文件头那条空 msgid）。
///
/// 保留重复：`parse_po` 后写覆盖先写，同一条 msgid 出现两次时译文取哪条全看
/// 顺序，所以「集合里有没有」之外还要能数出「出现几次」。
fn catalog_msgid_occurrences(path: &Path) -> Vec<String> {
    #[derive(PartialEq)]
    enum Slot {
        None,
        Msgid,
        Other,
    }
    let text = std::fs::read_to_string(path).expect("读词表");
    let mut ids: Vec<String> = Vec::new();
    let mut slot = Slot::None;
    let mut current = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("msgid \"") {
            if slot == Slot::Msgid {
                flush_po(&mut current, &mut ids);
            }
            slot = Slot::Msgid;
            current.push_str(rest.strip_suffix('"').unwrap_or(rest));
            continue;
        }
        if line.starts_with("msgstr") {
            if slot == Slot::Msgid {
                flush_po(&mut current, &mut ids);
            }
            slot = Slot::Other;
            continue;
        }
        if let Some(rest) = line.strip_prefix('"') {
            if slot == Slot::Msgid {
                current.push_str(rest.strip_suffix('"').unwrap_or(rest));
            }
            continue;
        }
        if line.trim().is_empty() {
            if slot == Slot::Msgid {
                flush_po(&mut current, &mut ids);
            }
            slot = Slot::None;
        }
    }
    if slot == Slot::Msgid {
        flush_po(&mut current, &mut ids);
    }
    ids.retain(|id| !id.is_empty());
    ids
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
