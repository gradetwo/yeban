//! T-FIX-2021153 回归：混音器 PAN 滑块键盘可聚焦、方向键可调。
//!
//! 缺陷：轨道/主控 PAN 只有 UiMonoText（accessible slider）+ 鼠标
//! TouchArea，无 FocusScope/forward-focus，Tab 到不了、方向键静默失效；
//! 同屏 Fader/Knob 均有 FocusScope + 方向键。修复后 PAN 与 Fader 同口径：
//! forward-focus 到 FocusScope，Left/Right ±1、PageUp/PageDown ±10、
//! Home/End 到 -100/100，钳位后走既有 a11y set-value 提交；
//! 鼠标按下同时聚焦，accessible increment/decrement 一并补齐。

fn read(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn mixer_pan_sliders_are_keyboard_focusable_and_adjustable() {
    let mixer = read("ui/console/mixer_console.slint");
    // 轨道与主控各一个 FocusScope + forward-focus。
    assert_eq!(
        mixer.matches("forward-focus: track_pan_focus;").count(),
        1,
        "轨道 PAN 须 forward-focus"
    );
    assert_eq!(
        mixer.matches("forward-focus: master_pan_focus;").count(),
        1,
        "主控 PAN 须 forward-focus"
    );
    assert!(mixer.contains("track_pan_focus := FocusScope"));
    assert!(mixer.contains("master_pan_focus := FocusScope"));
    // 方向键/Page/Home/End 两处同口径。
    for key in [
        "Key.LeftArrow",
        "Key.RightArrow",
        "Key.PageUp",
        "Key.PageDown",
        "Key.Home",
        "Key.End",
    ] {
        assert_eq!(
            mixer.matches(key).count(),
            2,
            "{key} 须轨道+主控各一处，实际 {}",
            mixer.matches(key).count()
        );
    }
    // 步进走既有 a11y set-value（钳位 -100..100），不新开提交路径。
    assert!(mixer.contains("root.mixer-pan-a11y-set-value(track_index,"));
    assert!(mixer.contains("root.mixer-master-pan-a11y-set-value("));
    // accessible increment/decrement 补齐（与 Fader 同口径）。
    assert_eq!(mixer.matches("accessible-action-increment").count(), 2);
    assert_eq!(mixer.matches("accessible-action-decrement").count(), 2);
    // 鼠标按下聚焦，之后方向键立即生效。
    assert!(mixer.contains("track_pan_focus.focus();"));
    assert!(mixer.contains("master_pan_focus.focus();"));
    // 焦点可见：获焦时 PAN 文本换色。
    assert!(mixer.contains("track_pan_focus.has-focus"));
    assert!(mixer.contains("master_pan_focus.has-focus"));
}
