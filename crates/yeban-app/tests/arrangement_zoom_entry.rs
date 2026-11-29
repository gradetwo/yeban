// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! T-FIX-887：编曲区缩放入口在控件树里可见、标签写明快捷键/滚轮修饰键，
//! 且点击后 `roll-ticks-per-pixel` 真的变化。
//!
//! T-FIX-976：入口还必须在**肉眼**层面可发现 —— 11px 轴向后 glyph、
//! 悬停公开完整说明（与无障碍标签同文）、胶囊描边/投影从标尺带里脱出来。
//!
//! 红对照：删掉 arrangement.slint 里四个缩放键的 `accessible-id`（或
//! elements.rs 的登记）⇒ 第一条即红；断开 `zoom-h-step` 接线 ⇒ 第二条红；
//! 删掉任一按钮的 `TooltipBubble` ⇒ 第三条红。
#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;
use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use std::rc::Rc;
use yeban_app::ui::Theme;
use yeban_ui_test_port::port::Permission;

fn setup() -> live::LiveUi {
    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(yeban_app::undo::UndoPort::new(
        yeban_app::undo::UndoSession::open(
            "<zoom-entry>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("undo session"),
    ));
    build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(undo),
            ..LiveWiringOptions::default()
        },
    )
    .expect("live ui")
}

#[test]
fn zoom_entries_are_visible_in_the_control_tree_with_shortcut_labels() {
    let mut ui = setup();
    let tree = ui.tree_snapshot();
    for id in [
        "arrangement-zoom-h-out-button",
        "arrangement-zoom-h-in-button",
        "arrangement-zoom-v-out-button",
        "arrangement-zoom-v-in-button",
    ] {
        let node = tree
            .find_by_id(id)
            .unwrap_or_else(|| panic!("控件树必须含缩放入口 `{id}`"));
        let label = node.label.as_str();
        // 修饰键名不随语言变（滚轮一词随语言变），只钉修饰键本身。
        if id.contains("-h-") {
            assert!(
                label.contains("Shift+Alt"),
                "横向缩放标签必须写明滚轮修饰键: {label}"
            );
        } else {
            assert!(
                label.contains("Alt"),
                "纵向缩放标签必须写明滚轮修饰键: {label}"
            );
        }
        assert!(node.bounds.is_some(), "缩放入口必须有几何: {id}");
    }
}

#[test]
fn clicking_the_visible_zoom_button_changes_horizontal_zoom() {
    let mut ui = setup();
    // 起点钉在全曲 fit 上限之下：fit 钳位（T-FIX-979）会让超限起点的往返
    // 落在 fit 档而非原值，那不是本判据要钉的往返性质。
    ui.ui().set_roll_ticks_per_pixel(6);
    let before = ui.ui().get_roll_ticks_per_pixel();
    // 走 Slint 生成的 GUI 回调（与按钮 `zoom-h-step(true)` 同一条入口），
    // ⛔ 不手写 op、不直接改属性。
    ui.ui().invoke_zoom_h_step(true);
    let after = ui.ui().get_roll_ticks_per_pixel();
    assert!(
        after < before,
        "点 H+ 必须真的放大时间轴: {before} -> {after}"
    );
    ui.ui().invoke_zoom_h_step(false);
    let restored = ui.ui().get_roll_ticks_per_pixel();
    assert_eq!(
        restored, before,
        "H− 必须回到原缩放: {before} -> {restored}"
    );
}

