//! ⭐ **SFZ v1 `delay` / `delay_ccN` 的起播延迟**（`ISS-MX3E9IC0-076ED0`）。
//!
//! # 判据表
//!
//! | # | 判据 | 判定量 |
//! | :--- | :--- | :--- |
//! | D1 | 离线 `delay=0.01` @ 48 kHz | 前 480 帧全 0，第 480 帧起与无延迟输出平移一致 |
//! | D2 | `delay_cc1` 按当前 CC 加性调制 | CC=127 ⇒ 480 帧；CC=0 ⇒ 0 帧；CC=64 ⇒ 242 帧（四舍五入） |
//! | D3 | note-off 早于延迟终点 | 整条 region 不播放（输出全 0、`written == 0`） |
//! | D4 | 实时池首块静音、跨块后起播 | 第 0 块全 0；第 256 帧起：`out[223] == 0`、`out[224] != 0` |
//! | D5 | 实时 note-off 在延迟期内 | 声部被取消，整段输出全 0 |
//! | D6 | 实时 note-off 晚于延迟终点 | 延迟前缀仍静音，延迟结束后正常出声 |
//! | D7 | `delay_onccN` 别名与越界 | 别名落同一字段；`delay=101` / `delay_cc1=101` 明确 `FloatOutOfRange` |
//!
//! 注意：所有夹具都**不带包络**（`ampeg_*` 缺省），让「第几帧开始有值」直接就是延迟帧数；
//! 带包络时起音段会从 0 渐变，无法用「首个非零帧」判定。

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

/// 引擎采样率。
const HZ: f32 = 48_000.0;
/// 样本帧数。
const FRAMES: usize = 96_000;
/// 触发音符。
const NOTE: u8 = 60;

/// 常值 PCM（`Arc` 共享，与真实解码路径同形状）。
fn flat(value: f32) -> InMemorySample {
    InMemorySample {
        channels: 1,
        pcm: Arc::new(vec![value; FRAMES]),
        sample_hz: HZ,
        loop_points: None,
    }
}

/// 单区域 SFZ ＋ 一份样本表。
fn one_region(ops: &str, value: f32) -> (SfzInstrument, BTreeMap<String, InMemorySample>) {
    let text = format!("<region> sample=a.wav key=60 {ops}");
    let sfz = SfzInstrument::load(text, &Default::default()).expect("SFZ 必须解析成功");
    let mut table = BTreeMap::new();
    table.insert("a.wav".to_owned(), flat(value));
    (sfz, table)
}

/// 摊平成实时池的 plan。
fn prepare(text: &str) -> PreparedSfz {
    let instrument =
        SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    PreparedSfz::prepare_with_samples(&instrument, &[("a.wav".to_owned(), flat(0.5))], HZ)
        .expect("摊平必须成功")
}

/// 首个**非零**帧；全零返回 `usize::MAX`。
fn first_nonzero(out: &[f32]) -> usize {
    out.iter()
        .position(|sample| *sample != 0.0)
        .unwrap_or(usize::MAX)
}

/// D1／D2 共用：离线渲染一段，返回 `(written, out)`。
fn render_offline(
    sfz: &SfzInstrument,
    table: &BTreeMap<String, InMemorySample>,
    frames: usize,
    cc: Option<&dyn Fn(u8) -> u8>,
) -> (usize, Vec<f32>) {
    let mut out = vec![0.0_f32; frames];
    let written = sfz
        .render_note_into_from_samples_with_cc(table, NOTE, 100, None, None, &mut out, HZ, cc)
        .expect("离线渲染必须成功");
    (written, out)
}

/// D1：固定 `delay` 的离线起播偏移。
#[test]
fn d1_offline_fixed_delay_inserts_480_silent_frames() {
    let (delayed, table) = one_region("delay=0.01", 0.5);
    let (_, delayed_out) = render_offline(&delayed, &table, 1_920, None);
    assert_eq!(
        first_nonzero(&delayed_out),
        480,
        "delay=0.01 s @ 48 kHz ⇒ 480 帧"
    );

    let (plain, plain_table) = one_region("", 0.5);
    let (_, plain_out) = render_offline(&plain, &plain_table, 1_920, None);
    assert_eq!(first_nonzero(&plain_out), 0, "无 delay ⇒ 立即起播");
    // 延迟段之后必须与无延迟输出**逐值一致**（只是平移 480 帧）。
    for index in 480..1_920 {
        assert_eq!(
            delayed_out[index].to_bits(),
            plain_out[index - 480].to_bits(),
            "第 {index} 帧与无延迟输出的第 {} 帧必须逐位一致",
            index - 480
        );
    }
}

/// D2：`delay_ccN` 是「当前 CC 值 × 秒数」的加性调制。
#[test]
fn d2_delay_cc_is_additive_on_the_current_cc_value() {
    let (sfz, table) = one_region("delay_cc1=0.01", 0.5);
    let full = render_offline(
        &sfz,
        &table,
        1_920,
        Some(&|cc| if cc == 1 { 127 } else { 0 }),
    );
    let zero = render_offline(&sfz, &table, 1_920, Some(&|_| 0));
    let half = render_offline(
        &sfz,
        &table,
        1_920,
        Some(&|cc| if cc == 1 { 64 } else { 0 }),
    );

    assert_eq!(first_nonzero(&full.1), 480, "CC1=127 ⇒ 0.01 s ⇒ 480 帧");
    assert_eq!(first_nonzero(&zero.1), 0, "CC1=0 ⇒ 调制为 0 ⇒ 立即起播");
    assert_eq!(
        first_nonzero(&half.1),
        242,
        "CC1=64 ⇒ 0.01 × 64/127 s ⇒ 241.89 帧 ⇒ 四舍五入 242"
    );
    assert_eq!(full.0, 1_920, "written 必须覆盖延迟前缀 + 完整尾段");
}

