//! Rust 侧用户可见错误文案的词表查询层（T-FIX-2003067）。
//!
//! 词表仍是 `translations/<locale>/LC_MESSAGES/yeban-app.po`：中文源串是
//! msgid，八份目标词表给 msgstr。Slint 侧由 `slint_build` 编进二进制；本模块
//! 用 `include_str!` 把同一批 `.po` 带进来，供 stderr 与模块错误回执在运行期
//! 按 [`crate::host::current_language`] 查表。
//!
//! 为什么不在 Rust 里另建一份翻译：单一词表是仓库既有口径（见
//! `docs/app-i18n-notes.md`）；另建表会让 Slint 与 Rust 各说各话。

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::cli::Language;

/// 把 `{}` 占位按顺序替换成参数（只用于本模块新增的词条，不含格式说明符）。
#[must_use]
pub fn render(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut index = 0usize;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if let Some(arg) = args.get(index) {
            out.push_str(arg);
        } else {
            out.push_str("{}");
        }
        index += 1;
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

/// 按当前界面语言查一条词表；未命中时回退 msgid（中文源串）。
#[must_use]
pub fn tr(msgid: &str) -> String {
    tr_in(crate::host::current_language(), msgid)
}

/// 指定语言查表；未命中回退中文源串。
#[must_use]
pub fn tr_in(lang: Language, msgid: &str) -> String {
    if lang == Language::ZhCn {
        return msgid.to_owned();
    }
    table(lang)
        .get(msgid)
        .cloned()
        .unwrap_or_else(|| msgid.to_owned())
}

/// 模块错误回执的动态原因兜底 msgid（供覆盖判据按值登记）。
pub const MODULE_ERROR_FALLBACK_MSGID: &str = "操作失败（错误码：{}）。详细原因已写入日志。";
/// 模块错误回执的下一步兜底 msgid。
pub const MODULE_ERROR_NEXT_FALLBACK_MSGID: &str = "请检查输入后重试；详细原因已写入日志。";

/// 模块错误回执里的 `message`：目标语言下优先用整串词条；动态原因若不在词表，
/// 用一条带稳定错误码的本地化兜底，原文只留在内部日志。
#[must_use]
pub fn module_error_message(code: &str, message: &str) -> String {
    localize_message(
        code,
        message,
        "操作失败（错误码：{}）。详细原因已写入日志。",
    )
}

/// 模块错误回执里的 `next`：与 `message` 同一口径。
#[must_use]
pub fn module_error_next(next: &str) -> String {
    localize_message("", next, MODULE_ERROR_NEXT_FALLBACK_MSGID)
}

fn localize_message(code: &str, message: &str, fallback_msgid: &str) -> String {
    localize_message_in(
        crate::host::current_language(),
        code,
        message,
        fallback_msgid,
    )
}

fn localize_message_in(lang: Language, code: &str, message: &str, fallback_msgid: &str) -> String {
    if lang == Language::ZhCn || message.trim().is_empty() {
        return message.to_owned();
    }
    let catalog = table(lang);
    if let Some(hit) = catalog.get(message) {
        return hit.clone();
    }
    // 调用点已经用 `tr!` 取过译文（日语等译文本身含汉字）：这是一条**已本地化**的
    // 消息，不能再按中文源串做兜底，否则会把具体原因换成通用错误码。
    if catalog.values().any(|value| value == message) {
        return message.to_owned();
    }
    if !message.chars().any(is_cjk) {
        return message.to_owned();
    }
    let fallback = tr_in(lang, fallback_msgid);
    if code.is_empty() {
        fallback
    } else {
        render(&fallback, &[code.to_owned()])
    }
}

fn is_cjk(ch: char) -> bool {
    ('\u{3400}'..='\u{4dbf}').contains(&ch) || ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

fn table(lang: Language) -> &'static HashMap<String, String> {
    macro_rules! catalog {
        ($name:ident, $path:literal) => {{
            static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();
            TABLE.get_or_init(|| parse_po(include_str!($path)))
        }};
    }
    match lang {
        Language::ZhCn => unreachable!("中文源串不查表"),
        Language::EnUs => catalog!(EN, "../translations/en-US/LC_MESSAGES/yeban-app.po"),
        Language::FrFr => catalog!(FR, "../translations/fr-FR/LC_MESSAGES/yeban-app.po"),
        Language::EsEs => catalog!(ES, "../translations/es-ES/LC_MESSAGES/yeban-app.po"),
        Language::PtBr => catalog!(PT, "../translations/pt-BR/LC_MESSAGES/yeban-app.po"),
        Language::JaJp => catalog!(JA, "../translations/ja-JP/LC_MESSAGES/yeban-app.po"),
        Language::KoKr => catalog!(KO, "../translations/ko-KR/LC_MESSAGES/yeban-app.po"),
        Language::RuRu => catalog!(RU, "../translations/ru-RU/LC_MESSAGES/yeban-app.po"),
        Language::DeDe => catalog!(DE, "../translations/de-DE/LC_MESSAGES/yeban-app.po"),
    }
}

/// 解析本仓词表的简单 PO 形态（`msgid` / `msgstr` 与续行）。与
/// `tests/i18n_coverage.rs` 的解析口径一致。
fn parse_po(po: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut id: Option<String> = None;
    let mut text: Option<String> = None;
    let mut mode = "";
    let flush = |id: &mut Option<String>, text: &mut Option<String>, map: &mut HashMap<_, _>| {
        if let (Some(id), Some(text)) = (id.take(), text.take())
            && !id.is_empty()
        {
            map.insert(id, text);
        }
    };
    for raw in po.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut text, &mut map);
            id = Some(po_value(rest));
            mode = "id";
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            text = Some(po_value(rest));
            mode = "str";
        } else if line.starts_with('"') {
            let value = po_value(line);
            match mode {
                "id" => id.as_mut().map(|s| s.push_str(&value)),
                "str" => text.as_mut().map(|s| s.push_str(&value)),
                _ => None,
            };
        } else if line.is_empty() || line.starts_with('#') {
            mode = "";
        }
    }
    flush(&mut id, &mut text, &mut map);
    map
}

