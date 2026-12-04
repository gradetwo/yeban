//! `T-FIX-2005496`：钢琴卷帘三块面必须同时成立 —— 琴键列与网格同高、音符矩形
//! 在网格内可见、网格竖线是 1px 线而不是一拍宽的竖带。
//!
//! 红对照：把 `piano_roll.slint` 的网格线宽度退回 `root.beat-px`，本判据的
//! 「连续宽竖带」扫描会抓到 6px 左右的长暗带（`max_run > 2`）⇒ 红。
//!
//! 截图证据：`submission/evidence/roll-before-crop.png`（修前，竖带）与
//! `roll-after-crop.png`（修后，1px 网格线），由同一条 Tier-1 软件光栅化路径产出。

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use serde_json::{Value, json};
use slint::{ComponentHandle as _, Model as _};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::METHOD_NODE;
use yeban_ui_test_port::port::Permission;

fn settle() {
    slint::platform::update_timers_and_animations();
}

fn node(plane: &mut live::LiveControlPlane, id: &str) -> Value {
    let line = plane.plane().try_line(&request_line(
        1,
        METHOD_NODE,
        Some(json!({"elementId": id})),
    ));
    assert!(!line.is_error(), "ui/node({id}) 失败: {:?}", line.message);
    line.result.expect("ui/node 必须有 result")["node"].clone()
}

fn bounds(node: &Value) -> (f64, f64, f64, f64) {
    let b = &node["bounds"];
    (
        b["x"].as_f64().expect("x"),
        b["y"].as_f64().expect("y"),
        b["width"].as_f64().expect("width"),
        b["height"].as_f64().expect("height"),
    )
}

/// 连续「偏离邻域中位数 > 4 灰阶」的列最长连段（去掉自身左右 2px）。
///
/// 1px 网格线最多命中 1 列；一拍宽的竖带会连成 4–8 列甚至更多。
fn longest_wide_band(
    image: &yeban_ui_test_port::image::Rgb8Image,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
) -> usize {
    let mut columns = Vec::with_capacity(w as usize);
    for x in x0..x0 + w {
        let mut sum = 0.0f64;
        let mut count = 0.0f64;
        for y in y0..y0 + h {
            let [r, g, b] = image.pixel(x, y).expect("像素在网格内");
            sum += f64::from(r) + f64::from(g) + f64::from(b);
            count += 1.0;
        }
        columns.push(sum / (count * 3.0));
    }
    let mut longest = 0usize;
    let mut run = 0usize;
    for (i, value) in columns.iter().enumerate() {
        let mut neighbors = Vec::new();
        for (j, other) in columns.iter().enumerate() {
            if j.abs_diff(i) > 2 && j.abs_diff(i) <= 6 {
                neighbors.push(*other);
            }
        }
        neighbors.sort_by(|a, b| a.partial_cmp(b).expect("有限灰度"));
        let median = neighbors[neighbors.len() / 2];
        if (*value - median).abs() > 4.0 {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest
}

#[test]
fn piano_roll_keys_grid_notes_and_thin_grid_lines() {
    let project = yeban_model::samples::filled_project();
    let ui = build_live_ui_with(&project, &LiveWiringOptions::default()).expect("真实界面装配");
    let window = ui.ui().clone_strong();
    window.set_show_lower_dock(true);
    window.invoke_apply_dock_tab("pianoroll".into());
    settle();

    let mut plane = ui.into_control_plane(Permission::Interactive);
    let roll = node(&mut plane, "piano-roll");
    let keys = node(&mut plane, "piano-roll-keys");
    let grid = node(&mut plane, "piano-roll-grid");
    for (label, node) in [("piano-roll", &roll), ("keys", &keys), ("grid", &grid)] {
        assert_eq!(node["visible"], true, "{label} 必须在 pianoroll tab 下可见");
    }
    let (_roll_x, _roll_y, roll_w, _roll_h) = bounds(&roll);
    let (keys_x, keys_y, keys_w, keys_h) = bounds(&keys);
    let (grid_x, grid_y, grid_w, grid_h) = bounds(&grid);
    // ① 琴键列必须与网格同高、同起止：不是只画到半截。
    assert_eq!(keys_y, grid_y, "琴键列与网格必须同顶");
    assert_eq!(keys_h, grid_h, "琴键列必须全高（与网格同高）");
    assert!(keys_w >= 48.0, "琴键列宽度 {keys_w} 必须容得下黑白键");
    assert!(keys_x < grid_x, "琴键列必须在网格左侧");
    // ② 网格必须铺满卷帘余宽，而不是缩成一条。
    assert!(
        grid_w >= roll_w - keys_w - 16.0,
        "网格宽 {grid_w} / 卷帘宽 {roll_w} 未铺满"
    );
    assert!(grid_h >= 120.0, "网格高 {grid_h} 过低");

    // ③ 工程里的每一颗音符都得在网格内画出正宽正高的矩形。
    let ids = window.get_note_ulids();
    assert!(ids.row_count() > 0, "夹具必须至少有一颗音符");
    for index in 0..ids.row_count() {
        let ulid = ids.row_data(index).expect("音符身份");
        let note = node(&mut plane, &format!("note-{ulid}-rect"));
        assert_eq!(note["visible"], true, "音符 {ulid} 必须可见");
        let (x, y, w, h) = bounds(&note);
        assert!(w >= 1.0 && h >= 1.0, "音符 {ulid} 尺寸 {w}x{h} 为空");
        assert!(
            x >= grid_x && x + w <= grid_x + grid_w + 0.5,
            "音符 {ulid} 横向越出网格: x={x} w={w} grid={grid_x}..{}",
            grid_x + grid_w
        );
        assert!(
            y >= grid_y && y + h <= grid_y + grid_h + 0.5,
            "音符 {ulid} 纵向越出网格: y={y} h={h} grid={grid_y}..{}",
            grid_y + grid_h
        );
    }

    // ④ 渲染面：网格内不得出现一拍宽的竖带（1px 线最多 1–2 列）。
    let image = plane.capture().expect("抓一帧钢琴卷帘");
    let x0 = grid_x as u32 + 200;
    let y0 = grid_y as u32 + 2;
    let w = grid_w as u32 - 240;
    let h = grid_h as u32 - 4;
    let longest = longest_wide_band(&image, x0, y0, w, h);
    assert!(
        longest <= 2,
        "网格内出现 {longest}px 连续宽竖带（应为 1px 线）；修前 beat-px 竖带至少 4px"
    );
}
