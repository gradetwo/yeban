//! **判据：快捷键覆盖面**（T-FIX-2003219 / ISS-MX3HCYHY-EF4D24）。
//!
//! 病灶有两半，症状同一个：用户照 `--print-shortcuts` 与「帮助 → 快捷键速查」学键位，
//! 而这两处只由 `cli.rs` 的 `SHORTCUTS` 一张表驱动 ——
//!
//! * **解析器这一半**：`input.rs::resolve_logical` 认的键比表里写得多。`Cmd/Ctrl+C`、
//!   `Alt+1`、`Escape`、`2`–`5` 早就解析得出动作、宿主也早有落点，表里却没有行
//!   （用户以为没绑定）。
//! * **界面层这一半**：`ui/app.slint` 的 `key-pressed` 分支另有一批键（`I` / `H` /
//!   `Q` / `T` / `D` / `F4`），它们只活在 `shortcut_lines()` 末尾的一段**手写字符串**里，
//!   没有任何判据盯着 —— 界面层加一条分支，帮助里静默缺失。
//!
//! 本文件把覆盖面钉成三条机器口径（都不是"读一遍源码看着对"）：
//!
//! | 判据 | 防的是什么 |
//! | :-- | :-- |
//! | [`every_parser_binding_has_a_row_or_a_declared_alias`] | 解析器新加一格、表没加行 |
//! | [`shortcut_aliases_stay_true`] | "同一行覆盖"的豁免变成漏行的遮羞布（指向的行没了 / 标签没写 / 解析器改了） |
//! | [`parser_modifier_leaks_stay_true_and_shaped_like_a_leak`] | 既有口径登记变成万用白名单（不再命中却不删） |
//! | [`every_ui_layer_branch_is_registered_and_every_declared_branch_exists`] | 界面层新分支没登记 / 登记了但源码里没有 |
//! | [`every_row_describes_a_binding_the_parser_actually_makes`] | 表里写着键、解析器根本不这么解析（表撒谎） |
//!
//! **牙在哪**（红对照，实测见回执 §5）：
//! * 把主表里 `Cmd/Ctrl+C` 那一行删掉 ⇒ `every_parser_binding_has_a_row_or_a_declared_alias`
//!   红，失败信息点名 `c:c + … → CopyClipboard`；
//! * 把 `UI_SHORTCUTS` 的 `D` 那一行删掉 ⇒
//!   `every_ui_layer_branch_is_registered_and_every_declared_branch_exists` 红
//!   （`d` 在 `app.slint` 里有分支却无人登记）；
//! * 把 `Escape` 行的 `action` 改成 `Action::PlayPause` ⇒
//!   `every_row_describes_a_binding_the_parser_actually_makes` 红。
//!
//! ⚠ 本文件**只读源码与纯函数**，不编译 Slint、不开窗口（与 `ui_keyboard_menu_consistency`
//! 同款取向）；真正按下键之后的语义由 `tests/piano_roll_shortcuts.rs` 等活窗口判据见证。

#![allow(unused)]

use std::collections::{BTreeMap, BTreeSet};

use yeban_app::cli::{
    UiShortcutRow, canonical_modifiers, modifier_combinations, parser_census,
    parser_modifier_leaks, shortcut_aliases, shortcut_lines, shortcut_rows, ui_shortcut_rows,
    ui_shortcut_verdict,
};
use yeban_app::input::{
    Action, Focus, InputContext, LogicalKey, Modifiers, PhysicalKey, Resolution,
};

/// 修饰位的规范形：`(cmd, shift, alt)`（`cmd` = `Ctrl || Cmd`，见 `cli::canonical_modifiers`）。
type ModifierKey = (bool, bool, bool);

/// 普查聚合：`(键标, 修饰位) → 解析出的动作集合` / `→ 表里那一行`。
type BindingMap<V> = BTreeMap<(String, ModifierKey), V>;

const APP: &str = include_str!("../ui/app.slint");
const HELP: &str = include_str!("../src/help.rs");

// ---------------------------------------------------------------------------
// 键标：把三种写法（逻辑键 / Slint 字面量 / `Key.F4`）折成同一个词
// ---------------------------------------------------------------------------

