//! 片段增益标签按真实 clip_gain_db 渲染（T-FIX-2005573，源 WIN-VAL-141）。
//!
//! 修前：`host::view_to_timeline_blocks` 把非静音片段的标签写死成 "0dB"，
//! -1.5dB 的片段也显示 0dB；`ClipView` 根本不带增益字段。
//!
//! 本判据钉两点：
//! 1. `bridge::clip_gain_label_text` 的行为表（纯函数）；
//! 2. 源码契约：投影层调用该函数，且 `view_to_timeline_blocks` 内
//!    不再有写死的 "0dB" 字面量；`clip_view` 从片段池条目带出真实增益。
//!
//! 行为判据在 CI 跑（`yeban-app` 依赖 Slint/cpal，属 AGENTS.md §5 的
//! 重依赖；app test 目标的本地代码生成在本机 6GB 上 OOM，见回执 §6）。

const HOST: &str = include_str!("../src/host.rs");
const BRIDGE: &str = include_str!("../src/bridge.rs");

use yeban_app::bridge::clip_gain_label_text;

#[test]
fn audio_gain_renders_the_real_db_value() {
    // WIN-141 的夹具值：-1.5dB 的片段此前显示 0dB。
    assert_eq!(clip_gain_label_text(false, Some(-1.5)), "-1.5dB");
    assert_eq!(clip_gain_label_text(false, Some(0.0)), "0dB");
    assert_eq!(clip_gain_label_text(false, Some(2.0)), "2dB");
    assert_eq!(clip_gain_label_text(false, Some(-12.25)), "-12.25dB");
}

#[test]
fn negative_zero_and_non_finite_fall_back_to_unity() {
    // -0.0 折叠为 0.0；非有限值按播放链同一口径（`audio_clip.rs` 的
    // `is_finite … else 0.0`）回退单位增益。
    assert_eq!(clip_gain_label_text(false, Some(-0.0)), "0dB");
    assert_eq!(clip_gain_label_text(false, Some(f32::NAN)), "0dB");
    assert_eq!(clip_gain_label_text(false, Some(f32::INFINITY)), "0dB");
}

#[test]
fn midi_clips_have_no_gain_label() {
    // MIDI 片段没有 clip_gain_db 概念：不显示误导的 "0dB"。
    assert_eq!(clip_gain_label_text(false, None), "");
}

#[test]
fn muted_clips_still_read_muted() {
    assert_eq!(clip_gain_label_text(true, Some(-1.5)), "Muted");
    assert_eq!(clip_gain_label_text(true, None), "Muted");
}

/// 取源码中从 `signature` 开始、到下一个顶层 `fn ` 之前的一段。
fn fn_body<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src.find(signature).expect("projection fn must exist");
    let rest = &src[start..];
    let end = rest[1..].find("\nfn ").map_or(rest.len(), |i| i + 1);
    &rest[..end]
}

#[test]
fn projection_calls_the_formatter_and_hardcodes_nothing() {
    let body = fn_body(HOST, "fn view_to_timeline_blocks");
    assert!(
        body.contains("clip_gain_label_text(clip.muted, clip.gain_db)"),
        "投影必须调用 clip_gain_label_text(clip.muted, clip.gain_db)"
    );
    assert!(
        !body.contains("\"0dB\""),
        "view_to_timeline_blocks 内不得再有写死的 \"0dB\" 字面量"
    );
}

#[test]
fn clip_view_carries_the_real_gain_out_of_the_pool_entry() {
    assert!(
        BRIDGE.contains("pub gain_db: Option<f32>"),
        "ClipView 必须带 gain_db 字段"
    );
    let body = fn_body(BRIDGE, "fn clip_view(");
    assert!(
        body.contains("Some(ClipContent::Audio { asset, gain_db, .. })"),
        "clip_view 必须从 ClipContent::Audio 解构出 gain_db"
    );
}
