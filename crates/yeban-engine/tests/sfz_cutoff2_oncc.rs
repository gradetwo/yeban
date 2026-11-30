//! **T-FIX-2003217 判据**：第二级滤波的 `cutoff2` / `resonance2` CC 调制接线。
//!
//! # 缺口（开工前实测）
//!
//! `cutoff2_ccN` / `cutoff2_curveccN` / `resonance2_ccN` 在 `ModTarget` 里没有格子，
//! `parse_modulation_name` 也没有分支 ⇒ 落进**未知 opcode**（响亮告警、不生效）。
//! 静态 `cutoff2=` 一直生效（`Region::filter_cutoff2`），所以缺口只在逐块可变那一半。

use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, SfzInstrument};
use yeban_sfz::modulation::{ModTarget, ModUnit};

const HZ: f32 = 48_000.0;

fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f32::from((state >> 8) as u16) / 65_536.0 - 0.5
        })
        .collect()
}

fn sample(pcm: Vec<f32>) -> InMemorySample {
    InMemorySample {
        pcm: Arc::new(pcm),
        channels: 1,
        sample_hz: HZ,
        loop_points: None,
    }
}

fn render_offline(
    text: &str,
    source: &InMemorySample,
    cc: Option<&dyn Fn(u8) -> u8>,
    frames: usize,
) -> Vec<f32> {
    let instrument = SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 解析");
    let mut out = vec![0.0f32; frames];
    let written = instrument
        .render_note_into_with_cc(source, 60, 127, cc, 0.0, &mut out, HZ)
        .expect("离线渲染");
    assert_eq!(written, frames, "整段必须写满");
    out
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|sample| sample.to_bits()).collect()
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |worst, &v| worst.max(v.abs()))
}

fn assert_audible(samples: &[f32], what: &str) {
    let peak = peak(samples);
    assert!(peak > 1e-3, "{what}：输出峰值 {peak:e} 太小（空判风险）");
}

#[test]
fn the_cutoff2_and_resonance2_families_land_in_the_modulation_table() {
    let text = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                cutoff2=1000 resonance2=3 cutoff2_oncc1=2000 resonance2_oncc1=20\n";
    let instrument = SfzInstrument::load(text.to_owned(), &Default::default()).expect("解析");
    let rows: Vec<(ModTarget, u8, f32)> = instrument
        .with_instrument(|parsed| {
            parsed.regions()[0]
                .cc_modulations()
                .iter()
                .map(|item| (item.target, item.cc, item.delta))
                .collect()
        })
        .expect("重解析");
    assert_eq!(
        rows,
        vec![
            (ModTarget::Cutoff2, 1, 2000.0),
            (ModTarget::Resonance2, 1, 20.0)
        ]
    );
    assert_eq!(ModTarget::Cutoff2.mod_unit(), ModUnit::Hertz);
    assert_eq!(ModTarget::Resonance2.mod_unit(), ModUnit::Decibels);
    assert_eq!(ModTarget::Cutoff2.delta_range(), (-24_000.0, 24_000.0));
    assert_eq!(ModTarget::Resonance2.delta_range(), (-40.0, 40.0));
}

#[test]
fn a_cutoff2_cc_delta_lands_exactly_where_the_static_opcode_would() {
    const FRAMES: usize = 8_192;
    let source = sample(noise(FRAMES + 1_024, 0x5eed));
    let with_cc = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                   cutoff2=1000 cutoff2_oncc1=2000\n";
    let static_cutoff = "<region> sample=a.wav key=60 pitch_keycenter=60 cutoff2=3000\n";
    let hot = |_: u8| 127u8;
    let modulated = render_offline(with_cc, &source, Some(&hot), FRAMES);
    let reference = render_offline(static_cutoff, &source, None, FRAMES);
    assert_audible(&modulated, "CC1=127 的被调制腿");
    assert_audible(&reference, "静态 cutoff2=3000 的参照腿");
    assert_eq!(
        bits(&modulated),
        bits(&reference),
        "`cutoff2=1000 ＋ cutoff2_oncc1=2000`（CC1=127）必须与 `cutoff2=3000` 逐位相同"
    );
    let cold = render_offline(with_cc, &source, Some(&|_: u8| 0u8), FRAMES);
    assert_ne!(bits(&cold), bits(&modulated), "CC1=0 与 127 必须不同");
}

#[test]
fn a_resonance2_cc_delta_lands_exactly_where_the_static_opcode_would() {
    const FRAMES: usize = 8_192;
    let source = sample(noise(FRAMES + 1_024, 0x0bad_5eed));
    let with_cc = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                   cutoff2=1000 resonance2=4 resonance2_oncc1=20\n";
    let static_resonance = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                            cutoff2=1000 resonance2=24\n";
    let hot = |_: u8| 127u8;
    let modulated = render_offline(with_cc, &source, Some(&hot), FRAMES);
    let reference = render_offline(static_resonance, &source, None, FRAMES);
    assert_audible(&modulated, "CC1=127 的被调制腿");
    assert_audible(&reference, "静态 resonance2=24 的参照腿");
    assert_eq!(
        bits(&modulated),
        bits(&reference),
        "`resonance2=4 ＋ resonance2_oncc1=20`（CC1=127）必须与 `resonance2=24` 逐位相同"
    );
}

#[test]
fn a_cutoff2_modulation_without_the_second_filter_is_loudly_registered() {
    let text = "<region> sample=a.wav key=60 pitch_keycenter=60 cutoff2_cc1=100\n";
    let instrument = SfzInstrument::load(text.to_owned(), &Default::default()).expect("解析");
    assert!(
        instrument.warnings().iter().any(|warning| matches!(
            warning,
            yeban_sfz::parser::Warning::ModulationWithoutSecondFilter { .. }
        )),
        "cutoff2 缺失时第二级被 bypass，必须留下醒目告警而不是静默丢弃"
    );
}