/// 一个键的**规范键标**：非打印键用名字（`Tab` / `F4` / `Enter`），可打印键用 `c:<小写>`。
///
/// 三种写法都要能折进来，否则"源码里提到了这一键"与"表里登记了这一键"没法对账：
/// ① [`LogicalKey`]（解析表的词表）；② `app.slint` 里的字符串字面量（`"i"` /
/// `"\u{f707}"`）；③ `app.slint` 里的 `Key.` 名字（`Key.F4`）。
fn tag_of_char(ch: char) -> Option<String> {
    let named = match ch {
        ' ' => "Space",
        '\u{0008}' => "Backspace",
        '\u{0009}' => "Tab",
        // Slint 的 Backtab（Shift+Tab 的第二写法）。解析器没有这一键。
        '\u{0019}' => "Backtab",
        '\u{000a}' => "Enter",
        '\u{001b}' => "Escape",
        '\u{007f}' => "Delete",
        '\u{f700}' => "UpArrow",
        '\u{f701}' => "DownArrow",
        '\u{f702}' => "LeftArrow",
        '\u{f703}' => "RightArrow",
        '\u{f705}' => "F2",
        '\u{f706}' => "F3",
        '\u{f707}' => "F4",
        '\u{f708}' => "F5",
        '\u{f709}' => "F6",
        '\u{f70a}' => "F7",
        '\u{f70b}' => "F8",
        '\u{f70c}' => "F9",
        '\u{f70d}' => "F10",
        other if other.is_ascii_graphic() => {
            return Some(format!("c:{}", other.to_ascii_lowercase()));
        }
        _ => return None,
    };
    Some(named.to_owned())
}

/// [`LogicalKey`] → 键标。
fn tag_of_logical(key: LogicalKey) -> Option<String> {
    let named = match key {
        LogicalKey::Space => "Space",
        LogicalKey::Tab => "Tab",
        LogicalKey::Escape => "Escape",
        LogicalKey::Enter => "Enter",
        LogicalKey::Backspace => "Backspace",
        LogicalKey::Delete => "Delete",
        LogicalKey::F2 => "F2",
        LogicalKey::F3 => "F3",
        LogicalKey::F5 => "F5",
        LogicalKey::F6 => "F6",
        LogicalKey::F7 => "F7",
        LogicalKey::F8 => "F8",
        LogicalKey::F9 => "F9",
        LogicalKey::F10 => "F10",
        LogicalKey::UpArrow => "UpArrow",
        LogicalKey::DownArrow => "DownArrow",
        LogicalKey::LeftArrow => "LeftArrow",
        LogicalKey::RightArrow => "RightArrow",
        LogicalKey::Character(ch) => return tag_of_char(ch),
    };
    Some(named.to_owned())
}

/// `app.slint` 里 `event.text == "…"` 的那个字面量**原文**（未转义）→ 键标。
fn tag_of_slint_literal(raw: &str) -> Option<String> {
    if let Some(rest) = raw.strip_prefix("\\u{") {
        let hex = rest.strip_suffix('}')?;
        let code = u32::from_str_radix(hex, 16).ok()?;
        return tag_of_char(char::from_u32(code)?);
    }
    let mut chars = raw.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        // 多字符字面量不是一次按键（例如已经上屏的文本）。
        return None;
    }
    tag_of_char(first)
}

/// `app.slint` 里 `event.text == Key.<名字>` → 键标。
fn tag_of_slint_key_name(name: &str) -> Option<String> {
    let canonical = match name {
        // Slint 管回车叫 `Return`，解析表叫 `Enter`：同一个键，两个词。
        "Return" => "Enter",
        other => other,
    };
    // 只接受解析表认识的那批名字 + `F4`（解析表认不得，界面层独占）。
    let known = [
        "Space",
        "Tab",
        "Escape",
        "Enter",
        "Backspace",
        "Delete",
        "F2",
        "F3",
        "F4",
        "F5",
        "F6",
        "F7",
        "F8",
        "F9",
        "F10",
        "UpArrow",
        "DownArrow",
        "LeftArrow",
        "RightArrow",
    ];
    known.contains(&canonical).then(|| canonical.to_owned())
}

