//! T-FIX-2020363：片段/轨道右键菜单首项被顶栏遮挡的回归判据。
//!
//! 根因：旧定位以写死的固定菜单高（片段 566px、轨道 458px）钳位，
//! `Math.min(root.height - 固定高, Math.max(0px, y))` 在编曲视口高小于
//! 固定高时算出负原点，菜单顶部伸出编曲区被顶栏盖住，靠前的菜单项
//! 不可见不可点；菜单实际内容高（项数动态增减）与固定高也不一致。
//!
//! 修复形态：定位钳位只定义一处 `clamp-menu-origin`，两菜单共用；
//! 菜单高按内容 preferred-height 取并按整行槽封顶 lanes 视口高
//! （`menu-viewport-height`），超高靠 Flickable 滚动且打开时回顶部，首/末项完整可见。
//!
//! 本文件两层判据：源码钉形（防形态回归）+ 钳位算术模型（动态项数、
//! 点击顶部/底部/右侧边缘、视口小于内容时首末项可见或可滚动到达）。
//! 算术模型与 Slint 侧公式逐字对应，由源码钉形把公式钉在发货代码上。

use std::fs;
use std::path::Path;

fn arrangement() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn shared_clamp_defined_once_and_used_by_both_menus() {
    let source = arrangement();
    assert_eq!(
        source
            .matches("pure function clamp-menu-origin(click: length, menu-size: length, viewport-size: length) -> length {")
            .count(),
        1,
        "钳位逻辑只定义一处"
    );
    assert!(
        source.contains("return Math.max(0px, Math.min(click, viewport-size - menu-size));"),
        "原点必须钳进 [0, 视口-菜单]，菜单大于视口时钳到 0 而不是负数"
    );
    assert_eq!(
        source
            .matches("pure function menu-viewport-height(content-height: length, viewport-height: length) -> length {")
            .count(),
        1,
        "整行视口高度模型只定义一处"
    );
    assert_eq!(
        source.matches("root.menu-viewport-height(").count(),
        2,
        "片段与轨道两菜单高度必须共用同一整行视口函数"
    );
    // 定义 1 处 + 片段菜单 x/y + 轨道菜单 x/y 共 5 处出现。
    assert_eq!(
        source.matches("clamp-menu-origin").count(),
        5,
        "片段与轨道菜单的 x/y 四处定位必须共用同一钳位"
    );
    for binding in [
        "x: root.clamp-menu-origin(root.clip-context-menu-x, self.width, root.width);",
        "y: arr_lanes_container.y + root.clamp-menu-origin(root.clip-context-menu-y - arr_lanes_container.y, self.height, arr_lanes_container.height);",
        "x: root.clamp-menu-origin(root.track-context-menu-x, self.width, root.width);",
        "y: arr_lanes_container.y + root.clamp-menu-origin(root.track-context-menu-y - arr_lanes_container.y, self.height, arr_lanes_container.height);",
    ] {
        assert!(source.contains(binding), "缺失定位绑定: {binding}");
    }
}

#[test]
fn menu_height_follows_content_and_scrolls_instead_of_fixed_height() {
    let source = arrangement();
    assert!(
        !source.contains("566px") && !source.contains("458px"),
        "写死的固定菜单高必须消失，高度按实际内容计算"
    );
    for binding in [
        "height: root.menu-viewport-height(clip_ctx_col.preferred-height, arr_lanes_container.height);",
        "height: root.menu-viewport-height(popup_menu_col.preferred-height, arr_lanes_container.height);",
        "content-height: clip_ctx_col.preferred-height;",
        "content-height: popup_menu_col.preferred-height;",
        "root.clip-menu-scroll-y = 0px;",
        "content-y <=> root.clip-menu-scroll-y;",
        "root.track-menu-scroll-y = 0px;",
        "content-y <=> root.track-menu-scroll-y;",
        "spacing: 1px;",
        "height: 61px;",
    ] {
        assert!(source.contains(binding), "缺失动态高度/滚动绑定: {binding}");
    }
    assert!(
        !source.contains("init => { self.focus(); self.select-all(); }"),
        "增益输入框打开时不得自动聚焦把 Flickable 拽到底部（首项必须初始可见）"
    );
    assert!(
        !source.contains(
            "height: Math.min(clip_ctx_col.preferred-height, arr_lanes_container.height);"
        ) && !source.contains(
            "height: Math.min(popup_menu_col.preferred-height, arr_lanes_container.height);"
        ),
        "两菜单高度必须走整行视口模型，不得保留原始 Math.min 视口钳位"
    );
    // 打开时只存原始点击坐标，钳位在几何绑定处按实际尺寸做。
    for raw in [
        "root.clip-context-menu-x = local-x;",
        "root.clip-context-menu-y = local-y;",
        "root.track-context-menu-x = local-x;",
        "root.track-context-menu-y = local-y;",
    ] {
        assert!(source.contains(raw), "打开菜单应存原始点击坐标: {raw}");
    }
}

