//! Rust 侧用户可见错误文案的词表查询层（T-FIX-2003067）。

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

/// 指定语言查带 `{}` 占位的词条并替换参数（判据可直接喂语言，不碰全局态）。
#[must_use]
pub fn trf_in(lang: Language, msgid: &str, args: &[String]) -> String {
    render(&tr_in(lang, msgid), args)
}

/// 后台预热八个目标语言词表（T-FIX-2016014）：首次切到某语言时
/// `table()` 要在 UI 线程解析整份 PO（约 1500 条），是切换耗时的
/// 一部分；启动后在后台线程先解析，切换路径只剩查表。
pub fn prewarm_catalogs() {
    if let Err(e) = std::thread::Builder::new()
        .name("yeban-i18n-prewarm".to_owned())
        .spawn(|| {
            for lang in Language::ALL {
                if lang != Language::ZhCn {
                    let _ = table(lang);
                }
            }
        })
    {
        eprintln!("i18n catalog prewarm thread failed to spawn: {e}");
    }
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

/// 该语言的小数分隔符（T-FIX-2020576 / ISS-MXVM8MTS-ECB1A6）：
/// de/fr/es/pt/ru 用逗号，zh/en/ja/ko 用点号。
#[must_use]
pub fn decimal_separator(lang: Language) -> char {
    match lang {
        Language::FrFr | Language::EsEs | Language::PtBr | Language::RuRu | Language::DeDe => ',',
        Language::ZhCn | Language::EnUs | Language::JaJp | Language::KoKr => '.',
    }
}

/// 把已格式化的点号数字文本换成该语言的小数分隔符（只动小数点本身）。
#[must_use]
pub fn localize_decimal_in(lang: Language, text: &str) -> String {
    if decimal_separator(lang) == ',' {
        text.replace('.', ",")
    } else {
        text.to_owned()
    }
}

/// 解析用户敲入的数字：点号与逗号小数都接受（逗号区域用户敲 `132,5`
/// 不得被判「不是数字」）。恰一个逗号且无点号时逗号作小数分隔符；
/// 其余形态（千分位、多逗号、点逗混排）原样交给标准解析拒绝。
pub fn parse_number(text: &str) -> Result<f64, std::num::ParseFloatError> {
    let trimmed = text.trim();
    if trimmed.matches(',').count() == 1 && !trimmed.contains('.') {
        trimmed.replace(',', ".").parse::<f64>()
    } else {
        trimmed.parse::<f64>()
    }
}

/// 模块错误回执的动态原因兜底 msgid（供覆盖判据按值登记）。
pub const MODULE_ERROR_FALLBACK_MSGID: &str = "操作失败（错误码：{}）。详细原因已写入日志。";
/// 模块错误回执的下一步兜底 msgid。
pub const MODULE_ERROR_NEXT_FALLBACK_MSGID: &str = "请检查输入后重试；详细原因已写入日志。";

/// 模块错误回执里的 `message`：目标语言下优先用整串词条；动态原因若不在词表，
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
    if catalog_matches_localized(catalog, message) {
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

/// T-FIX-2020684：导出弹窗的失败详情在 en/fr 等非中文界面不得残留中文。
/// 已带参数的本地化文本（无 CJK）原样返回；中文静态词条查表；未知中文动态原因
/// 响亮回退到带错误码的本地化占位（绝不把中文原样冒充已本地化）。
pub(crate) fn localize_export_reason_in(
    lang: Language,
    code: Option<&str>,
    message: &str,
) -> String {
    if lang == Language::ZhCn || message.trim().is_empty() {
        return message.to_owned();
    }
    let catalog = table(lang);
    if let Some(hit) = catalog.get(message) {
        return hit.clone();
    }
    if catalog_matches_localized(catalog, message) {
        return message.to_owned();
    }
    if !message.chars().any(is_cjk) {
        return message.to_owned();
    }
    render(
        &tr_in(lang, "导出失败（{}）。详细原因已写入日志。"),
        &[code.unwrap_or("EXPORT_ERROR").to_owned()],
    )
}

/// T-FIX-2020684：导出下一步提示的本地化（静态 msgid 查表，未知中文动态
/// 提示回退到已有的本地化下一步兜底，不残留中文）。
pub(crate) fn localize_export_next_in(lang: Language, next: &str) -> String {
    localize_message_in(lang, "", next, MODULE_ERROR_NEXT_FALLBACK_MSGID)
}

/// T-FIX-2020684：导出错误详情里来自 yeban-render 的 `WavError` 文本。
/// 已知「WAV 落盘失败（动作 `路径`）: IO」形态按当前语言重排动作与模板，
/// 其余含中文的细节响亮回退；纯技术英文（含 OS 错误）原样保留。
pub(crate) fn localize_export_detail_in(lang: Language, detail: &str) -> String {
    if lang == Language::ZhCn || detail.trim().is_empty() {
        return detail.to_owned();
    }
    let catalog = table(lang);
    if let Some(hit) = catalog.get(detail) {
        return hit.clone();
    }
    if catalog_matches_localized(catalog, detail) {
        return detail.to_owned();
    }
    if !detail.chars().any(is_cjk) {
        return detail.to_owned();
    }
    if let Some(rest) = detail.strip_prefix("WAV 落盘失败（")
        && let Some((action, rest)) = rest.split_once(" `")
        && let Some((path, io_detail)) = rest.split_once("`）: ")
    {
        let action = localize_wav_action_in(lang, action);
        let io_detail = localize_export_detail_in(lang, io_detail);
        return trf_in(
            lang,
            "WAV 落盘失败（{} `{}`）: {}",
            &[action, path.to_owned(), io_detail],
        );
    }
    if let Some(rest) = detail.strip_prefix("hound 失败: ") {
        return trf_in(lang, "hound 失败: {}", &[rest.to_owned()]);
    }
    tr_in(lang, "导出错误详情未本地化，已写入日志。")
}

fn localize_wav_action_in(lang: Language, action: &str) -> String {
    if action.chars().any(is_cjk) {
        tr_in(lang, action)
    } else {
        action.to_owned()
    }
}

/// T-FIX-2020684：判断一段文本是否已经是词表译文（含带 `{}` 占位模板的已填充形态）。
/// 日语译文本身含汉字，不能只凭“无 CJK”判断是否已本地化。
fn catalog_matches_localized(catalog: &HashMap<String, String>, message: &str) -> bool {
    catalog.values().any(|value| {
        if value == message {
            return true;
        }
        let placeholders = value.matches("{}").count();
        if placeholders == 0 || value.chars().count() - placeholders * 2 < 4 {
            return false;
        }
        let mut parts = value.split("{}");
        let Some(first) = parts.next() else {
            return false;
        };
        let Some(mut rest) = message.strip_prefix(first) else {
            return false;
        };
        let parts: Vec<&str> = parts.collect();
        for (index, part) in parts.iter().enumerate() {
            if index + 1 == parts.len() {
                return rest.ends_with(part);
            }
            let Some(pos) = rest.find(part) else {
                return false;
            };
            rest = &rest[pos + part.len()..];
        }
        true
    })
}

pub(crate) fn is_cjk(ch: char) -> bool {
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

/// 历史标签展示文本（T-FIX-2016692）：稳定键+参数按当前语言渲染；
/// 旧标签无键时走注册表映射；未命中原样显示 message。
#[must_use]
pub fn history_label_text(commit: &yeban_model::Commit) -> String {
    history_label_text_in(crate::host::current_language(), commit)
}

/// 指定语言的历史标签展示文本（判据可直接喂语言）。
#[must_use]
pub fn history_label_text_in(lang: Language, commit: &yeban_model::Commit) -> String {
    match commit.history_label() {
        Some(label) => render(&tr_in(lang, &label.key), &label.params),
        None => commit.message.clone(),
    }
}

/// 顶栏分支名展示文本：空哨兵（无分支）按当前语言渲染「无分支」，
/// 真分支名原样（T-FIX-2016692 F-02）。
#[must_use]
pub fn branch_name_text(label: &str) -> String {
    branch_name_text_in(crate::host::current_language(), label)
}

/// 指定语言的顶栏分支名展示文本。
#[must_use]
pub fn branch_name_text_in(lang: Language, label: &str) -> String {
    if label.is_empty() {
        tr_in(lang, "无分支")
    } else {
        label.to_owned()
    }
}

/// 解析本仓词表的简单 PO 形态（`msgid` / `msgstr` 与续行）。与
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
mod arrangement_folder_lane_catalog_tests {
    /// T-FIX-2016195：7 条泳道/文件夹轨文案必须在 8 份词表各恰好 1 条。
    #[test]
    fn seven_lane_and_folder_terms_exist_once_in_each_catalog() {
        const LANGS: [&str; 8] = [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ];
        const MSGIDS: [&str; 7] = [
            "展开泳道",
            "折叠泳道",
            "展开此泳道",
            "折叠此泳道",
            "+ 新建文件夹轨（收纳当前轨）",
            "移入上方文件夹轨",
            "移出当前文件夹",
        ];
        for lang in LANGS {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let catalog = std::fs::read_to_string(&path).expect("read catalog");
            for msgid in MSGIDS {
                let needle = format!("msgid \"{msgid}\"");
                assert_eq!(
                    catalog.matches(&needle).count(),
                    1,
                    "{lang} 的 {msgid} 必须恰好 1 条"
                );
            }
        }
    }

    /// T-FIX-2017731：侧链键源行四条 msgid 必须在 8 份词表各恰好 1 条 ——
    /// 重复条目时 `parse_po` 后写覆盖先写，译文取哪条全靠顺序，且 msgid
    /// 与运行时产出（全角冒号）逐字一致才查得中，重复/漂移都会静默回落中文。
    #[test]
    fn sidechain_key_terms_exist_once_in_each_catalog() {
        const LANGS: [&str; 8] = [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ];
        const MSGIDS: [&str; 4] = [
            "侧链键源： 无 (点击切换)",
            "侧链键源： 无可显示的音轨",
            "侧链键源： 主总线不可侧链",
            "侧链键源： 轨 {} (点击切换)",
        ];
        for lang in LANGS {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let catalog = std::fs::read_to_string(&path).expect("read catalog");
            for msgid in MSGIDS {
                let needle = format!("msgid \"{msgid}\"");
                assert_eq!(
                    catalog.matches(&needle).count(),
                    1,
                    "{lang} 的 {msgid} 必须恰好 1 条"
                );
            }
        }
    }

    /// T-FIX-2017778（审计620 F-04）：MIDI 学习 12 条提示文案必须在
    /// 8 份词表各恰好 1 条且译文非空，八语界面不得回落中文。
    #[test]
    fn midi_learn_terms_exist_once_with_translation_in_each_catalog() {
        const LANGS: [&str; 8] = [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ];
        const MSGIDS: [&str; 12] = [
            "MIDI 学习已开始：转动控制器绑定到{}（再按一次取消）",
            "MIDI 学习已取消",
            "保存 MIDI 学习绑定失败：{}",
            "已删除 CC {} 的绑定",
            "收到未绑定的 CC {}（可在 MIDI 学习中绑定到选中轨参数）",
            "已绑定：CC {} → {}",
            "CC {} 已绑定到{}，无需重复绑定",
            "CC {} 已绑定到{}，与{}冲突；请转另一个控制器",
            "MIDI 学习绑定已满（{} 条），请先删除一条再绑定",
            "已绑定的 CC 已到，但没有选中音轨，无法驱动目标参数",
            "MIDI 学习：CC {} → {}",
            "MIDI 学习驱动失败：{}",
        ];
        for lang in LANGS {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let catalog = std::fs::read_to_string(&path).expect("read catalog");
            for msgid in MSGIDS {
                let needle = format!("msgid \"{msgid}\"");
                assert_eq!(
                    catalog.matches(&needle).count(),
                    1,
                    "{lang} 的 {msgid} 必须恰好 1 条"
                );
                let after = &catalog[catalog.find(&needle).expect("msgid present")..];
                let msgstr = after
                    .lines()
                    .find_map(|line| line.strip_prefix("msgstr \""))
                    .expect("msgstr present");
                assert!(
                    !msgstr.trim_end_matches('"').trim().is_empty(),
                    "{lang} 的 {msgid} 译文不得为空"
                );
            }
        }
    }
}

#[cfg(test)]
mod t2020576_locale_tests {
    use super::{decimal_separator, localize_decimal_in, parse_number, tr_in};
    use crate::cli::Language;

    #[test]
    fn comma_decimal_input_parses_like_dot() {
        assert_eq!(parse_number("132,5").unwrap(), 132.5);
        assert_eq!(parse_number("132.5").unwrap(), 132.5);
        assert_eq!(parse_number(" 12,5 ").unwrap(), 12.5);
        assert_eq!(parse_number("-3,25").unwrap(), -3.25);
        assert!(parse_number("1,2,3").is_err());
        assert!(parse_number("1.234,5").is_err());
        assert!(parse_number("abc").is_err());
    }

    #[test]
    fn decimal_separator_follows_language() {
        assert_eq!(decimal_separator(Language::DeDe), ',');
        assert_eq!(decimal_separator(Language::FrFr), ',');
        assert_eq!(decimal_separator(Language::EnUs), '.');
        assert_eq!(decimal_separator(Language::ZhCn), '.');
        assert_eq!(localize_decimal_in(Language::DeDe, "132.50"), "132,50");
        assert_eq!(localize_decimal_in(Language::EnUs, "132.50"), "132.50");
    }

    #[test]
    fn plugin_desc_tour_and_error_templates_localize() {
        for lang in [Language::EnUs, Language::DeDe, Language::FrFr] {
            let desc = tr_in(lang, "内置六段塑形均衡器（EQ）");
            assert!(!desc.contains("内置"), "{lang:?} desc: {desc}");
            let tour = tr_in(lang, "欢迎来到夜半");
            assert!(!tour.contains("欢迎"), "{lang:?} tour: {tour}");
            let cli = tr_in(lang, "导出 WAV 到 `{}` 失败: {}");
            assert!(!cli.contains("导出"), "{lang:?} cli: {cli}");
            let receipt = tr_in(lang, "启动选择器");
            assert!(!receipt.contains("启动"), "{lang:?} receipt: {receipt}");
            assert_eq!(tr_in(lang, "夜半 Yeban"), "Yeban");
        }
        assert_eq!(
            tr_in(Language::ZhCn, "内置六段塑形均衡器（EQ）"),
            "内置六段塑形均衡器（EQ）"
        );
    }
}
