//! T-FIX-2019734 判据：声相档位文本的 1% 分辨率与无死区（审计 R1739-3 F2）。
//!
//! 手册 `docs/manual/05-mixer-effects.md` 声称：`-5 ⇒ L0`、`-505 ⇒ L50`、`0 ⇒ C`、
//! `1000 ⇒ R100`，分辨率 1%（千分位整除 10），且不设死区。此前全仓没有“L0”字样，
//! 手册指向的 `bridge.rs:14685` 也已越界（全文件 12190 行），断言等于不存在。
//! 本文件把该契约钉在 [`yeban_app::bridge::pan_display`] 上。
//!
//! 红对照：给 `pan_display` 加死区（绝对值 < 10 一律回 `C`）或把 `/ 10` 改成 `/ 33`
//! 时，`no_dead_zone_at_half_percent` / `percent_resolution_is_one_percent` 失败。

use yeban_app::bridge::pan_display;

#[test]
fn center_is_c() {
    assert_eq!(pan_display(0), "C");
}

#[test]
fn no_dead_zone_at_half_percent() {
    // 偏 0.5% 也显示 L0，绝不四舍五入回 C（无死区）。
    assert_eq!(pan_display(-5), "L0");
    assert_eq!(pan_display(5), "R0");
    assert_eq!(pan_display(-4), "L0");
}

#[test]
fn percent_resolution_is_one_percent() {
    // 千分位整除 10：-505‰ ⇒ 50% ⇒ L50；-15‰ ⇒ 1% ⇒ L1（截断，不四舍五入到 2）。
    assert_eq!(pan_display(-505), "L50");
    assert_eq!(pan_display(-15), "L1");
    assert_eq!(pan_display(-10), "L1");
}

#[test]
fn full_left_and_full_right() {
    assert_eq!(pan_display(-1000), "L100");
    assert_eq!(pan_display(1000), "R100");
}

#[test]
fn out_of_range_pan_clamps_to_full_scale() {
    assert_eq!(pan_display(-1500), "L100");
    assert_eq!(pan_display(2500), "R100");
}
