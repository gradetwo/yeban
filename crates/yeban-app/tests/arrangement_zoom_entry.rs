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
        "arrangement-zoom-fit-button",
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
        if id == "arrangement-zoom-fit-button" {
            assert!(
                label.contains("Fit Arrangement") && label.contains("Shift+Z"),
                "Fit 入口标签必须写明全曲总览与快捷键: {label}"
            );
        } else if id.contains("-h-") {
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
        ("arrangement-zoom-fit-button", "Fit", "Shift+Z"),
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
        ("arrangement-zoom-fit-button", "Fit"),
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
        // Fit 按钮走本地化文案 `@tr("适配")`（英文 locale 显示 Fit Arrangement），
        // 其余四个轴向后 glyph 仍是字面量；两者都算“可读 glyph”在源码里。
        let expected = if id == "arrangement-zoom-fit-button" {
            "text: @tr(\"适配\")".to_string()
        } else {
            format!("text: \"{glyph}\"")
        };
        assert!(
            button.contains(&expected),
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
        .find("x: parent.width - 256px")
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

/// T-FIX-977：View 菜单里必须有 `Fit Arrangement (Shift+Z)`，且它命令的是
/// `zoom-to-fit`（宿主落到 `Action::ZoomToFit`，与 Shift+Z 同一动作）。
///
/// 原生 `MenuItem` 不是 `accessible-id` 控件树节点（Slint 的 MenuBar 不暴露叶子；
/// 控件树只登记带 `accessible-id` 的可寻址节点），所以菜单项这一半是**源码精确行 +
/// 命令实跑**两条证据；胶囊那一半由下面的真控件树 + 真点击补足。没有拿字符串
/// 冒充点击行为：命令的 `apply_action` 结果在下一个测试里被真实读数验证。
#[test]
fn fit_menu_item_is_declared_and_commands_the_shared_fit_action() {
    let app = include_str!("../ui/app.slint");
    let view_at = app.find("title: @tr(\"视图\");").expect("必须有视图菜单");
    let diagnostic_at = app[view_at..]
        .find("title: @tr(\"诊断\");")
        .expect("视图菜单之后必须有诊断菜单");
    let view_menu = &app[view_at..view_at + diagnostic_at];
    assert!(
        view_menu.contains("全曲总览 Fit Arrangement (Shift+Z)"),
        "View 菜单必须出现 Fit Arrangement (Shift+Z) 可见文案"
    );
    assert!(
        view_menu.contains("command-execute(\"zoom-to-fit\")"),
        "View 菜单项必须命令 zoom-to-fit（与 Shift+Z 同一落点）"
    );
    assert!(
        !app.contains("全曲总览 Fit Arrangement") || view_menu.contains("全曲总览 Fit Arrangement"),
        "Fit Arrangement 文案必须在视图菜单内，不许只藏在 Help"
    );

    let host = include_str!("../src/host.rs");
    assert_eq!(
        host.matches("\"zoom-to-fit\" =>").count(),
        1,
        "宿主必须恰有一个 zoom-to-fit 命令臂"
    );
    let arm_at = host.find("\"zoom-to-fit\" =>").expect("命令臂");
    let arm: String = host[arm_at..].chars().take(400).collect();
    assert!(
        arm.contains("Action::ZoomToFit"),
        "zoom-to-fit 必须落到既有 Action::ZoomToFit，不许另造 Fit 语义"
    );
    let status = include_str!("../ui/status_bar.slint");
    assert!(
        status.contains("Fit Arrangement (Shift+Z)"),
        "状态栏必须让用户看见 Fit 的 Shift+Z 提示"
    );
}

/// T-FIX-977：胶囊 Fit 是控件树里可寻址的真按钮；点击它、菜单命令和 Shift+Z
/// 三个入口必须落到同一个横向结果。
#[test]
fn fit_capsule_button_is_in_the_control_tree_and_all_entries_share_one_fit() {
    let mut ui = setup();
    let tree = ui.tree_snapshot();
    let node = tree
        .find_by_id("arrangement-zoom-fit-button")
        .expect("控件树必须含胶囊 Fit 按钮");
    assert!(
        node.label.contains("Fit Arrangement") && node.label.contains("Shift+Z"),
        "Fit 按钮的无障碍标签必须公开动作与快捷键: {}",
        node.label
    );
    assert!(node.bounds.is_some(), "Fit 按钮必须有几何包围盒");

    // 起点远大于全曲 fit 档，确保“回到全曲”是可观测的缩小。
    ui.ui().set_roll_ticks_per_pixel(1200);
    let before = ui.ui().get_roll_ticks_per_pixel();
    ui.click_element("arrangement-zoom-fit-button", 15.0, 9.0)
        .expect("胶囊 Fit 按钮必须可真实点击");
    let via_button = ui.ui().get_roll_ticks_per_pixel();
    assert!(
        via_button < before,
        "点击胶囊 Fit 必须把时间轴缩回全曲: {before} -> {via_button}"
    );

    ui.ui().set_roll_ticks_per_pixel(1200);
    ui.ui().invoke_command_execute("zoom-to-fit".into());
    let via_menu_command = ui.ui().get_roll_ticks_per_pixel();
    assert_eq!(
        via_button, via_menu_command,
        "菜单命令和胶囊按钮必须是同一个全曲 fit 结果"
    );

    ui.ui().set_roll_ticks_per_pixel(1200);
    let consumed = ui
        .ui()
        .invoke_key_action("z".into(), true, false, false, false);
    let via_shift_z = ui.ui().get_roll_ticks_per_pixel();
    assert!(consumed, "Shift+Z 必须仍被既有输入表消费");
    assert_eq!(
        via_button, via_shift_z,
        "Fit 按钮、菜单命令、Shift+Z 必须共用 Action::ZoomToFit 的同一结果"
    );
}
