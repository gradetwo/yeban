//! T-FIX-1476：左栏 256px 在长译文（de-DE / ru-RU / fr-FR）下不得硬裁信息。
//!
//! ## 四处修法（逐处声明守卫）
//!
//! | 处 | 锚点 | 修法 |
//! | :--- | :--- | :--- |
//! | ① REGION 空态提示 | `未选中片段 · 在编曲区点一个片段` | `min-width:0` + `horizontal-stretch:1` + `overflow:elide` |
//! | ② 轨道卡顶栏 | `selected-track-badge` 与两枚按钮 | 徽标可收缩并 elide；「更换音色」「均分高度」文字可 elide；按钮 TouchArea 与入口不删 |
//! | ③ 双通道条 | `效果器插槽 (INSERTS)` / `点击 + 插入效果器或音色` / `总线效果器 (BUS INSERTS)` | 三者都可收缩并 elide；`PRE-FADER` 原文保留 |
//! | ④ 浏览器检索 | `检索` / 占位符 / 四枚胶囊 | 标签与占位符 elide；胶囊可收缩且文字 elide；四个筛选入口不删 |
//!
//! 本机 headless（无 DISPLAY/Xvfb）⇒ 不能做像素级截图比对。本判据用
//! **活窗口渲染证据**（三语各抓一帧，尺寸非零且非全黑）＋**逐处声明守卫**
//! 钉住"截断必显省略号"的结构前提；像素级观感仍由 CI/人工视觉门复核。
//!
//! ## 语言前提
//!
//! 活窗口臂显式 `apply_language(DeDe/FrFr/RuRu)`；声明守卫只查源码，与语言无关。

#![allow(unused)]

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::{Tier1Window, golden_evidence, report_line};
use yeban_ui_test_port::{Permission, Size};

const PANEL: &str = include_str!("../ui/left_panel.slint");

/// 返回包含 `anchor` 的那个元素块（从最近的 `Text {` / `Rectangle {` 起到配对右括号）。
fn block_containing(anchor: &str) -> String {
    let pos = PANEL
        .find(anchor)
        .unwrap_or_else(|| panic!("锚点 `{anchor}` 不在 left_panel.slint"));
    let before = &PANEL[..pos];
    let open = before
        .rfind("Text {")
        .or_else(|| before.rfind("Rectangle {"))
        .unwrap_or_else(|| panic!("锚点 `{anchor}` 前找不到元素起始"));
    let rest = &PANEL[open..];
    let mut depth = 0i32;
    let mut end = None;
    for (i, ch) in rest.char_indices() {
        if ch == '{' {
            depth += 1;
        }
        if ch == '}' {
            depth -= 1;
            if depth == 0 {
                end = Some(i + 1);
                break;
            }
        }
    }
    let end = end.unwrap_or_else(|| panic!("锚点 `{anchor}` 所在元素没有配对右括号"));
    rest[..end].to_owned()
}

fn assert_elidable(anchor: &str, label: &str) {
    let block = block_containing(anchor);
    assert!(
        block.contains("min-width: 0;"),
        "{label} 必须可收缩，实得:\n{block}"
    );
    assert!(
        block.contains("overflow: elide;"),
        "{label} 必须有可见省略号，实得:\n{block}"
    );
}

#[test]
fn all_four_left_panel_areas_elide_long_translations() {
    // ① REGION 空态
    assert_elidable(
        "@tr(\"未选中片段 · 在编曲区点一个片段\")",
        "REGION 空态提示",
    );
    // ② 轨道卡顶栏：徽标 + 两枚按钮文字
    assert_elidable("root.selected-track-badge", "轨道徽标");
    assert_elidable("@tr(\"更换音色 [v]\")", "更换音色按钮");
    assert_elidable("@tr(\"均分高度\")", "均分高度按钮");
    // ③ 双通道条三处
    assert_elidable("@tr(\"效果器插槽 (INSERTS)\")", "通道条插槽标题");
    assert_elidable("@tr(\"点击 + 插入效果器或音色\")", "空插槽提示");
    assert_elidable("@tr(\"总线效果器 (BUS INSERTS)\")", "总线效果器标题");
    // ④ 检索标签 + 占位符 + 四枚胶囊
    assert_elidable("@tr(\"检索\")", "检索标签");
    // 占位符原本就 `width: parent.width`（有界），只需 elide 即可显省略号。
    let placeholder = block_containing("@tr(\"搜索音色、插件、采样包...\")");
    assert!(
        placeholder.contains("overflow: elide;"),
        "搜索占位符必须有可见省略号"
    );
    assert!(
        placeholder.contains("width: parent.width") || placeholder.contains("min-width: 0;"),
        "搜索占位符必须被限宽，实得:\n{placeholder}"
    );
    for msg in ["全部", "音色", "效果", "采样"] {
        assert_elidable(&format!("@tr(\"{msg}\")"), &format!("筛选胶囊 {msg}"));
    }
    // 功能入口不许删减：四枚胶囊、两枚按钮、PRE-FADER 信号说明都在。
    for anchor in [
        "@tr(\"更换音色 [v]\")",
        "@tr(\"均分高度\")",
        "\"PRE-FADER\"",
        "@tr(\"全部\")",
        "@tr(\"音色\")",
        "@tr(\"效果\")",
        "@tr(\"采样\")",
    ] {
        assert!(PANEL.contains(anchor), "功能入口 `{anchor}` 不许删除");
    }
}

#[test]
fn left_panel_renders_in_all_three_long_translation_locales() {
    let project = yeban_model::samples::demo_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let mut window = Tier1Window::install(Size::new(1440, 900)).expect("Tier-1 平台");
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("主窗口");
    // 三语长译文 + 两种基线语言（外观/功能不回退的全部语都在此渲染一遍）。
    for lang in [
        Language::DeDe,
        Language::FrFr,
        Language::RuRu,
        Language::ZhCn,
        Language::EnUs,
    ] {
        host::apply_language(&ui, lang);
        let frame = window.capture().expect("三语下都必须能渲染一帧");
        let probe = golden_evidence(&frame).expect("帧必须尺寸非零且非全黑");
        report_line(&format!(
            "[left-panel-i18n] {:?}: {}",
            lang,
            probe.summary()
        ));
    }
}