/// T-FIX-976：四个按钮必须有 11px 轴向后 glyph，悬停真的弹出与
/// 无障碍标签同文的完整说明；胶囊本身要有能脱离标尺带的描边/投影。
///
/// 红对照：把任一按钮的 `TooltipBubble` 删掉（或把 `is-visible` 断开）
/// ⇒ 本判据在 `hover_element` 后拿到空提示而红；把 `font-size: 11px`
/// 退回 9.5px / glyph 退回 `H−` ⇒ 源码段断言红。
#[test]
fn hovering_zoom_buttons_shows_the_full_shortcut_tip() {
    let mut ui = setup();
    let theme = ui.ui().global::<Theme<'_>>();
    theme.set_show_tooltips(true);

    let cases = [
        ("arrangement-zoom-h-out-button", "↔−", "Shift+Alt"),
        ("arrangement-zoom-h-in-button", "↔+", "Shift+Alt"),
        ("arrangement-zoom-v-out-button", "↕−", "Alt"),
        ("arrangement-zoom-v-in-button", "↕+", "Alt"),
    ];

    for (id, _glyph, shortcut) in cases {
        let label = ui
            .tree_snapshot()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("控件树必须含缩放入口 `{id}`"))
            .label
            .clone();
        assert!(
            label.contains(shortcut),
            "无障碍标签必须写明滚轮修饰键 `{shortcut}`: {label}"
        );

        // 运行面：指针真的进入按钮，tooltip 必须公开同一份完整说明。
        ui.hover_element(id)
            .unwrap_or_else(|err| panic!("悬停 `{id}` 失败: {err}"));
        let theme = ui.ui().global::<Theme<'_>>();
        assert!(theme.get_has_hover_tip(), "悬停 `{id}` 后必须激活浮动提示");
        assert_eq!(
            theme.get_hover_tip().as_str(),
            label,
            "`{id}` 的 tooltip 必须与无障碍标签同文，普通用户能看到完整说明"
        );
    }
}

/// 静态契约：按钮源码段带可读 glyph、≥11px 字号与 TooltipBubble；
/// 胶囊带可扫视描边与轻投影（运行面证据在上一条活窗口判据）。
#[test]
fn contract_button_source_segments_carry_glyph_size_and_tooltip() {
    let source = include_str!("../ui/arrangement.slint");
    let cases = [
        ("arrangement-zoom-h-out-button", "↔−"),
        ("arrangement-zoom-h-in-button", "↔+"),
        ("arrangement-zoom-v-out-button", "↕−"),
        ("arrangement-zoom-v-in-button", "↕+"),
    ];
    for (id, glyph) in cases {
        // 源码段：从本按钮的 accessible-id 到下一个按钮的 id 之前。
        let start = source
            .find(&format!("accessible-id: \"{id}\""))
            .unwrap_or_else(|| panic!("arrangement.slint 缺 `{id}`"));
        let end = source[start + "accessible-id:".len()..]
            .find("accessible-id:")
            .map_or(source.len(), |offset| {
                start + "accessible-id:".len() + offset
            });
        let button = &source[start..end];
        assert!(
            button.contains(&format!("text: \"{glyph}\"")),
            "`{id}` 必须使用可读轴向后 glyph `{glyph}`"
        );
        let font_px = button
            .split("font-size: ")
            .nth(1)
            .and_then(|tail| tail.split("px").next())
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or_else(|| panic!("`{id}` 缺可解析的 font-size"));
        assert!(
            font_px >= 11.0,
            "`{id}` 的可见字符必须 ≥11px，实得 {font_px}px"
        );
        assert!(
            button.contains("TooltipBubble"),
            "`{id}` 必须挂悬停 tooltip"
        );
    }

    // 胶囊与标尺带的静止帧区分：浅色半透明描边 + 轻投影，而不是旧
    // alpha 0.07 的 hairline（那层在标尺带上几乎不可见）。
    let capsule_start = source
        .find("x: parent.width - 130px")
        .expect("缩放胶囊锚点");
    let capsule_end = source[capsule_start..]
        .find("HorizontalLayout")
        .map_or(source.len(), |offset| capsule_start + offset);
    let capsule = &source[capsule_start..capsule_end];
    assert!(
        capsule.contains("border-color: Tokens.ruler-ink.with-alpha(0.55)"),
        "胶囊必须有可扫视的浅色描边"
    );
    assert!(
        capsule.contains("drop-shadow-blur: 4px"),
        "胶囊必须有脱离标尺带的轻投影"
    );
}
