//! **消费侧判据：`eg06_time1_oncc109` 真的改变滑音时长**
//! （`ISS-MX3E9BBC-E5BAA2`）。
//!
//! 解析侧 E1–E3 在 `yeban-sfz/tests/pitch_eg_eg06.rs`；这里只证明包络被引擎
//! 消费：同一 region、同一触发，只改 CC109 ⇒ 同一时刻的音高不同（CC=127 的
//! `time1` 更长，滑音还没走完；CC=0 已按静态 `time1` 到达目标）。
//!
//! 修复前 `eg06_*` 被解析成 unknown ⇒ 两路都恒 440 Hz，判据红。

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

/// 采样率（Hz）。
const HZ: f32 = 48_000.0;
/// 渲染块长（帧）。
const BLOCK: usize = 4096;
/// 测频窗口（帧）：10 ms。
const WINDOW: usize = 480;

/// 夹具：`eg06_pitch_oncc141` 绝对半音差 12 ⇒ 起点 -1200 cents；
/// `eg06_time1=0.1`，CC109 满量程再加 0.3 秒。
const REGION: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
     eg06_level0=-1 eg06_level1=0 eg06_time1=0.1 \
     eg06_pitch_oncc141=100 eg06_time1_oncc109=0.3\n";

/// 过零率推频率（与 `sfz_portamento.rs::frequency_of` 同款）。
fn frequency_of(window: &[f32]) -> f32 {
    let mut crossings = Vec::new();
    for index in 1..window.len() {
        let (before, after) = (window[index - 1], window[index]);
        if before < 0.0 && after >= 0.0 {
            let magnitude = before.abs() + after.abs();
            if magnitude > 0.0 {
                crossings.push((index - 1) as f32 + before.abs() / magnitude);
            }
        }
    }
    if crossings.len() < 2 {
        return 0.0;
    }
    let span = crossings[crossings.len() - 1] - crossings[0];
    if span <= 0.0 {
        return 0.0;
    }
    (crossings.len() - 1) as f32 * HZ / span
}

/// 触发一个 60 号音（先触发 48 制造 `porta_delta = 12`），按给定 CC 渲染 3 块。
fn render(plan: &PreparedSfz, cc: &dyn Fn(u8) -> u8) -> Vec<f32> {
    let mut pool = SfzVoicePool::new(HZ);
    // 48 号音不命中区域（key=60）⇒ 不建声部，只推进 `last_key`。
    pool.trigger_note(plan, 48, 127, u64::MAX, 1.0, Some(cc));
    pool.trigger_note(plan, 60, 127, u64::MAX, 1.0, Some(cc));
    let mut out = Vec::with_capacity(3 * BLOCK);
    let mut block = vec![0.0f32; BLOCK];
    for index in 0..3 {
        block.fill(0.0);
        pool.render_into_with_cc(plan, (index * BLOCK) as u64, &mut block, Some(cc));
        out.extend_from_slice(&block);
    }
    out
}

/// E4：CC109=127 的有效 `time1` 是 0.4 s，CC=0 是 0.1 s ⇒ 0.16 s 处音高不同。
#[test]
fn e4_padded_eg_six_time1_cc_modulates_the_audible_glide() {
    let sfz =
        SfzInstrument::load(REGION.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    let sample = InMemorySample::sine(440.0, HZ, 48_000);
    let plan = PreparedSfz::prepare(&sfz, &sample, HZ).expect("摊平必须成功");

    let slow = render(&plan, &|_| 127);
    let fast = render(&plan, &|_| 0);
    // 0.15 s 起的 10 ms 窗：fast（time1=0.1 s）已到 440 Hz；
    // slow（time1=0.4 s）还在 -720 cents 附近（≈289 Hz）。
    let slow_hz = frequency_of(&slow[7_200..7_200 + WINDOW]);
    let fast_hz = frequency_of(&fast[7_200..7_200 + WINDOW]);
    println!("[eg06/E4] 0.16 s 音高：CC109=127 → {slow_hz:.1} Hz，CC=0 → {fast_hz:.1} Hz");
    assert!(
        (fast_hz - 440.0).abs() < 30.0,
        "CC=0 必须按静态 time1 到达 440 Hz，实读 {fast_hz} Hz"
    );
    assert!(
        slow_hz < 340.0,
        "CC109=127 的 time1 更长，0.16 s 时仍在低音区，实读 {slow_hz} Hz"
    );
    assert!(
        slow_hz + 60.0 < fast_hz,
        "CC 调制必须可听：slow {slow_hz} Hz 应显著低于 fast {fast_hz} Hz"
    );
}
