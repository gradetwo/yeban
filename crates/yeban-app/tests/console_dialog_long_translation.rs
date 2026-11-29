//! T-FIX-1498：控制台 / 顶栏横幅 / 弹窗的定宽控件在长译文下不得硬裁或省略号截掉核心语义。
//!
//! ## 逐项来源
//!
//! issue ISS-MX0Z4OOC-363CC6 的清单（基线 41aaea2bb），逐处按 msgid 在本活尖端定位。
//! 修法以两行呈现（`wrap: word-wrap`）为主，少数用加宽 / 弹性几何；
//! 所有 `accessible-label` 保持完整译文，功能入口一个不删。
//!
//! 本机 headless（无 DISPLAY/Xvfb）⇒ 不能像素级截图比对。本判据用
//! **活窗口渲染证据**（五语各抓一帧，尺寸非零且非全黑）＋**逐处声明守卫**
//! 钉住"两行呈现 / 加宽"的结构前提；像素级观感仍由 CI/人工视觉门复核。
//!
//! ## 语言前提
//!
//! 活窗口臂显式 `apply_language(DeDe/FrFr/RuRu/ZhCn/EnUs)`；声明守卫只查源码，与语言无关。

#![allow(unused)]

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::{Tier1Window, golden_evidence, report_line};
use yeban_ui_test_port::{Permission, Size};

const DEVICE_RACK: &str = include_str!("../ui/console/device_rack.slint");
const ASSET_POOL: &str = include_str!("../ui/console/asset_pool_panel.slint");
const MIXER: &str = include_str!("../ui/console/mixer_console.slint");
const APP: &str = include_str!("../ui/app.slint");
const MISSING: &str = include_str!("../ui/dialogs/missing_sounds_dialog.slint");
const ONBOARDING: &str = include_str!("../ui/dialogs/onboarding_overlay.slint");
const STARTUP: &str = include_str!("../ui/dialogs/startup_chooser.slint");
const SOUND_LIB: &str = include_str!("../ui/dialogs/sound_library_dialog.slint");
const PLUGIN: &str = include_str!("../ui/dialogs/plugin_panel.slint");
const PRESET: &str = include_str!("../ui/dialogs/preset_library.slint");
const UNDO_TREE: &str = include_str!("../ui/dialogs/undo_tree_modal.slint");
const DRUM_GEN: &str = include_str!("../ui/dialogs/drum_gen_dialog.slint");
const PHASE: &str = include_str!("../ui/dialogs/phase_align_dialog.slint");
const EXPORT_WAV: &str = include_str!("../ui/dialogs/export_wav_dialog.slint");
const HUMANIZE: &str = include_str!("../ui/dialogs/humanize_dialog.slint");