/// `app.slint` 代码区里所有"被拿来比较的键"。
///
/// 每项是 `(键标, 源码原文, 是否带修饰键判定)`。第三位很关键：界面层的直达键分支都是
/// **裸键**（`if (event.text == "i" || …)`，修饰键在别处被排除），而守卫表里的
/// `(event.text == "\u{f70d}" && event.modifiers.shift)` 是**带修饰位**的提及 ——
/// 后者由解析表的带修饰行负责，前者必须有自己的裸键行或界面层登记。
fn slint_key_mentions(source: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    for line in source.lines() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let qualified = line.contains("modifiers.");
        let mut rest = line;
        while let Some(pos) = rest.find("event.text ==") {
            let after = rest[pos + "event.text ==".len()..].trim_start();
            if let Some(stripped) = after.strip_prefix('"') {
                if let Some(end) = stripped.find('"') {
                    let raw = &stripped[..end];
                    if let Some(tag) = tag_of_slint_literal(raw) {
                        out.push((tag, raw.to_owned(), qualified));
                    }
                    rest = &stripped[end..];
                    continue;
                }
            } else if let Some(name) = after.strip_prefix("Key.") {
                let ident: String = name.chars().take_while(|c| c.is_alphanumeric()).collect();
                if let Some(tag) = tag_of_slint_key_name(&ident) {
                    out.push((tag, format!("Key.{ident}"), qualified));
                }
                rest = &name[ident.len()..];
                continue;
            }
            // 兜底：本行这一处认不出来 ⇒ 跳过它，⛔ 不死循环。
            rest = &rest[pos + 2..];
        }
    }
    out
}

/// 界面层比较的键里**故意不登记**的两处。每一条都必须真的出现在源码里
/// （否则这条豁免就陈旧了，判据会红）。
const MENTION_EXEMPTIONS: [(&str, &str); 2] = [
    (
        "Backtab",
        "Slint 的 Backtab（`\\u{19}`，即 Shift+Tab 的第二种 `text`）：解析表没有这一键，\
         界面层只用它判断 T-FIX-217 / T-FIX-1481 的焦点轮转，不触发任何 DAW 动作",
    ),
    (
        "c:+",
        "`+` 是 `=` 的 Shift 形态（同一个物理键）：解析器第 5 步把带 Shift 的 `=` 整体放行，\
         横向放大只有 `=` / `Cmd/Ctrl+=` 两格（表内同一行：`= / Cmd/Ctrl+=`）",
    ),
];

// ---------------------------------------------------------------------------
// 判据 1：解析器认的每一格都在表里（或命中登记过的同格别名）
// ---------------------------------------------------------------------------

/// 这一键的解析结果**与修饰位无关**吗？（`F5`/`F6` 是这个形状：第 1 步只看键。）
///
/// 只有这种键允许"一行覆盖全部 8 格修饰组合"；其余键必须逐格有行 ——
/// 否则 `Alt+Z` 这种新绑定会被"表里有裸 `Z` 一行"静默吞掉。
fn modifier_insensitive(key: PhysicalKey) -> bool {
    let mut ctx = InputContext::new();
    ctx.set_focus(Focus::MainCanvas);
    let combos = modifier_combinations();
    let first = ctx.resolve(key, combos[0]);
    matches!(first, Resolution::Action(_)) && combos.iter().all(|m| ctx.resolve(key, *m) == first)
}

