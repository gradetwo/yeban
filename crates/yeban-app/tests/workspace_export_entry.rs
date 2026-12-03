//! T-FIX-2002167（返工 T-FIX-2002029）：顶栏「导出音频 (WAV)」「导出分轨 (Stems)」
//! 「导出 MIDI 文件」三入口的**可见 · 可寻址 · 转发**判据。
//!
//! 2002029 的交付声称带本文件，实际补丁里没有 ⇒ 入口没有判据守着，谁把菜单项
//! 挪进 feature 门禁、改掉 `command-execute` 的目标命令、或删掉一条译文，都不会
//! 有人喊。本文件只钉这三件事，不碰导出引擎语义、不新增导出格式（单方「不做项」）。
//!
//! ## 判据的四条腿（各自能独立变红）
//!
//! | # | 判据 | 观测面 |
//! | :-- | :--- | :--- |
//! | ① 可见 | 三个 `MenuItem` 必须落在「文件」菜单块内，且**前一行不是 `if <feature>:` 门禁** | `ui/app.slint` 源文本（花括号配平切块） |
//! | ② 可寻址 · 转发 | 每条命令在 `ui/app.slint` 里**恰好出现两次**：文件菜单的 `MenuItem` 一处、顶栏导出三键的转发一处，两处都走同一个 `command-execute` 分派点（第三次出现即是有新入口在冒充）；且 `src/host.rs` 里确有该命令的落点（`"<cmd>" =>` 臂或动作表登记） | `ui/app.slint` + `src/host.rs` 源文本 |
//! | ③ 文案 | 中英两 locale 各核一遍：`zh_CN` 走「中文原文键」直接显示；`en_US` 必须在 `translations/en-US/LC_MESSAGES/yeban-app.po` 里有非空 `msgstr` | `.slint` 源文本 + `.po` 文本 |
//! | ④ 顶栏三键 | T-FIX-1162 的三颗顶栏导出键必须在 `transport_bar.slint` 常显：`accessible-id` / `accessible-label` / `accessible-action-default` 恰好各一处，且 `elements.rs` 已登记 | `ui/transport_bar.slint` + `src/elements.rs` 源文本 |
//!
//! ② 之所以是两次不是一次：T-FIX-1162 的顶栏三键与文件菜单**共用同一个**
//! `command-execute` 分派点（见 `app.slint` 的转发），是设计上的第二入口，
//! ⛔ 不是冒充。2002167 建文件时写的「恰好一次」断言出生即红——它写成时顶栏转发
//! 已在 `f0e5a641e` 里入了 main；T-FIX-2004832（返工重做 1162）把它修成两次。
//!
//! ③ 之所以两 locale 各跑一遍：产品口径是「按中文原文键、默认中文、其余八语显式
//! 切换」（见 `tests/i18n_coverage.rs` 文件头）。八语**全集对账**归那条判据所有，
//! 本文件只钉这三个入口在「默认态」与「英文态」都不落回键名（不重复它的口径，
//! 也不替它兜底）。
//!
//! ## 自检（判据自己也得能变红）
//!
//! `the_guard_detector_flags_the_feature_gated_als_entry` 拿同一个检测函数去测
//! 「导出 Ableton Live Set (.als)...」——它**应当**被判为受 `if root.experimental-
//! als-export-available:` 门禁。若检测函数退化成恒返回「未门禁」，本文件立刻红。
//!
//! ## 为什么读源文本而不是装活窗口
//!
//! 菜单项在 Tier-1 测试端口上**不可枚举**（`MenuBar` 走原生/回退两套实现，
//! 没有可查询的节点树），`export_menu_repro_167.rs` 只能走 `command-execute`
//! 绕过去。这里钉的是「菜单项到命令」这条**静态契约**，源文本是唯一诚实的观测面；
//! 命令真能跑通由 167 那族用例负责。两层各管一半，不互相冒名。

use std::path::{Path, PathBuf};

/// 三入口：菜单文案（中文原文键，逐字）与它转发到的命令 id。
const ENTRIES: [(&str, &str); 3] = [
    ("导出音频 (WAV)...", "open-export-wav"),
    ("导出分轨 (Stems)...", "export-stems"),
    ("导出 MIDI 文件...", "export-midi"),
];

/// 文件菜单块的识别锚（同一行里同时出现 `Menu {` 与该标题）。
const FILE_MENU_TITLE: &str = "@tr(\"文件\")";

/// 已知受 feature 门禁的对照项：它必须被判为「已门禁」，用作检测函数的自检。
const GATED_CONTROL_TITLE: &str = "导出 Ableton Live Set (.als)...";

