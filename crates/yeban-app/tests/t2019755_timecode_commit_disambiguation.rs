//! T-FIX-2019755 判据：走带时间码敲入（`timecode_commit_tick_from_text`）的
//! 四种写法消歧边界。
//!
//! 敲入文本有四个互相覆盖的分支（纯小节号 / `小节:拍` / `小节:拍:tick` / `时:分:秒`，
//! 外加 `小节.拍.beat 内 tick`），三段式靠 `c >= 60 || parts[2].len() >= 3` 在
//! 「tick」与「时:分:秒」之间二选一。判据前该消歧零覆盖（`tests/` 下命中 0），
//! 边界一旦被人「顺手简化」成单条件就没人红。此处只钉住既有语义，不改语义。

use yeban_app::bridge::TimecodeGrid;
use yeban_app::host::timecode_commit_tick_from_text;

/// 4/4 一拍 960 tick、一小节 3840 tick；跨度取得足够大以避开末端夹取。
const BAR: u64 = 3840;
const SPAN: u64 = 10_000_000;
const BPM: f64 = 60.0;

fn commit(text: &str) -> Option<u64> {
    let grid = TimecodeGrid::from_time_signature(4, 4);
    assert!(grid.is_some(), "4/4 网格必须可构建");
    timecode_commit_tick_from_text(text, grid, BAR, SPAN, BPM)
}

fn commit_at(text: &str, bpm: f64) -> Option<u64> {
    let grid = TimecodeGrid::from_time_signature(4, 4);
    timecode_commit_tick_from_text(text, grid, BAR, SPAN, bpm)
}

/// 纯小节号：小节 4 = 前面三小节。
#[test]
fn bare_bar_number_is_one_based_bar() {
    assert_eq!(commit("4"), Some(3 * BAR), "「4」= 第 4 小节起点");
    assert_eq!(commit("  1 "), Some(0), "首尾空白不得改变小节号语义");
}

/// `小节:拍`：两段式只认小节与拍，绝不当时分秒。
#[test]
fn bar_beat_pair_is_two_segment_form() {
    assert_eq!(
        commit("2:3"),
        Some(BAR + 2 * 960),
        "「2:3」= 第 2 小节第 3 拍"
    );
}

/// `小节:拍:tick`：tick 段成立时直接相加，不进秒换算（补零到三位或 c>=60 两种入口）。
#[test]
fn bar_beat_tick_is_offset_in_ticks() {
    assert_eq!(
        commit("3:1:960"),
        Some(2 * BAR + 960),
        "「3:1:960」= 第 3 小节 1 拍 + 960 tick"
    );
    assert_eq!(
        commit("1:2:060"),
        Some(960 + 60),
        "c>=60 同样落进 tick 读法"
    );
}

/// 未补零且不足 60 的第三段按**时分秒**读（既有消歧口径，刻意如此）：
/// 想敲 tick 必须补零到三位或 >=60，避免「1:2:3」被误解成 3 tick。
#[test]
fn unpadded_small_third_segment_reads_as_clock_time() {
    // 1h2m3s = 3723 s，60 BPM 下每秒 960 tick。
    assert_eq!(
        commit("1:2:3"),
        Some(3_723 * 960),
        "「1:2:3」= 3723 秒，不是 3 tick"
    );
}

/// 三位 tick 边界：`003` 必须读成 tick=3，而不是 3 秒。
#[test]
fn three_digit_tick_segment_forces_tick_reading() {
    assert_eq!(
        commit("1:2:003"),
        Some(960 + 3),
        "「1:2:003」是 tick=3；若读成 3 秒会得到 {:.0} tick 量级",
        3.0 * BPM / 60.0 * 960.0
    );
    // 两位数但补零到三位同样按 tick 读，避免「059」被当 59 秒。
    assert_eq!(
        commit("1:2:059"),
        Some(960 + 59),
        "「1:2:059」按 tick=59 读"
    );
}

/// `时:分:秒`：第三段 < 60 且不足三位时按秒换算。
#[test]
fn hours_minutes_seconds_segment_converts_by_bpm() {
    // 1h2m59s = 3779s，60 BPM 下每秒 960 tick。
    assert_eq!(commit("1:2:59"), Some(3_779 * 960), "「1:2:59」= 3779 秒");
    assert_eq!(commit("0:0:1"), Some(960), "「0:0:1」= 1 秒（时/分可为 0）");
}

/// `c >= 60` 走 tick 版：`1:2:60` 是 60 tick，不是 1 分 0 秒的边界混淆。
#[test]
fn third_segment_from_sixty_up_is_ticks() {
    assert_eq!(commit("1:2:60"), Some(960 + 60), "「1:2:60」按 tick=60 读");
    assert_eq!(commit("1:1:960"), Some(960), "「1:1:960」按 tick=960 读");
}

/// 点分写法 `小节.拍.beat 内 tick` 与冒号 tick 口径一致。
#[test]
fn dotted_form_matches_colon_tick_form() {
    assert_eq!(
        commit("1.2.3"),
        commit("1:2:003"),
        "点分与冒号 tick 结果必须同为 963"
    );
    assert_eq!(commit("1.2.3"), Some(960 + 3));
}

/// 非法输入响亮拒绝：返回 `None`，不静默回退成小节号或 0。
#[test]
fn malformed_input_is_rejected_not_silently_clamped() {
    for bad in [
        "",                                            // 空
        "   ",                                         // 纯空白
        "0:1:060",                                     // tick 读法下小节 0
        "1:0:060",                                     // tick 读法下拍 0
        "0:1",                                         // 两段式小节 0
        "1:0",                                         // 两段式拍 0
        "1:2:3:4",                                     // 四段
        "a:1:2",                                       // 非数字
        "1:2:x",                                       // tick 段非数字
        "1.2",                                         // 点分缺一段
        "1.2.3.4",                                     // 点分多一段
        "1:60:30",                                     // 时分秒里分钟越界
        "-1",                                          // 负数小节
        "1:2:340282366920938463463374607431768211456", // 溢出 u64
    ] {
        assert_eq!(commit(bad), None, "「{bad}」必须被拒绝");
    }
    // 时分秒分支允许「0 时」，但绝不许静默变成 0 tick。
    assert_eq!(
        commit("0:1:2"),
        Some(62 * 960),
        "「0:1:2」= 1 分 2 秒，合法"
    );
}

/// 时:分:秒分支同样拒绝不合法 BPM（不静默回退成 tick 读法）。
#[test]
fn seconds_form_rejects_non_positive_bpm() {
    assert_eq!(commit_at("1:2:30", 0.0), None, "BPM=0 时秒换算无法定义");
    assert_eq!(commit_at("1:2:30", -60.0), None, "负 BPM 必须拒绝");
    assert_eq!(commit_at("1:2:30", f64::NAN), None, "NaN BPM 必须拒绝");
}

/// 末端夹取：结果永不超过跨度右缘（越界不静默溢出到视图外）。
#[test]
fn result_is_clamped_to_span() {
    let grid = TimecodeGrid::from_time_signature(4, 4);
    assert_eq!(
        timecode_commit_tick_from_text("900", grid, BAR, 5_000, BPM),
        Some(5_000),
        "远超跨度的小节号夹取到 span"
    );
}