#[test]
fn every_parser_binding_has_a_row_or_a_declared_alias() {
    let rows = shortcut_rows();
    let aliases = shortcut_aliases();
    let mut missing = Vec::new();
    let mut by_binding: BindingMap<BTreeSet<String>> = BTreeMap::new();

    for (key, modifiers, resolution) in parser_census() {
        let Resolution::Action(action) = resolution else {
            continue;
        };
        let tag = tag_of_logical(key.logical()).unwrap_or_else(|| format!("{key:?}"));
        let canon = canonical_modifiers(modifiers);
        by_binding
            .entry((tag.clone(), canon))
            .or_default()
            .insert(format!("{action:?}"));

        let same_binding = rows.iter().any(|row| {
            row.key.logical() == key.logical()
                && canonical_modifiers(row.modifiers) == canon
                && row.action == action
        });
        if same_binding {
            continue;
        }
        // 修饰位无关的键（`F5`/`F6`）：一行覆盖 8 格。
        let one_row_covers_all = modifier_insensitive(key)
            && rows
                .iter()
                .any(|row| row.key.logical() == key.logical() && row.action == action);
        if one_row_covers_all {
            continue;
        }
        let aliased = aliases.iter().any(|alias| {
            alias.key == key
                && canonical_modifiers(alias.modifiers) == canon
                && alias.action == action
        });
        if aliased {
            continue;
        }
        // 解析器**既有**的修饰位口径（`Alt+Shift` 命中 `Alt` 行）—— 登记在
        // `cli.rs` 的 `PARSER_MODIFIER_LEAKS`，⛔ 不是"表覆盖了它"。
        let leaked = parser_modifier_leaks()
            .iter()
            .any(|leak| leak.key == key && leak.modifiers == modifiers && leak.action == action);
        if leaked {
            continue;
        }
        missing.push(format!("{tag} + {modifiers:?} → {action:?}"));
    }

    let ambiguous: Vec<String> = by_binding
        .iter()
        .filter(|(_, actions)| actions.len() > 1)
        .map(|((tag, cmd_shift_alt), actions)| {
            format!("{tag} + cmd/shift/alt={cmd_shift_alt:?} → {actions:?}")
        })
        .collect();

    assert!(
        ambiguous.is_empty(),
        "同一键位在同一套解析条件下给出了**两个**动作（表里不可能同时写对）：\n{}",
        ambiguous.join("\n")
    );
    assert!(
        missing.is_empty(),
        "解析器认得这些键，`--print-shortcuts` 与帮助速查里却没有行（{} 处）。\
         修法：加进 `cli.rs` 的 `SHORTCUTS`（真要豁免就登记进 `SHORTCUT_ROW_ALIASES` 并写清理由）：\n{}",
        missing.len(),
        missing.join("\n")
    );
}

/// 同格别名不许陈旧：豁免指向的那一行必须**真的存在**、动作相同、标签里**真的写了**
/// 那个键位，而且解析器现在仍然把这一格解析成这个动作。
#[test]
fn shortcut_aliases_stay_true() {
    let rows = shortcut_rows();
    let census = parser_census();
    let mut bad = Vec::new();
    for alias in shortcut_aliases() {
        let Some(row) = rows.iter().find(|row| row.label == alias.covered_by) else {
            bad.push(format!(
                "别名「{}」指向的行「{}」不存在",
                alias.spelling, alias.covered_by
            ));
            continue;
        };
        if row.action != alias.action {
            bad.push(format!(
                "别名「{}」的动作 {:?} 与所指行「{}」的动作 {:?} 不同",
                alias.spelling, alias.action, row.label, row.action
            ));
        }
        if !row.label.contains(alias.spelling) {
            bad.push(format!(
                "别名「{}」的写法没有出现在所指行「{}」的标签里 —— 那就不是「同一行覆盖」，而是漏行",
                alias.spelling, row.label
            ));
        }
        let hit = census.iter().any(|(key, modifiers, resolution)| {
            *key == alias.key
                && canonical_modifiers(*modifiers) == canonical_modifiers(alias.modifiers)
                && *resolution == Resolution::Action(alias.action)
        });
        if !hit {
            bad.push(format!(
                "别名「{}」已陈旧：解析器不再把 {:?} + {:?} 解析成 {:?}",
                alias.spelling, alias.key, alias.modifiers, alias.action
            ));
        }
    }
    assert!(bad.is_empty(), "同格别名不成立：\n{}", bad.join("\n"));
}