fn crate_root() -> PathBuf {
    // ① cargo 集成测试：编译期注入的 crate 根。
    // ② `rustc --test` 直编（判据自检）：从 `file!()` 反推 —— tests/<file> 上跳两级。
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = option_env!("CARGO_MANIFEST_DIR") {
        candidates.push(PathBuf::from(dir));
    }
    if let Some(parent) = Path::new(file!()).parent()
        && let Some(root) = parent.parent()
    {
        candidates.push(root.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("crates/yeban-app"));
    }
    for candidate in candidates {
        if candidate.join("ui/app.slint").is_file() {
            return candidate;
        }
    }
    panic!("找不到 crate 根（ui/app.slint 不存在）；判据不能在错的目录上绿");
}

fn read(rel: &str) -> String {
    let path = crate_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("读不到 {}：{err}", path.display()))
}

/// 「文件」菜单块的正文（不含首尾花括号）。按 `{`/`}` 配平切，跳字符串字面量。
fn file_menu_block(slint: &str) -> String {
    let lines: Vec<&str> = slint.lines().collect();
    // `Menu {` 与 `title: @tr("文件")` 可能分行写 ⇒ 先找标题行，再上溯到它所属的 `Menu {`。
    let title_line = lines
        .iter()
        .position(|line| line.contains(FILE_MENU_TITLE))
        .unwrap_or_else(|| panic!("`ui/app.slint` 里找不到 {FILE_MENU_TITLE} 这个菜单标题"));
    let start = (0..=title_line)
        .rev()
        .find(|&index| lines[index].contains("Menu {"))
        .unwrap_or_else(|| panic!("{FILE_MENU_TITLE} 的上一级没有 `Menu {{` 块"));
    let mut depth = 0i32;
    let mut body = String::new();
    let mut opened = false;
    for line in &lines[start..] {
        depth += brace_delta(line);
        if !opened {
            if depth > 0 {
                opened = true;
            }
            continue;
        }
        if depth <= 0 {
            break;
        }
        body.push_str(line);
        body.push('\n');
    }
    assert!(
        opened,
        "文件菜单块没有闭合：`{}` 之后花括号从未进深",
        lines[start]
    );
    body
}

/// 一行的花括号净增量，跳过 `"..."` 字面量（标题里的括号不该被计数）。
fn brace_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for ch in line.chars() {
        if in_string {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => delta += 1,
            '}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

/// 该行的 `MenuItem` 是否被上一非空行（跳过注释）的 `if ...:` 门禁罩住。
///
/// 返回 `Some(门禁行)` 表示**已门禁**（用户可能看不到），`None` 表示无条件可见。
fn feature_guard<'a>(lines: &[&'a str], index: usize) -> Option<&'a str> {
    let mut probe = index;
    while probe > 0 {
        probe -= 1;
        let prev = lines[probe].trim();
        if prev.is_empty() || prev.starts_with("//") {
            continue;
        }
        return if prev.starts_with("if ") && (prev.ends_with(':') || prev.contains(": MenuItem")) {
            Some(lines[probe])
        } else {
            None
        };
    }
    None
}

/// 在给定文本里找「带某文案的 MenuItem 行」的索引。
fn find_entry_line(lines: &[&str], title: &str, where_: &str) -> usize {
    let needle = format!("title: @tr(\"{title}\")");
    let hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains(&needle))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "{where_}：文案 `{title}` 的 MenuItem 应当**恰好一处**，实际 {} 处（行 {:?}）\
         ⇒ 要么被删了没人喊，要么同一入口被画了两次",
        hits.len(),
        hits.iter().map(|i| i + 1).collect::<Vec<_>>()
    );
    hits[0]
}

