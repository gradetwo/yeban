//! 钢琴卷帘横向行线必须 1:1 可见（T-FIX-2005509 / T-WIN-VAL-...）。
//!
//! 旧写法把非 C 行的底边线画成 `Tokens.bg-lane2`：yeban 扁平主题下该值
//! `#272c31` 与 `roll-lane-black` 完全相同、与 `roll-lane-white` `#2d3238`
//! 几乎相同 ⇒ 横线等于没画，只剩竖向条带。改用按 `grid-strength` 派生的
//! `grid-row`；C 行仍走 `grid-bar` 档。
//!
//! 本文件是源码级判据（AGENTS.md §5：本机不编译 Slint 重依赖；1:1/3x
//! 目视渲染交 CI），并与 `texture_selection.rs` 的旧钉子形成红对照。

const ROLL: &str = include_str!("../ui/console/piano_roll.slint");
const TOKENS: &str = include_str!("../ui/tokens.slint");

#[test]
fn non_c_row_line_uses_visible_grid_row_token() {
    assert!(
        ROLL.contains(
            "background: (root.row-pitch(lane_index).mod(12) == 0) ? Tokens.grid-bar : Tokens.grid-row;"
        ),
        "非 C 行底边线必须走 grid-row，C 行保持 grid-bar"
    );
    assert!(
        !ROLL.contains(": Tokens.bg-lane2;\n") || !ROLL.contains("row-pitch(lane_index).mod(12)"),
        "行底边线不得再写 bg-lane2（与车道同色）"
    );
}

#[test]
fn grid_row_token_is_derived_from_grid_strength() {
    assert!(
        TOKENS.contains("out property <color> grid-row: skin-grid-row.mix(bg-lane"),
        "grid-row 必须由 skin-grid-row 经 grid-strength 派生"
    );
    assert!(
        TOKENS.contains("grid-strength: 0")
            && TOKENS.contains("grid-fade: grid-strength == 0 ? 0.55"),
        "默认强度档必须存在（轻 = 0.55 fade）"
    );
}

#[test]
fn vertical_grid_still_uses_tick_derived_step() {
    assert!(
        ROLL.contains("grid-step-ticks") && ROLL.contains("grid-bar-ticks"),
        "竖向网格仍须由 tick 步长派生（T-FIX-2004961）"
    );
    assert!(
        ROLL.contains("由宿主按缩放算出"),
        "grid-step-ticks 注释须写明由宿主按缩放算出（T-FIX-2004961 口径）"
    );
}
