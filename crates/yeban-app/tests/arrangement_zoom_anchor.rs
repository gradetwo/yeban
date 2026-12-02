//! 编曲区缩放锚点判据：指针下的 tick / 行内点在缩放前后留在屏幕同一位置。

use yeban_app::host;

#[test]
fn horizontal_wheel_keeps_pointer_tick_under_the_pointer() {
    let old_tpp = 10;
    let old_scroll = 200.0;
    let pointer_content_px = 700.0;
    let anchor_tick = host::tick_at_content_px(pointer_content_px, old_tpp);
    assert_eq!(anchor_tick, 7_000);

    let screen_x = pointer_content_px - old_scroll;
    let new_scroll = host::horizontal_scroll_for_anchor(anchor_tick, screen_x, 7, 10_000.0, 800.0);
    assert!((new_scroll - 500.0).abs() < 0.001);
    assert!((anchor_tick as f32 / 7.0 - new_scroll - 500.0).abs() < 0.001);
}

#[test]
fn horizontal_button_keeps_playhead_under_the_playhead() {
    let playhead_tick = 6_000;
    let old_scroll = 200.0;
    let old_screen_x = playhead_tick as f32 / 10.0 - old_scroll;
    let new_scroll =
        host::horizontal_scroll_for_anchor(playhead_tick, old_screen_x, 7, 10_000.0, 800.0);
    assert!((playhead_tick as f32 / 7.0 - new_scroll - old_screen_x).abs() < 0.001);
}

#[test]
fn vertical_wheel_keeps_pointer_row_point_under_the_pointer() {
    let old_rows: Vec<(f32, f32)> = (0..30).map(|i| (i as f32 * 54.0, 54.0)).collect();
    let pointer_y = 5.0 * 54.0 + 10.0;
    let (row, fraction) = host::row_anchor(&old_rows, pointer_y);
    assert_eq!(row, 5);
    assert!((fraction - 10.0 / 54.0).abs() < 0.001);

    let new_rows: Vec<(f32, f32)> = (0..30).map(|i| (i as f32 * 64.8, 64.8)).collect();
    let new_scroll = host::vertical_scroll_for_anchor(100.0, pointer_y, row, fraction, &new_rows);
    let new_pointer_y = new_rows[row].0 + fraction * 64.8;
    assert!((new_pointer_y - new_scroll - (pointer_y - 100.0)).abs() < 0.001);
}

#[test]
fn vertical_button_keeps_user_scroll_offset() {
    let old_rows: Vec<(f32, f32)> = (0..30).map(|i| (i as f32 * 54.0, 54.0)).collect();
    let new_rows: Vec<(f32, f32)> = (0..30).map(|i| (i as f32 * 64.8, 64.8)).collect();
    let scroll = host::vertical_scroll_for_anchor(100.0, 0.0, 0, 0.0, &new_rows);
    assert_eq!(scroll, 100.0);
    assert_eq!(old_rows.len(), new_rows.len());
}