#[test]
fn three_export_entries_are_visible_in_the_file_menu() {
    let slint = read("ui/app.slint");
    let block = file_menu_block(&slint);
    let block_lines: Vec<&str> = block.lines().collect();

    for (title, command) in ENTRIES {
        let index = find_entry_line(&block_lines, title, "文件菜单块");
        assert!(
            block_lines[index].trim_start().starts_with("MenuItem {"),
            "「{title}」在文件菜单里但不以 MenuItem 起头（第 {} 行：{}）\
             ⇒ 这是别的东西在冒充菜单项",
            index + 1,
            block_lines[index].trim()
        );
        assert!(
            block_lines[index].contains(&format!("root.command-execute(\"{command}\")")),
            "「{title}」的 activated 没有转发到 command-execute(\"{command}\")（第 {} 行：{}）",
            index + 1,
            block_lines[index].trim()
        );
        if let Some(guard) = feature_guard(&block_lines, index) {
            panic!(
                "「{title}」被门禁罩住了：`{}` ⇒ 未编译该 feature 的构建里用户看不到这个导出入口\
                 （单方：顶栏三入口必须无条件可见）",
                guard.trim()
            );
        }
    }

    // 顺序：WAV → Stems → MIDI（同一分隔段内由左到右的阅读序，改序即改用户预期）。
    let wav = find_entry_line(&block_lines, ENTRIES[0].0, "文件菜单块");
    let stems = find_entry_line(&block_lines, ENTRIES[1].0, "文件菜单块");
    let midi = find_entry_line(&block_lines, ENTRIES[2].0, "文件菜单块");
    assert!(
        wav < stems && stems < midi,
        "三入口顺序变了（WAV@{}/Stems@{}/MIDI@{}，块内行号）⇒ 若是有意重排，请一并更新本判据的意图说明",
        wav + 1,
        stems + 1,
        midi + 1
    );
}

#[test]
fn three_export_entries_forward_to_command_paths_that_exist() {
    let slint = read("ui/app.slint");
    let host = read("src/host.rs");

    assert!(
        slint.contains("callback command-execute("),
        "`ui/app.slint` 里没有 `callback command-execute(` ⇒ 菜单项转发的那条腿断了"
    );

    for (title, command) in ENTRIES {
        // 可寻址：命令 id 在 `ui/app.slint` 里恰好出现两次——文件菜单的 MenuItem 一处、
        // 顶栏导出三键的转发一处（T-FIX-1162：两入口共用同一个 `command-execute` 分派点，
        // ⛔ 不是冒充）。第三次出现即是有新入口在冒充同一命令。
        // 旧断言（== 1）自 T-FIX-2002167 建文件时起就是红的：它写成时顶栏转发已在
        // `f0e5a641e` 里入了 main（T-FIX-2004832 返工重做 1162 时发现并修正）。
        let hits: Vec<&str> = slint
            .lines()
            .filter(|line| line.contains(&format!("\"{command}\"")))
            .collect();
        assert_eq!(
            hits.len(),
            2,
            "命令 `{command}` 在 `ui/app.slint` 里出现 {} 次（应为 2：文件菜单 MenuItem 一处、\
             顶栏转发一处）⇒ 「{title}」的落点不再是菜单 + 顶栏这两处",
            hits.len()
        );
        assert!(
            hits.iter().any(|line| line.contains("MenuItem {")),
            "命令 `{command}` 的两处出现里没有文件菜单的 MenuItem ⇒ 菜单那条腿断了"
        );
        assert!(
            hits.iter().any(|line| line.contains("() =>")),
            "命令 `{command}` 的两处出现里没有顶栏转发（`{command}() =>`）⇒ 顶栏那条腿断了"
        );

        // 转发有落点：host 侧必须有这条命令的臂/登记，否则点了只会掉进未知命令。
        let host_hits: Vec<usize> = host
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(&format!("\"{command}\"")))
            .map(|(index, _)| index + 1)
            .collect();
        assert!(
            !host_hits.is_empty(),
            "命令 `{command}` 在 `src/host.rs` 里零命中 ⇒ 「{title}」是死入口（点了没有落点）"
        );
        let dispatched = host_hits.iter().any(|line_no| {
            let line = host.lines().nth(line_no - 1).unwrap_or("");
            line.contains(&format!("\"{command}\" =>")) || line.trim().ends_with(',')
        });
        assert!(
            dispatched,
            "命令 `{command}` 只被提及、没有被派发（host.rs 行 {:?}）\
             ⇒ 菜单项能找到命令名，但宿主没有把它接上",
            host_hits
        );
    }
}

