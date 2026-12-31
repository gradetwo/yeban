//! T-FIX-2020618：上下文菜单竖向溢出裁切 + clip 菜单点外不关闭。
//!
//! ISS-MYA3XMHV-0FAFCD：两菜单按编曲 root 高钳位，root 含 lanes 画布
//! 上方 chrome，超高菜单顶边伸进 chrome 区被盖，clip 首项不可见；
//! track 内容超高滚动无指示，末项半裁。
//! ISS-MYA3XOZ3-469554：clip 菜单是编曲区内 FocusScope overlay，
//! 点外关闭只在画布内生效；track 菜单是 PopupWindow 故正常。
//!
//! 修复形态：clip 菜单改 PopupWindow close-on-click-outside；两菜单
//! 高度封顶 lanes 高、y 钳入 lanes；超高时滚动条指示；clip 滚动打开清零。

use std::fs;
use std::path::Path;

fn arrangement() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn clip_menu_is_popup_window_with_outside_dismiss() {
    let source = arrangement();
    assert!(
        source.contains("clip-context-popup := PopupWindow {"),
        "片段菜单必须是 PopupWindow，点外任意位置关闭"
    );
    assert!(
        !source.contains("if root.clip-context-open : FocusScope"),
        "旧 overlay 形态必须消失"
    );
    // 两菜单同为 close-on-click-outside。
    assert_eq!(
        source
            .matches("close-policy: close-on-click-outside;")
            .count(),
        2,
        "片段与轨道菜单都必须点外关闭"
    );
    for binding in [
        "clip-context-popup.show();",
        "clip-context-popup.close();",
        "root.clip-menu-scroll-y = 0px;",
        "content-y <=> root.clip-menu-scroll-y;",
    ] {
        assert!(source.contains(binding), "缺失绑定: {binding}");
    }
}

#[test]
fn menus_clamp_inside_lanes_not_root() {
    let source = arrangement();
    for binding in [
        "y: arr_lanes_container.y + root.clamp-menu-origin(root.clip-context-menu-y - arr_lanes_container.y, self.height, arr_lanes_container.height);",
        "y: arr_lanes_container.y + root.clamp-menu-origin(root.track-context-menu-y - arr_lanes_container.y, self.height, arr_lanes_container.height);",
        "height: root.menu-viewport-height(clip_ctx_col.preferred-height, arr_lanes_container.height);",
        "height: root.menu-viewport-height(popup_menu_col.preferred-height, arr_lanes_container.height);",
        "spacing: 1px;",
        "height: 61px;",
        // 超高滚动指示两处。
        "if clip_ctx_col.preferred-height > parent.height : Rectangle {",
        "if popup_menu_col.preferred-height > parent.height : Rectangle {",
    ] {
        assert!(source.contains(binding), "缺失绑定: {binding}");
    }
    assert!(
        !source.contains("self.height, root.height)"),
        "竖向钳位不得再以 root 高为视口"
    );
}

/// 与 Slint 侧 lanes 钳位 + 整行视口模型对应的算术模型（issue 实测几何，逻辑 px：
/// lanes 高 292、clip 内容约 686、track 内容约 300，150% 缩放）。
fn menu_y(click_y: f32, lanes_y: f32, lanes_h: f32, content_h: f32) -> (f32, f32) {
    let rows = ((lanes_h - 3.0) / 31.0).floor().max(1.0);
    let fitted = rows * 31.0 + 3.0;
    let height = content_h.min(lanes_h.min(fitted));
    let y = lanes_y + 0.0f32.max((click_y - lanes_y).min(lanes_h - height));
    (y, height)
}

#[test]
fn first_item_visible_and_last_reachable_in_issue_geometry() {
    let (lanes_y, lanes_h) = (42.0f32, 292.0f32);
    for (content, click) in [
        (686.0f32, 200.0f32),
        (686.0, 42.0),
        (300.0, 100.0),
        (300.0, 333.0),
    ] {
        let (y, height) = menu_y(click, lanes_y, lanes_h, content);
        assert!(y >= lanes_y, "菜单顶不得伸进 lanes 上方 chrome: y={y}");
        assert!(
            y + height <= lanes_y + lanes_h + f32::EPSILON,
            "菜单底不得超出 lanes: y={y} height={height}"
        );
        // 整行槽边界：滚动视口高 = rows*31+3，不切半行。
        if height < content {
            assert!(
                ((height - 3.0) % 31.0).abs() < 0.01,
                "整行视口高必须落在行槽边界: height={height}"
            );
        }
        // 首项（padding 4 + 项高 30）初始完整可见。
        assert!(y + 4.0 + 30.0 <= lanes_y + lanes_h, "首项必须完整可见");
        // 末项滚动到底后完整落在菜单内（内容底扣 4px bottom padding）。
        let max_scroll = (content - height).max(0.0);
        assert!(
            y + content - 4.0 - max_scroll <= lanes_y + lanes_h + f32::EPSILON,
            "末项滚动后必须完整可见"
        );
    }
}
