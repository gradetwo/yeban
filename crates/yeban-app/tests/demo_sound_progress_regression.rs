//! T-FIX-2015989 回归：从头下（resume_from=0）时，服务器对 `Range: bytes=0-` 回的
//! 206 + `Content-Range` 必须被当成总量，界面才有百分比 / ETA。
//!
//! 这个判据在修复前是红的：旧 `resume_plan` 在 `resume_from == 0` 时无条件
//! `total: None`，即使服务器明确回了总大小也丢掉。

#[test]
fn zero_start_range_carries_total_so_ui_can_show_percent() {
    let plan =
        yeban_app::sound_library::resume_plan(0, 206, Some("bytes 0-2281088763/2281088764"), 0);
    assert_eq!(
        plan.total,
        Some(2_281_088_764),
        "从头下时也必须接住服务器给的总量，否则界面只能显示「已下」"
    );
}