#[test]
fn three_export_entries_read_in_both_asserted_locales() {
    // 默认态（zh_CN）：产品口径是中文原文键直接显示 ⇒ 不依赖 .po。
    // 英文态（en_US）：必须有非空 msgstr，否则英文用户看到的是中文键。
    let po_en = read("translations/en-US/LC_MESSAGES/yeban-app.po");

    for locale in ["zh_CN", "en_US"] {
        for (title, _) in ENTRIES {
            let msgid = format!("msgid \"{title}\"");
            let text = match locale {
                "zh_CN" => {
                    // 默认态：源文键本身就是显示文案，判据核它在 .slint 里逐字存在。
                    let slint = read("ui/app.slint");
                    assert!(
                        slint.contains(&format!("@tr(\"{title}\")")),
                        "[{locale}] 文案 `{title}` 不在 .slint 里 ⇒ 中文态无字可显示"
                    );
                    continue;
                }
                _ => &po_en,
            };
            let lines: Vec<&str> = text.lines().collect();
            let index = lines
                .iter()
                .position(|line| line.trim() == msgid)
                .unwrap_or_else(|| {
                    panic!("[{locale}] 词表里没有 `{title}` 的 msgid ⇒ 英文态落回中文键")
                });
            let msgstr = lines[index + 1..]
                .iter()
                .take_while(|line| !line.trim().is_empty())
                .find(|line| line.trim_start().starts_with("msgstr"))
                .unwrap_or_else(|| panic!("[{locale}] `{title}` 的条目里没有 msgstr 行"));
            let value = msgstr
                .trim()
                .trim_start_matches("msgstr")
                .trim()
                .trim_matches('"');
            assert!(
                !value.is_empty(),
                "[{locale}] `{title}` 的 msgstr 是空串 ⇒ 英文态显示空菜单项"
            );
        }
    }
}

#[test]
fn the_guard_detector_flags_the_feature_gated_als_entry() {
    let slint = read("ui/app.slint");
    let lines: Vec<&str> = slint.lines().collect();
    let index = find_entry_line(&lines, GATED_CONTROL_TITLE, "全文");
    let guard = feature_guard(&lines, index).unwrap_or_else(|| {
        panic!(
            "对照项「{GATED_CONTROL_TITLE}」本应被 `if root.experimental-als-export-available:` 门禁，\
             检测函数却判它无条件可见 ⇒ 检测函数退化成恒绿，本文件三条腿全部失去意义"
        )
    });
    assert!(
        guard.contains("experimental"),
        "对照项的门禁行不像 feature 门禁（`{}`）⇒ 检测函数可能认错了行",
        guard.trim()
    );
}

/// T-FIX-1162 的顶栏三键（T-FIX-2004832 补钉）：原 1162 的活窗口判据从未入 main，
/// 2002167 的文件只钉菜单面 ⇒ 三键在默认帧的存在本身无人守着。本判据钉源文本，
/// 是原 1162 arm ⑤（源码接线守卫）的源文本版：每颗键的 `accessible-id` /
/// `accessible-label` / `accessible-action-default` 在 `transport_bar.slint`
/// 恰好各一处，且 `elements.rs` 已登记；默认动作走与菜单同一条 `command-execute`
/// 分派点（经由 app.slint 的同名回调转发，见 leg ② 钉的两处之一）。
#[test]
fn top_bar_export_buttons_are_present_and_registered() {
    let bar = read("ui/transport_bar.slint");
    let reg = read("src/elements.rs");
    for (id, label, command) in [
        (
            "workspace-export-wav-button",
            "导出音频 (WAV)...",
            "open-export-wav",
        ),
        (
            "workspace-export-midi-button",
            "导出 MIDI 文件...",
            "export-midi",
        ),
        (
            "workspace-export-stems-button",
            "导出分轨 (Stems)...",
            "export-stems",
        ),
    ] {
        assert_eq!(
            bar.matches(&format!("accessible-id: \"{id}\";")).count(),
            1,
            "顶栏 `{id}` 在 transport_bar.slint 里出现 {} 次（应为 1）\
             ⇒ 键被删了，或有了冒充的第二处",
            bar.matches(&format!("accessible-id: \"{id}\";")).count()
        );
        let conditional = id == "workspace-export-stems-button";
        assert!(
            bar.contains(&format!("accessible-label: @tr(\"{label}\");"))
                || (conditional
                    && bar.contains(&format!(
                        "accessible-label: root.export-stems-exporting ? @tr(\"取消分轨导出\") : @tr(\"{label}\");"
                    ))),
            "顶栏 `{id}` 的 accessible-label 必须是复用已有 msgid 的 @tr(\"{label}\") \
             （T-FIX-2003176 的 stems 按钮在导出中条件切到 STOP）"
        );
        assert!(
            bar.contains(&format!(
                "accessible-action-default => {{ root.{command}(); }}"
            )) || (conditional
                && bar.contains(
                    "accessible-action-default => { if (root.export-stems-exporting) { root.cancel-stems-export(); } else { root.export-stems(); } }"
                )),
            "顶栏 `{id}` 的 accessible-action-default 必须转发到同名回调 root.{command}() \
             （T-FIX-2003176 的 stems 按钮在导出中转发取消）"
        );
        assert!(
            reg.contains(&format!("\"{id}\",")),
            "顶栏 `{id}` 没有登记进 elements.rs ⇒ 读屏树里找不到这颗键"
        );
    }
}
