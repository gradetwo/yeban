//! T-FIX-2016744 判据：Pan UIA RangeValue 越界不得静默钳位（裁决 3931 F-02）。
//!
//! 轨道声相与主控声相共用 `pan_from_set_value` 单一口径：域外（含非有限）
//! 返回 `None`，两处调用方走 `report_rejected_with_reason` 可见拒绝、值不变；
//! 域内（含极值 ±100）行为不变、无误报。

use yeban_app::host::pan_from_set_value;

#[test]
fn t2016744_pan_set_value_out_of_range_is_rejected_not_clamped() {
    // 越界：拒绝（None），不再钳到 ±1.0 静默成功。
    assert_eq!(pan_from_set_value(250.0), None);
    assert_eq!(pan_from_set_value(-250.0), None);
    assert_eq!(pan_from_set_value(100.1), None);
    assert_eq!(pan_from_set_value(-100.1), None);
    // 非有限：既有拒绝口径不变。
    assert_eq!(pan_from_set_value(f32::NAN), None);
    assert_eq!(pan_from_set_value(f32::INFINITY), None);
    assert_eq!(pan_from_set_value(f32::NEG_INFINITY), None);
}

#[test]
fn t2016744_pan_set_value_in_range_unchanged() {
    // 极值与域内：行为不变、无误报（6 轨写入读回的百分比口径同此）。
    assert_eq!(pan_from_set_value(100.0), Some(1.0));
    assert_eq!(pan_from_set_value(-100.0), Some(-1.0));
    assert_eq!(pan_from_set_value(0.0), Some(0.0));
    assert_eq!(pan_from_set_value(50.0), Some(0.5));
    assert_eq!(pan_from_set_value(-25.0), Some(-0.25));
}