/// 「解析器既有口径」登记不许陈旧，也不许被当成万用豁免。
///
/// 每一条都必须：① 形状真的是 `Alt+Shift`（没有 Ctrl/Cmd）；② 普查里**仍然**能解析出
/// 这个动作；③ 同一键位在**只按 Alt** 时表里有行且动作相同 —— 那才是"`Alt` 分支多吃
/// 一个 `Shift`"这件事本身，而不是一条随手写下的白名单。
#[test]
fn parser_modifier_leaks_stay_true_and_shaped_like_a_leak() {
    let rows = shortcut_rows();
    let census = parser_census();
    let mut bad = Vec::new();
    for leak in parser_modifier_leaks() {
        if !(leak.modifiers.alt && leak.modifiers.shift)
            || leak.modifiers.ctrl
            || leak.modifiers.meta
        {
            bad.push(format!(
                "{:?} + {:?} 不是 `Alt+Shift` 形状 —— 这条登记要么过时要么写错",
                leak.key, leak.modifiers
            ));
        }
        let still_hit = census.iter().any(|(key, modifiers, resolution)| {
            *key == leak.key
                && *modifiers == leak.modifiers
                && *resolution == Resolution::Action(leak.action)
        });
        if !still_hit {
            bad.push(format!(
                "{:?} + {:?} 已不再解析成 {:?} —— 登记陈旧，删掉它",
                leak.key, leak.modifiers, leak.action
            ));
        }
        let alt_only = Modifiers {
            ctrl: false,
            shift: false,
            alt: true,
            meta: false,
        };
        let documented_alt = rows.iter().any(|row| {
            row.key == leak.key
                && canonical_modifiers(row.modifiers) == canonical_modifiers(alt_only)
                && row.action == leak.action
        });
        if !documented_alt {
            bad.push(format!(
                "{:?} 只按 `Alt`（不带 Shift）在表里没有同动作的行 —— 那这不是「多吃一个 Shift」，是漏行",
                leak.key
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "`PARSER_MODIFIER_LEAKS` 不成立：\n{}",
        bad.join("\n")
    );
}

// ---------------------------------------------------------------------------
// 判据 2：界面层分支 ↔ 登记表 双向对账
// ---------------------------------------------------------------------------
/// 键标 → [`LogicalKey`]（判据用它问解析器"这一裸键到底解析成什么"）。
fn logical_key_of_tag(tag: &str) -> Option<LogicalKey> {
    if let Some(rest) = tag.strip_prefix("c:") {
        let mut chars = rest.chars();
        let ch = chars.next()?;
        return chars.next().is_none().then_some(LogicalKey::Character(ch));
    }
    Some(match tag {
        "Space" => LogicalKey::Space,
        "Tab" => LogicalKey::Tab,
        "Escape" => LogicalKey::Escape,
        "Enter" => LogicalKey::Enter,
        "Backspace" => LogicalKey::Backspace,
        "Delete" => LogicalKey::Delete,
        "F2" => LogicalKey::F2,
        "F3" => LogicalKey::F3,
        "F5" => LogicalKey::F5,
        "F6" => LogicalKey::F6,
        "F7" => LogicalKey::F7,
        "F8" => LogicalKey::F8,
        "F9" => LogicalKey::F9,
        "F10" => LogicalKey::F10,
        "UpArrow" => LogicalKey::UpArrow,
        "DownArrow" => LogicalKey::DownArrow,
        "LeftArrow" => LogicalKey::LeftArrow,
        "RightArrow" => LogicalKey::RightArrow,
        // `F4` / `Backtab` 在 `LogicalKey` 里没有变体 —— 解析表连键名都拿不到。
        _ => return None,
    })
}

#[test]
fn every_ui_layer_branch_is_registered_and_every_declared_branch_exists() {
    let mentions = slint_key_mentions(APP);
    assert!(
        mentions.len() > 50,
        "`app.slint` 的按键比较抽取结果太少（{} 处），扫描器可能坏了",
        mentions.len()
    );

    // 解析表认得的键标（**任意**修饰位）—— 给"带修饰位的提及"用。
    let mut documented_any: BTreeSet<String> = BTreeSet::new();
    // 解析表的**裸键**行：键标 → 动作 —— 给"裸键提及"用（界面层每个分支都是裸键）。
    let mut documented_bare: BTreeMap<String, Action> = BTreeMap::new();
    for row in shortcut_rows() {
        if let Some(tag) = tag_of_logical(row.key.logical()) {
            documented_any.insert(tag.clone());
            if canonical_modifiers(row.modifiers) == (false, false, false) {
                documented_bare.insert(tag, row.action);
            }
        }
    }
    for alias in shortcut_aliases() {
        if let Some(tag) = tag_of_logical(alias.key.logical()) {
            documented_any.insert(tag.clone());
            if canonical_modifiers(alias.modifiers) == (false, false, false) {
                documented_bare.insert(tag, alias.action);
            }
        }
    }
    let mut ui_tags: BTreeSet<String> = BTreeSet::new();
    for row in ui_shortcut_rows() {
        let tag = row
            .text
            .chars()
            .next()
            .and_then(tag_of_char)
            .unwrap_or_else(|| panic!("界面层行「{}」的 text 认不出来", row.label));
        ui_tags.insert(tag);
    }

    let exempt: BTreeSet<&str> = MENTION_EXEMPTIONS.iter().map(|(tag, _)| *tag).collect();

    // 方向 ①：源码里出现的每一个键，必须在某张表里，或显式豁免。
    let mut canvas = InputContext::new();
    canvas.set_focus(Focus::MainCanvas);
    let mut unregistered: Vec<String> = Vec::new();
    for (tag, raw, qualified) in &mentions {
        if exempt.contains(tag.as_str()) || ui_tags.contains(tag) {
            continue;
        }
        if *qualified {
            // 带修饰位的提及（`… && event.modifiers.shift`）由解析表的带修饰行负责。
            if !documented_any.contains(tag) {
                unregistered.push(format!(
                    "{tag}（源码写法 `{raw}`）：带修饰位的提及，但表里没有这一键的任何行"
                ));
            }
            continue;
        }
        // 裸键提及：界面层的每条臂都是裸键 ⇒ 要么解析表有**同键同动作的裸键行**，
        // 要么这是一条界面层分支（必须登记进 `UI_SHORTCUTS`）。
        match logical_key_of_tag(tag).map(|key| canvas.resolve_logical(key, Modifiers::none())) {
            Some(Resolution::Action(action)) => {
                if documented_bare.get(tag) == Some(&action) {
                    continue;
                }
                unregistered.push(format!(
                    "{tag}（源码写法 `{raw}`）：裸键解析成 {action:?}，但表里没有同键同动作的裸键行"
                ));
            }
            _ => {
                unregistered.push(format!(
                    "{tag}（源码写法 `{raw}`）：解析表对这一裸键放行，界面层却有分支 —— 界面层独占的键必须登记进 `UI_SHORTCUTS`"
                ));
            }
        }
    }
    unregistered.sort();
    unregistered.dedup();
    assert!(
        unregistered.is_empty(),
        "`ui/app.slint` 里有这些键的界面层分支，但两张表都没有登记（{} 处）：\n{}\n\
         修法：界面层独占 ⇒ 加进 `cli.rs` 的 `UI_SHORTCUTS`；解析表也有 ⇒ 加进 `SHORTCUTS`；\
         两者都不该有 ⇒ 删分支，或登记进 `MENTION_EXEMPTIONS` 并写清理由。",
        unregistered.len(),
        unregistered.join("\n")
    );

    // 方向 ②：登记过的界面层键，源码里必须真的有那条分支。
    let mentioned: BTreeSet<&str> = mentions.iter().map(|(tag, _, _)| tag.as_str()).collect();
    let mut phantom: Vec<&str> = ui_tags
        .iter()
        .map(String::as_str)
        .filter(|tag| !mentioned.contains(tag))
        .collect();
    phantom.sort_unstable();
    assert!(
        phantom.is_empty(),
        "`UI_SHORTCUTS` 登记了这些界面层键，但 `app.slint` 里没有对应分支：{phantom:?}"
    );

    // 方向 ③：豁免不许陈旧。
    let mut stale: Vec<&str> = MENTION_EXEMPTIONS
        .iter()
        .map(|(tag, _)| *tag)
        .filter(|tag| !mentioned.contains(tag))
        .collect();
    stale.sort_unstable();
    assert!(
        stale.is_empty(),
        "`MENTION_EXEMPTIONS` 里这些键 `app.slint` 已经不再比较了，豁免应删除：{stale:?}"
    );
}

/// 界面层的行必须**真的**是界面层独占：解析表对这一格放行（`PassThrough`），
/// 认不得的键（`F4`：`LogicalKey` 没有这个变体）同样放行。
#[test]
fn ui_layer_rows_are_not_consumed_by_the_parser() {
    let mut bad = Vec::new();
    for row in ui_shortcut_rows() {
        match LogicalKey::from_text(row.text) {
            Some(key) => {
                let mut ctx = InputContext::new();
                ctx.set_focus(Focus::MainCanvas);
                let resolution = ctx.resolve_logical(key, row.modifiers);
                if resolution != Resolution::PassThrough {
                    bad.push(format!(
                        "界面层行「{}」其实被解析表消费了（{resolution:?}）—— 该挪进 `SHORTCUTS`",
                        row.label
                    ));
                }
            }
            None => {
                // 解析表连键名都拿不到：这正是"界面层独占"的极端形态，如实登记即可。
                assert_eq!(
                    ui_shortcut_verdict(row),
                    (Resolution::PassThrough, Resolution::PassThrough),
                    "界面层行「{}」的判定必须两面都放行",
                    row.label
                );
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ---------------------------------------------------------------------------
// 判据 3：表里写的绑定，解析器真的这么解析（表不许撒谎）
// ---------------------------------------------------------------------------

#[test]
fn every_row_describes_a_binding_the_parser_actually_makes() {
    let mut ctx = InputContext::new();
    ctx.set_focus(Focus::MainCanvas);
    let mut bad = Vec::new();
    let mut seen: BindingMap<&str> = BTreeMap::new();
    for row in shortcut_rows() {
        let resolution = ctx.resolve(row.key, row.modifiers);
        if resolution != Resolution::Action(row.action) {
            bad.push(format!(
                "表行「{}」声明 {:?}，画布聚焦下按 {:?}+{:?} 解析成 {resolution:?}",
                row.label, row.action, row.key, row.modifiers
            ));
        }
        let tag = tag_of_logical(row.key.logical()).unwrap_or_else(|| format!("{:?}", row.key));
        let canon = canonical_modifiers(row.modifiers);
        if let Some(previous) = seen.insert((tag, canon), row.label) {
            bad.push(format!(
                "「{}」与「{}」写在同一个键位上（cmd/shift/alt={canon:?}）—— 渲染会重影、语义会歧义",
                previous, row.label
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "快捷键表与解析器分叉（{} 处）：\n{}",
        bad.len(),
        bad.join("\n")
    );
}

/// `Cmd` 与 `Ctrl` 必须**逐格同解**（表里三种写法 `meta()` / `ctrl()` / `ctrl_shift()`
/// 都有，解析器问的是 `Modifiers::command()`）。任一侧分叉 ⇒ 平台折叠后的表就是假话。
#[test]
fn ctrl_and_cmd_modifiers_resolve_identically() {
    let mut canvas = InputContext::new();
    canvas.set_focus(Focus::MainCanvas);
    let mut bad = Vec::new();
    for &variant in PhysicalKey::ALL {
        let digits: Vec<PhysicalKey> = match variant {
            PhysicalKey::Digit(_) => (0..=9).map(PhysicalKey::Digit).collect(),
            other => vec![other],
        };
        for key in digits {
            for modifiers in modifier_combinations() {
                if !(modifiers.meta ^ modifiers.ctrl) {
                    continue;
                }
                let swapped = Modifiers {
                    ctrl: modifiers.meta,
                    meta: modifiers.ctrl,
                    ..modifiers
                };
                let left = canvas.resolve(key, modifiers);
                let right = canvas.resolve(key, swapped);
                if left != right {
                    bad.push(format!("{key:?} + {modifiers:?}：{left:?} ≠ {right:?}"));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "`Cmd` 与 `Ctrl` 的解析分叉（平台折叠会因此说谎）：\n{}",
        bad.join("\n")
    );
}

// ---------------------------------------------------------------------------
// 判据 4：渲染面 —— 两张表都进 `--print-shortcuts` 与帮助速查
// ---------------------------------------------------------------------------

#[test]
fn printed_output_contains_every_row_of_both_tables() {
    let lines = shortcut_lines();
    let text = lines.join("\n");
    let fold = |label: &str| {
        label.replace(
            "Cmd/Ctrl+",
            if cfg!(target_os = "macos") {
                "Cmd+"
            } else {
                "Ctrl+"
            },
        )
    };
    let mut missing = Vec::new();
    for row in shortcut_rows() {
        if !text.contains(&fold(row.label)) {
            missing.push(format!("主表「{}」", row.label));
        }
    }
    for row in ui_shortcut_rows() {
        if !text.contains(&fold(row.label)) {
            missing.push(format!("界面层「{}」", row.label));
        }
    }
    for alias in shortcut_aliases() {
        let needle = format!("{} 由「{}」一行覆盖", alias.spelling, alias.covered_by);
        if !text.contains(&needle) {
            missing.push(format!("同格写法「{needle}」"));
        }
    }
    for leak in parser_modifier_leaks() {
        let needle = format!(
            "{} 今天也会解析成 {:?}",
            yeban_app::cli::chord_label(leak.key, leak.modifiers),
            Resolution::Action(leak.action)
        );
        if !text.contains(&needle) {
            missing.push(format!("既有口径「{needle}」"));
        }
    }
    assert!(
        missing.is_empty(),
        "`--print-shortcuts` 漏印（{} 处）：\n{}",
        missing.len(),
        missing.join("\n")
    );

    // 界面层那一段仍要有自己的表头（用户才知道这些键走的是另一条路）。
    assert!(
        text.contains("# 界面直达键"),
        "`--print-shortcuts` 必须保留界面直达键段落"
    );
    // 帮助速查的**消费面**：宿主确实把界面层表也灌进 `help-shortcut-rows`。
    assert!(
        HELP.contains("ui_shortcut_rows()"),
        "`help.rs::open_shortcuts` 必须同时消费界面层表（否则速查又少一批键）"
    );
}

/// 普查的键清单必须覆盖**每一个** `PhysicalKey` 变体。
///
/// 这个 `match` 是**穷尽**的：新增一个变体就编不过，作者被迫回来把它加进
/// `PhysicalKey::ALL`（进而被判据 1 覆盖）。与 `host::action_has_implementation`
/// 同一取向 —— 把"忘了分类"变成编译错误，而不是靠人记得。
#[test]
fn census_list_covers_every_physical_key_variant() {
    fn witness(key: PhysicalKey) {
        match key {
            PhysicalKey::Space => {}
            PhysicalKey::Tab => {}
            PhysicalKey::Escape => {}
            PhysicalKey::Enter => {}
            PhysicalKey::Backspace => {}
            PhysicalKey::Delete => {}
            PhysicalKey::F2 => {}
            PhysicalKey::F3 => {}
            PhysicalKey::F5 => {}
            PhysicalKey::F6 => {}
            PhysicalKey::F7 => {}
            PhysicalKey::F8 => {}
            PhysicalKey::F9 => {}
            PhysicalKey::F10 => {}
            PhysicalKey::KeyB => {}
            PhysicalKey::KeyZ => {}
            PhysicalKey::KeyY => {}
            PhysicalKey::KeyH => {}
            PhysicalKey::KeyD => {}
            PhysicalKey::KeyM => {}
            PhysicalKey::KeyS => {}
            PhysicalKey::KeyN => {}
            PhysicalKey::KeyO => {}
            PhysicalKey::KeyR => {}
            PhysicalKey::KeyA => {}
            PhysicalKey::KeyF => {}
            PhysicalKey::KeyK => {}
            PhysicalKey::KeyX => {}
            PhysicalKey::KeyE => {}
            PhysicalKey::KeyP => {}
            PhysicalKey::KeyT => {}
            PhysicalKey::KeyC => {}
            PhysicalKey::KeyV => {}
            PhysicalKey::Equal => {}
            PhysicalKey::Minus => {}
            PhysicalKey::Digit(_) => {}
            PhysicalKey::BracketLeft => {}
            PhysicalKey::BracketRight => {}
            PhysicalKey::UpArrow => {}
            PhysicalKey::DownArrow => {}
            PhysicalKey::LeftArrow => {}
            PhysicalKey::RightArrow => {}
        }
    }
    for key in PhysicalKey::ALL {
        witness(*key);
    }
    assert!(
        PhysicalKey::ALL.contains(&PhysicalKey::Digit(0)),
        "普查表里必须有 Digit 的代表值（判据按 0..=9 展开）"
    );
}