/// 与 Slint 侧 `clamp-menu-origin` 逐字对应的算术模型。
fn clamp_origin(click: f32, menu_size: f32, viewport_size: f32) -> f32 {
    0.0f32.max(click.min(viewport_size - menu_size))
}

/// 菜单高 = min(内容高, 视口高, max(1, floor((视口-3)/31))*31 + 3)，
/// 与 Slint 侧 `menu-viewport-height` 逐字对应；只露出整行槽（30px 项+1px 行距），底边不切半行。
fn menu_height(content_height: f32, viewport_height: f32) -> f32 {
    let rows = ((viewport_height - 3.0) / 31.0).floor().max(1.0);
    let fitted = rows * 31.0 + 3.0;
    content_height.min(viewport_height.min(fitted))
}

#[test]
fn first_and_last_items_reachable_for_dynamic_counts_and_edge_clicks() {
    // TrackContextMenuItem 高 30px、行距 1px、列 padding 上下各 4px（arrangement.slint）。
    // 内容高 = 行槽数*31 + 7（clip 增益区按两行槽 61px 计）。
    let item = 30.0f32;
    let padding = 8.0f32;
    let contents = [5.0f32, 16.0, 24.0, 40.0].map(|rows| rows * 31.0 + 7.0);
    // 视口高：上报的紧凑窗口量级（小于旧固定高 566）、中等、高窗口。
    let viewports = [297.0f32, 600.0, 900.0];
    for content in contents {
        for viewport in viewports {
            let height = menu_height(content, viewport);
            // 点击顶部、中间、底部边缘（含越界点击）。
            for click_y in [
                -20.0f32,
                0.0,
                viewport / 2.0,
                viewport - 1.0,
                viewport + 50.0,
            ] {
                let y = clamp_origin(click_y, height, viewport);
                assert!(
                    y >= 0.0,
                    "原点不得为负: y={y} content={content} viewport={viewport}"
                );
                assert!(
                    y + height <= viewport + f32::EPSILON,
                    "菜单不得超出视口底: y={y} height={height} viewport={viewport}"
                );
                // 底边不得切出半行：菜单高落在整行边界（内容内时）。
                if height < content {
                    assert!(
                        ((height - 3.0) % 31.0).abs() < 0.01,
                        "滚动视口高必须落在整行槽边界: height={height}"
                    );
                }
                // 首项初始完整可见：滚动位置为 0 时首项在菜单内且不被裁。
                let first_top = y + padding / 2.0;
                assert!(
                    first_top >= 0.0 && first_top + item <= viewport,
                    "首项必须初始完整可见: first_top={first_top} viewport={viewport}"
                );
                // 末项可滚动到达：最大滚动量下末项底边对齐内容底（扣底 padding 4px）。
                let max_scroll = (content - height).max(0.0);
                let last_bottom_after_scroll = y + content - 4.0 - max_scroll;
                assert!(
                    last_bottom_after_scroll <= viewport + f32::EPSILON
                        && last_bottom_after_scroll - item >= y,
                    "末项滚动后必须完整落在菜单内: bottom={last_bottom_after_scroll} y={y}"
                );
            }
            // 点击右侧边缘：菜单宽 250px（或轨道菜单更宽）不得超出视口右界。
            for (viewport_w, menu_w) in [(1510.0f32, 250.0f32), (800.0, 320.0), (240.0, 240.0)] {
                for click_x in [0.0f32, viewport_w - 1.0, viewport_w + 50.0] {
                    let x = clamp_origin(click_x, menu_w, viewport_w);
                    assert!(x >= 0.0, "x 原点不得为负: x={x}");
                    assert!(
                        x + menu_w <= viewport_w + f32::EPSILON,
                        "菜单不得超出视口右界: x={x} menu_w={menu_w} viewport_w={viewport_w}"
                    );
                }
            }
        }
    }
}