/// D3：note-off 早于延迟终点 ⇒ 整条 region 不播放。
#[test]
fn d3_offline_note_off_before_delay_end_suppresses_the_region() {
    let (sfz, table) = one_region("delay=0.01", 0.5);
    let mut out = vec![0.0_f32; 1_920];
    let written = sfz
        .render_note_into_from_samples(&table, NOTE, 100, Some(200), None, &mut out, HZ)
        .expect("离线渲染必须成功");
    assert_eq!(written, 0, "延迟期内 note-off ⇒ 一帧都不许写");
    assert!(out.iter().all(|sample| *sample == 0.0), "输出必须全 0");
}

/// D3 的反面：note-off 晚于延迟终点 ⇒ 延迟结束后正常起播、按时结束。
#[test]
fn d3_late_note_off_still_starts_after_the_delay() {
    let (sfz, table) = one_region("delay=0.01", 0.5);
    let mut out = vec![0.0_f32; 1_920];
    let written = sfz
        .render_note_into_from_samples(&table, NOTE, 100, Some(600), None, &mut out, HZ)
        .expect("离线渲染必须成功");
    assert_eq!(written, 600, "写入到 note-off 帧为止");
    assert!(
        out[..480].iter().all(|sample| *sample == 0.0),
        "延迟前缀静音"
    );
    assert!(out[480] != 0.0, "延迟结束那一帧必须出声");
    assert!(
        out[600..].iter().all(|sample| *sample == 0.0),
        "note-off 之后不再写"
    );
}

/// D4：实时池首块静音、跨块后起播。
#[test]
fn d4_realtime_pool_silences_first_block_and_starts_mid_second() {
    let plan = prepare("<region> sample=a.wav key=60 delay=0.01");
    let mut pool = SfzVoicePool::new(HZ);
    assert_eq!(pool.trigger_note(&plan, NOTE, 100, u64::MAX, 1.0, None), 1);

    let mut first = vec![0.0_f32; 256];
    pool.render_into(&plan, 0, &mut first);
    assert!(first.iter().all(|sample| *sample == 0.0), "第 0 块必须全 0");

    let mut second = vec![0.0_f32; 256];
    pool.render_into(&plan, 256, &mut second);
    assert_eq!(second[223], 0.0, "第 223 帧仍在延迟内（绝对帧 479）");
    assert!(second[224] != 0.0, "第 224 帧是绝对帧 480，必须起播");
}

/// D5：实时 note-off 在延迟期内 ⇒ 声部取消，整段静音。
#[test]
fn d5_realtime_note_off_inside_the_delay_cancels_the_voice() {
    let plan = prepare("<region> sample=a.wav key=60 delay=0.01");
    let mut pool = SfzVoicePool::new(HZ);
    assert_eq!(pool.trigger_note(&plan, NOTE, 100, u64::MAX, 1.0, None), 1);
    assert!(
        pool.release_note(&plan, NOTE, 200),
        "延迟期内 note-off 必须被记账/取消"
    );

    let mut out = vec![0.0_f32; 1_024];
    pool.render_into(&plan, 0, &mut out);
    assert!(
        out.iter().all(|sample| *sample == 0.0),
        "取消后不许有任何输出"
    );
}

/// D6：实时 note-off 晚于延迟终点 ⇒ 延迟前缀静音、之后正常出声。
#[test]
fn d6_realtime_note_off_after_the_delay_keeps_the_prefix_silent() {
    let plan = prepare("<region> sample=a.wav key=60 delay=0.01");
    let mut pool = SfzVoicePool::new(HZ);
    assert_eq!(pool.trigger_note(&plan, NOTE, 100, u64::MAX, 1.0, None), 1);
    assert!(
        pool.release_note(&plan, NOTE, 600),
        "延迟结束后的 note-off 必须生效"
    );

    let mut out = vec![0.0_f32; 700];
    pool.render_into(&plan, 0, &mut out);
    assert!(
        out[..480].iter().all(|sample| *sample == 0.0),
        "延迟前缀静音"
    );
    assert!(out[480] != 0.0, "延迟结束必须起播");
    assert!(
        out[600..].iter().all(|sample| *sample == 0.0),
        "note-off 之后静音"
    );
}

/// D7：`delay_onccN` 别名与越界报错。
#[test]
fn d7_alias_and_range_errors_are_explicit() {
    let (sfz, table) = one_region("delay_oncc1=0.01", 0.5);
    let rendered = render_offline(
        &sfz,
        &table,
        1_920,
        Some(&|cc| if cc == 1 { 127 } else { 0 }),
    );
    assert_eq!(first_nonzero(&rendered.1), 480, "别名与 delay_cc1 同语义");

    for (opcode, text) in [
        ("delay", "<region> sample=a.wav key=60 delay=101"),
        ("delay_cc1", "<region> sample=a.wav key=60 delay_cc1=101"),
    ] {
        let error = SfzInstrument::load(text.to_owned(), &Default::default())
            .expect_err("越界必须明确报错，不得静默钳位");
        assert!(
            matches!(
                error,
                yeban_sfz::error::SfzError::FloatOutOfRange { opcode: ref reported, .. }
                    if reported == opcode
            ),
            "{opcode} 越界必须是 FloatOutOfRange，实际 {error:?}"
        );
    }
}