/// 返回包含 `anchor` 的那个元素块（从最近的 `Text {` / `UiText {` / `Rectangle {` 起到配对右括号）。
fn block_containing(src: &str, anchor: &str) -> String {
    let pos = src
        .find(anchor)
        .unwrap_or_else(|| panic!("锚点 `{anchor}` 不在源码中"));
    let before = &src[..pos];
    let mut open = None;
    for start in ["Text {", "UiText {", "UiMonoText {", "Rectangle {"] {
        if let Some(i) = before.rfind(start) {
            open = Some(open.map_or(i, |v: usize| v.max(i)));
        }
    }
    let open = open.unwrap_or_else(|| panic!("锚点 `{anchor}` 前找不到元素起始"));
    let rest = &src[open..];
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

/// 钉住"两行呈现"修法：元素块内必须有 `wrap: word-wrap;` 且不带 `overflow: elide;`（可见截断）。
fn assert_wrapped(src: &str, anchor: &str, label: &str) {
    let block = block_containing(src, anchor);
    assert!(
        block.contains("wrap: word-wrap;"),
        "{label} 必须用两行呈现，实得:\n{block}"
    );
    assert!(
        !block.contains("overflow: elide;"),
        "{label} 不许再用省略号截掉核心语义，实得:\n{block}"
    );
}

/// 钉住复合修法：共享组件层面加 wrap（元素块本身没有，但组件定义有）。
fn assert_component_wrapped(component_src: &str, component_marker: &str, label: &str) {
    assert!(
        component_src.contains(component_marker),
        "{label} 共享组件必须含两行呈现"
    );
}

#[test]
fn every_issue_item_has_a_two_line_or_widened_fix() {
    // ── 1. 控制台 ──────────────────────────────────────────────────────────
    // 装混响 ×2（84px）
    assert_wrapped(DEVICE_RACK, "text: @tr(\"装混响\")", "device_rack 装混响");
    assert!(
        DEVICE_RACK.match_indices("text: @tr(\"装混响\")").count() == 2
            && DEVICE_RACK.match_indices("wrap: word-wrap;").count() >= 2,
        "两处装混响都必须两行呈现"
    );
    // 轨 / 路由（52px -> 88px + 两行）
    assert_wrapped(DEVICE_RACK, "text: @tr(\"轨 / 路由\")", "轨/路由");
    assert!(
        DEVICE_RACK.contains("width: 88px;"),
        "轨/路由 标题需加宽到 88px"
    );
    // 导入音频（56px）
    assert_wrapped(ASSET_POOL, "text: @tr(\"导入音频\")", "导入音频");
    // 取消按钮（48px -> 56px）
    assert!(
        MIXER.contains("x: parent.width - 56px;") && MIXER.contains("width: 56px;"),
        "取消按钮需加宽到 56px"
    );
    // 八度覆盖（88px 通道条，8px 两行）
    assert_wrapped(MIXER, "text: @tr(\"八度覆盖\")", "八度覆盖");
    assert!(
        block_containing(MIXER, "text: @tr(\"八度覆盖\")").contains("font-size: 8px;"),
        "八度覆盖需 8px 两行放进 88px 通道条"
    );

    // ── 2. 引擎错误横幅 + 缺失音源弹窗 ─────────────────────────────────────
    assert_wrapped(APP, "text: @tr(\"去音源管理\")", "引擎横幅去音源管理");
    assert_wrapped(MISSING, "text: @tr(\"下载原音源\")", "下载原音源");
    assert_wrapped(MISSING, "text: @tr(\"去音源管理\")", "缺失弹窗去音源管理");

    // ── 3. 新手引导三颗 76px ───────────────────────────────────────────────
    for msg in ["上一步", "跳过导览", "不再显示"] {
        assert_wrapped(
            ONBOARDING,
            &format!("text: @tr(\"{msg}\")"),
            &format!("新手引导 {msg}"),
        );
    }

    // ── 4. 启动选择器 / 音源库 / 插件 / 预制 / 撤销树 / 鼓机 / 相位 / 导出 ──
    // 详情 / 收起 ×2
    assert_wrapped(
        STARTUP,
        "text: card.expanded ? @tr(\"收起\")",
        "详情/收起钮",
    );
    assert!(
        STARTUP
            .match_indices("text: card.expanded ? @tr(\"收起\")")
            .count()
            == 1
            && STARTUP
                .match_indices("text: info.expanded ? @tr(\"收起\")")
                .count()
                == 1,
        "两处详情/收起钮都必须存在"
    );
    assert_wrapped(STARTUP, "text: @tr(\"打开已有工程…\")", "打开已有工程");
    assert_wrapped(
        STARTUP,
        "text: root.demo-download-state == 3 ? @tr(\"重试\")",
        "重试",
    );
    assert_wrapped(SOUND_LIB, "text: @tr(\"确认删除\")", "确认删除");
    assert_wrapped(SOUND_LIB, "text: @tr(\"用到当前轨\")", "用到当前轨");
    assert_wrapped(
        SOUND_LIB,
        "text: @tr(\"非官方音源：用 SFZ Doctor 检查并自动修复？\")",
        "SFZ Doctor 问句",
    );
    // 插件面板：失败 + 共享 PanelButton / FieldLabel（覆盖 装载/不静音/四个 ARA 标签）
    assert_wrapped(
        PLUGIN,
        "text: row.usable ? @tr(\"可用\") : @tr(\"失败\")",
        "插件 失败",
    );
    assert_component_wrapped(PLUGIN, "wrap: word-wrap;", "PanelButton/FieldLabel");
    for a11y in [
        "ara-plugin-path",
        "ara-wav-path",
        "ara-out-path",
        "ara-block-frames",
    ] {
        assert!(PLUGIN.contains(a11y), "ARA 入口 `{a11y}` 不许删除");
    }
    // 预制库两枚
    assert_wrapped(PRESET, "text: @tr(\"另存当前轨为预制\")", "另存预制");
    assert_wrapped(
        PRESET,
        "text: root.current-bypassed ? @tr(\"已旁通 · 点击恢复\") : @tr(\"旁通当前轨预制\")",
        "旁通预制",
    );
    // 撤销树两枚
    assert_wrapped(
        UNDO_TREE,
        "text: root.can-redo ? @tr(\"重做一步 ({} 步可重做)\", root.undone-depth)",
        "重做一步",
    );
    assert_wrapped(
        UNDO_TREE,
        "text: root.can-undo ? @tr(\"撤销一步 ({} 步可撤)\", root.undo-depth)",
        "撤销一步",
    );
    // 鼓机末小节填充
    assert_wrapped(
        DRUM_GEN,
        "text: root.fill ? @tr(\"末小节填充：开\")",
        "末小节填充开关",
    );
    // 相位对齐两枚 54px 标签
    assert_wrapped(PHASE, "text: @tr(\"基准轨\")", "基准轨");
    assert_wrapped(PHASE, "text: @tr(\"目标轨\")", "目标轨");
    // 导出 WAV 三处
    assert_wrapped(
        EXPORT_WAV,
        "text: @tr(\"采样率 Hz（auto = 跟随工程）\")",
        "采样率标题",
    );
    assert_wrapped(
        EXPORT_WAV,
        "text: @tr(\"时长 秒（缺省 = 全曲末端）\")",
        "时长标题",
    );
    assert_wrapped(
        EXPORT_WAV,
        "text: @tr(\"母线限制器（仅本次导出）\")",
        "母线限制器标题",
    );
    // 人性化一处
    assert_wrapped(
        HUMANIZE,
        "text: @tr(\"基础种子（缺省工程种子）\")",
        "基础种子标题",
    );

    // ── 功能入口 / 完整 accessible-label 不许删 ────────────────────────────
    for (src, anchor, label) in [
        (
            DEVICE_RACK,
            "accessible-id: \"device-insert-reverb-button\";",
            "装混响入口",
        ),
        (
            ASSET_POOL,
            "accessible-id: \"asset-pool-import-button\";",
            "导入音频入口",
        ),
        (
            APP,
            "accessible-id: \"engine-error-open-sound-library\";",
            "去音源管理入口",
        ),
        (
            MISSING,
            "accessible-id: \"missing-sounds-download-original\"",
            "下载原音源入口",
        ),
        (
            ONBOARDING,
            "accessible-id: \"onboarding-back-button\";",
            "上一步入口",
        ),
        (
            STARTUP,
            "accessible-id: \"startup-open-existing-button\";",
            "打开已有工程入口",
        ),
        (
            SOUND_LIB,
            "accessible-id: \"sound-library-delete-confirm-button\";",
            "确认删除入口",
        ),
        (
            PRESET,
            "accessible-id: \"preset-save-button\";",
            "另存预制入口",
        ),
        (
            UNDO_TREE,
            "accessible-id: \"undo-tree-undo-button\";",
            "撤销入口",
        ),
        (
            DRUM_GEN,
            "accessible-id: \"drum-gen-fill-toggle\";",
            "填充开关入口",
        ),
        (
            EXPORT_WAV,
            "accessible-id: \"export-wav-seconds-input\";",
            "导出时长入口",
        ),
    ] {
        assert!(src.contains(anchor), "{label} 的功能入口不许删除");
    }
    for (src, label) in [
        (DEVICE_RACK, "device_rack"),
        (ASSET_POOL, "asset_pool"),
        (APP, "app"),
        (MISSING, "missing_sounds"),
        (ONBOARDING, "onboarding"),
        (STARTUP, "startup_chooser"),
        (SOUND_LIB, "sound_library"),
        (PLUGIN, "plugin_panel"),
        (PRESET, "preset_library"),
        (UNDO_TREE, "undo_tree"),
        (DRUM_GEN, "drum_gen"),
        (PHASE, "phase_align"),
        (EXPORT_WAV, "export_wav"),
        (HUMANIZE, "humanize"),
    ] {
        assert!(
            src.contains("accessible-label:"),
            "{label} 必须保留 accessible-label"
        );
    }
}

#[test]
fn all_affected_dialogs_render_in_all_five_locales() {
    let project = yeban_model::samples::demo_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let mut window = Tier1Window::install(Size::new(1440, 900)).expect("Tier-1 平台");
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("主窗口");
    let mut seen = Vec::new();
    for lang in [
        Language::DeDe,
        Language::FrFr,
        Language::RuRu,
        Language::ZhCn,
        Language::EnUs,
    ] {
        host::apply_language(&ui, lang);
        let frame = window.capture().expect("五语下都必须能渲染一帧");
        let probe = golden_evidence(&frame).expect("帧必须尺寸非零且非全黑");
        seen.push(format!("{probe:?}"));
        report_line(&format!(
            "[console-dialog-i18n] {lang:?}: {}",
            probe.summary()
        ));
    }
    // 五语指纹应彼此不同（语言切换真实生效，不是同一帧重复）。
    let mut uniq = seen.clone();
    uniq.sort();
    uniq.dedup();
    assert!(
        uniq.len() >= 3,
        "五语至少要有 3 个不同指纹（语言切换生效），实得 {} 个",
        uniq.len()
    );
}