fn po_value(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        unescape(&text[1..text.len() - 1])
    } else {
        String::new()
    }
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// 查一条静态词条（按当前语言，未命中回中文源串）。
#[macro_export]
macro_rules! tr {
    ($id:literal) => {
        $crate::i18n::tr($id)
    };
}

/// 查一条带 `{}` 占位的新词条并替换参数。
#[macro_export]
macro_rules! trf {
    ($id:literal $(, $arg:expr)* $(,)?) => {{
        let args: ::std::vec::Vec<::std::string::String> = ::std::vec![
            $(::std::format!("{}", $arg)),*
        ];
        $crate::i18n::render(&$crate::i18n::tr($id), &args)
    }};
}

/// 面向用户的 stderr 错误：中文 msgid 走词表，英文等目标语言落译文。
#[macro_export]
macro_rules! etr {
    ($id:literal $(, $arg:expr)* $(,)?) => {
        eprintln!("{}", $crate::trf!($id $(, $arg)*))
    };
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_substitutes_in_order() {
        assert_eq!(
            render("安装 {}：{}", &["A".into(), "B".into()]),
            "安装 A：B"
        );
        assert_eq!(render("没有占位", &[]), "没有占位");
    }

    #[test]
    fn static_and_parameterized_entries_come_from_the_catalogs() {
        // 这三条旧 tr 词条在当前尖端已由 host::ModuleFailureText 的九语表接管，
        // 不再进 .po；这里改用仍在词表里的静态兜底条验证同一查询路径。
        assert_eq!(
            tr_in(
                Language::EnUs,
                "操作失败（错误码：{}）。详细原因已写入日志。"
            ),
            "Operation failed (error code: {}). Details have been written to the log."
        );
        let text = render(
            &tr_in(Language::DeDe, "{}（当前工程一位没动）"),
            &["x".to_owned()],
        );
        assert_eq!(
            text,
            "x (das aktuelle Projekt wurde überhaupt nicht verändert)"
        );
    }

    #[test]
    fn all_nine_languages_resolve_the_new_entries() {
        let msgid = "操作失败（错误码：{}）。详细原因已写入日志。";
        assert_eq!(tr_in(Language::ZhCn, msgid), msgid);
        for lang in Language::ALL {
            if lang == Language::ZhCn {
                continue;
            }
            let text = tr_in(lang, msgid);
            assert_ne!(text, msgid, "{} 缺条", lang.name());
            if lang != Language::JaJp {
                assert!(
                    !text.chars().any(is_cjk),
                    "{} 译文仍含中文: {text}",
                    lang.name()
                );
            }
        }
    }

    #[test]
    fn already_localized_receipt_message_is_not_fallbacked() {
        let ja = tr_in(
            Language::JaJp,
            "操作失败（错误码：{}）。详细原因已写入日志。",
        );
        assert!(ja.chars().any(is_cjk), "日文译文应含汉字: {ja}");
        let again = localize_message_in(
            Language::JaJp,
            "demo-download",
            &ja,
            MODULE_ERROR_FALLBACK_MSGID,
        );
        assert_eq!(again, ja, "已本地化的回执不应再走错误码兜底");
    }
}
