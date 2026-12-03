//! 判据：空工程「新增轨道」三入口**可寻址**（T-FIX-1487 / T-FIX-2004908 重做）。
//!
//! ## 背景
//!
//! T-FIX-1487 的现场：空工程编曲区有三个「新增轨道」鼠标入口（顶部 `+ 轨道`、
//! 底部 `+ 点击添加新轨道`、中央空态整块拖放区），但三个 `TouchArea` 都**没有**
//! `accessible-id` ⇒ 运行时控件树里不可定位 —— 真人读屏点不到、Tier-1 指针注入
//! 也无法按身份命中（只能靠猜像素）。同时中央空态的文案写「双击以新增轨道」，
//! 实际挂的是 `clicked`：一次双击的两次 click 各建一条轨（实测建两条）。
//!
//! T-FIX-2004908 在当前 main 尖端重做该改动（原补丁 `sub-pangzi2-wb-003-…` 已贴不上）。
//! 本文件钉四件事：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（源码可寻址） | `.slint` 三个入口各自带 `accessible-role: button` / `accessible-id` / 非空 `accessible-label` / `accessible-action-default` |
//! | ②（双击语义） | 中央空态**只**挂 `double-clicked`、不挂 `clicked`；`accessible-action-default` 与 `double-clicked` 同落点 `root.add-track()`；提示文案不再写「双击或点击」 |
//! | ③（注册表） | `ElementRegistry::from_view` 里有这三条身份，角色 `Button`，组件指向 `arrangement.slint` |
//! | ④（运行时树） | 空工程活窗口的无障碍树里真能按 id 找到这三个节点（不是只有源码文本） |
//! | ⑤（词表） | 八份 `.po` 都有 `点击添加新轨道` / `双击以新增轨道` 的非空译文，且旧孤儿 `双击或点击此区域添加新轨道` 已清掉 |
//!
//! ⚠ 单 `#[test]`：Slint 平台每线程只能装一次。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::path::Path;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::elements::{ElementKind, ElementRegistry};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;

const TOP: &str = "arrangement-add-track-top-button";
const BOTTOM: &str = "arrangement-add-track-bottom-button";
const EMPTY: &str = "arrangement-empty-drop-zone";

const LANGS: [&str; 8] = [
    "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
];

/// 取 `.slint` 里 `accessible-id: "<id>"` 前后的一段（同一 `TouchArea` 块），
/// 用行级切片做断言：块内必须同时出现 role / label / action，空态入口还必须
/// **没有**裸 `clicked =>`（`double-clicked` 不算）。
fn block_around(src: &str, id: &str) -> String {
    let needle = format!("accessible-id: \"{id}\";");
    let pos = src
        .find(&needle)
        .unwrap_or_else(|| panic!("源码里找不到 `{needle}`"));
    let from = src[..pos].rfind("TouchArea {").unwrap_or(0);
    // 花括号配平：从 `TouchArea {` 起数到闭合的那一个，得到**恰好一个**控件块
    // （不用固定缩进猜，换行/缩进调整不会让断言悄悄扩到隔壁控件）。
    let mut depth = 0i32;
    let mut end = src.len();
    for (off, ch) in src[from..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = from + off + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    src[from..end].to_owned()
}

fn bare_clicked(body: &str) -> Vec<&str> {
    body.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("clicked =>"))
        .collect()
}

#[test]
fn empty_add_track_entries_are_pointer_addressable_and_double_click_only() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let slint =
        std::fs::read_to_string(root.join("ui/arrangement.slint")).expect("读 arrangement.slint");

    // ① 三个入口的源码面。
    for (id, label) in [
        (TOP, "添加新轨道"),
        (BOTTOM, "点击添加新轨道"),
        (EMPTY, "双击以新增轨道"),
    ] {
        let block = block_around(&slint, id);
        assert!(
            block.contains("accessible-role: button"),
            "`{id}` 必须有 accessible-role: button（否则运行时树里不是按钮）"
        );
        assert!(
            block.contains(&format!("accessible-label: @tr(\"{label}\")")),
            "`{id}` 的 accessible-label 必须是 @tr(\"{label}\")（读屏与词表同源）"
        );
        assert!(
            block.contains("accessible-action-default => { root.add-track(); }"),
            "`{id}` 的默认无障碍动作必须落在 root.add-track()"
        );
    }

    // ② 空态只认双击：不再挂 clicked（一次双击的两次 click 会各建一条轨）。
    let empty = block_around(&slint, EMPTY);
    assert!(
        empty.contains("double-clicked => { root.add-track(); }"),
        "空态入口必须挂 double-clicked => root.add-track()"
    );
    assert!(
        bare_clicked(&empty).is_empty(),
        "空态入口不许再挂裸 clicked ⇒ 双击只建一条轨：{:?}",
        bare_clicked(&empty)
    );
    assert!(
        !slint.contains("双击或点击此区域添加新轨道"),
        "提示文案不许再写「双击或点击」：只挂 double-clicked 后它已撒谎"
    );

    // ③ 语义注册表：三条身份都在，角色 Button，组件指向 arrangement.slint。
    let project = yeban_app::host::new_project_archive().project;
    let view = ViewState::from_project(&project).expect("空工程必须能投影");
    let registry = ElementRegistry::from_view(&view);
    for id in [TOP, BOTTOM, EMPTY] {
        let meta = registry
            .get(id)
            .unwrap_or_else(|| panic!("注册表里必须有 `{id}`"));
        assert_eq!(meta.kind, ElementKind::Button, "`{id}` 的注册角色");
        assert_eq!(
            meta.component, "arrangement.slint",
            "`{id}` 的注册组件必须指回 arrangement.slint"
        );
    }

    // ④ 运行时无障碍树：空工程活窗口里按 id 真能找到（⛔ 不是只看源码文本）。
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            ..LiveWiringOptions::default()
        },
    )
    .expect("空工程活界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    for id in [TOP, BOTTOM, EMPTY] {
        assert!(
            find_by_accessible_id(&window, id).is_some(),
            "空工程运行时无障碍树里找不到 `{id}`：空态入口仍不可寻址"
        );
    }

    // ⑤ 词表：八语都有两条新 msgid 的非空译文，且旧孤儿条目已清掉。
    for lang in LANGS {
        let po = std::fs::read_to_string(
            root.join("translations")
                .join(lang)
                .join("LC_MESSAGES/yeban-app.po"),
        )
        .unwrap_or_else(|e| panic!("读 {lang} 词表：{e}"));
        assert!(
            !po.contains("msgid \"双击或点击此区域添加新轨道\""),
            "{lang} 词表里旧孤儿 `双击或点击此区域添加新轨道` 未清掉（i18n 精确集合会被判红）"
        );
        for msgid in ["点击添加新轨道", "双击以新增轨道"] {
            let needle = format!("msgid \"{msgid}\"\nmsgstr \"");
            let at = match po.find(&needle) {
                Some(at) => at,
                None => panic!("{lang} 词表缺 msgid `{msgid}`"),
            };
            let rest = &po[at + needle.len()..];
            let msgstr = rest.split('"').next().unwrap_or("");
            assert!(
                !msgstr.trim().is_empty(),
                "{lang} 词表里 `{msgid}` 的 msgstr 不许为空"
            );
        }
    }
}
