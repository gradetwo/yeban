//! T-FIX-2019257 A 部分回归判据：时间码在预备拍期间可视文本显示「预备」，
//! 可访问值（accessible-label / accessible-value）必须**同步**为同一个本地化文案，
//! 不能停留在时间码 —— 否则读屏用户听到的读数与屏幕上看到的读数分叉。
//!
//! 源文本级判据（与 `t2016736_routing_send_reachable.rs` 同款写法）：
//! 改前红（三个 a11y 位点都用 `root.timecode-text`），改后绿（统一走
//! `root.timecode-display-text`）。红对照见回执。

use std::path::Path;

fn transport_bar() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/transport_bar.slint");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// 可视文本与 a11y 共用一个属性：预备态两边都是「预备」，非预备态都是时间码。
#[test]
fn timecode_display_text_switches_on_count_in() {
    let src = transport_bar();
    let flat: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("private property <string> timecode-display-text:")
            && flat.contains("root.record-count-in-visible ? @tr(\"预备\") : root.timecode-text;"),
        "必须存在 timecode-display-text = 预备态 @tr(\"预备\") / 非预备态 timecode-text 的唯一显示属性"
    );
}

/// 三处 a11y 位点（外层按钮的 value、读数的 label 与 value）都跟随该属性。
#[test]
fn timecode_accessible_values_follow_the_visible_text() {
    let src = transport_bar();
    assert_eq!(
        src.matches("accessible-value: root.timecode-display-text;")
            .count(),
        2,
        "外层按钮 accessible-value 与读数 accessible-value 都必须走 timecode-display-text"
    );
    assert!(
        src.contains("accessible-label: root.timecode-display-text;"),
        "读数 accessible-label 必须走 timecode-display-text"
    );
    assert!(
        src.contains("text: root.timecode-display-text;"),
        "读数可视文本必须与 a11y 同一个属性（两边不再分叉）"
    );
}

/// 预备态的判定仍然是走带栏的同一个布尔量，不另造第二份条件。
#[test]
fn count_in_state_has_a_single_source() {
    let src = transport_bar();
    assert_eq!(
        src.matches("root.record-count-in-visible ? @tr(\"预备\")")
            .count(),
        1,
        "「预备」文案只在一处出现（timecode-display-text），避免可视与 a11y 各自维护条件"
    );
}
