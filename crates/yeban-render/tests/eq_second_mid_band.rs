//! T-FIX-2005119 判据：第二中频段（high-mid）——设备参数 → 插入链投影 → 渲染跟随。
//!
//! 覆盖：① `eq_mid2_*` / `mid2_*` 经 `InsertChain::from_devices` 落到
//! `ChannelStripParams.eq.mid2_*`（只写第二中频段也能武装通道条）；② `response_db`
//! 在 3000 Hz 跟随 `mid2_gain`；③ 真实渲染（`ChannelStrip`）在 3000 Hz 跟随
//! `mid2_gain`，`mid2_gain = 0` 与平坦逐位相同；④ 既有中频段（1000 Hz）不回归。
//!
//! 红对照：本文件的判据 ① 在未修复树上**编译失败**（`mid2_*` 字段与名字不存在）；
//! 判据 ②③ 在未修复树上 `response_db` / 渲染根本不含第二中频段，增益读数为 0 dB。

use yeban_dsp::channel_strip::{ChannelStrip, ChannelStripParams};
use yeban_dsp::shaping::EqParams;
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue};
use yeban_render::inserts::InsertChain;

const SR: u32 = 48_000;
const BPM: f64 = 120.0;

fn param(name: &str, value: f32) -> ParameterValue {
    ParameterValue {
        name: name.to_owned(),
        value,
        unit: None,
    }
}

fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "FX".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| param(name, *value))
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 判据 ①：第二中频段的三个名字投影进通道条，且只写第二中频段就能武装 EQ。
#[test]
fn mid2_names_project_into_the_strip() {
    let chain = InsertChain::from_devices(
        &[effect(&[
            ("eq_mid2_gain", -4.0),
            ("eq_mid2_freq", 3_500.0),
            ("mid2_q", 1.2),
        ])],
        SR,
        BPM,
    );
    let eq = chain.eq().expect("第二中频段名字是已识别参数，应武装 EQ");
    assert_eq!(eq.mid2_gain.to_bits(), (-4.0f32).to_bits());
    assert_eq!(eq.mid2_freq.to_bits(), 3_500.0f32.to_bits());
    assert_eq!(eq.mid2_q.to_bits(), 1.2f32.to_bits());
    // 未写的既有段保持缺省。
    assert_eq!(eq.mid_gain.to_bits(), 0.0f32.to_bits());
    assert_eq!(eq.mid_freq.to_bits(), 1_000.0f32.to_bits());
    assert_eq!(eq.mid_q.to_bits(), 0.9f32.to_bits());
}

/// 判据 ②：幅频响应在第二中频段的中心频率跟随 `mid2_gain`；既有中频段不回归。
#[test]
fn mid2_response_follows_gain_at_its_band() {
    let boosted = EqParams {
        mid2_gain: 12.0,
        mid2_freq: 3_000.0,
        mid2_q: 0.9,
        ..EqParams::default()
    };
    let at_band = boosted.response_db(3_000.0, SR as f32);
    assert!(
        (10.5..=13.5).contains(&at_band),
        "mid2_gain +12 dB 应在 3000 Hz 读到约 +12 dB，实测 {at_band:.2} dB"
    );
    let flat = EqParams::default().response_db(3_000.0, SR as f32);
    assert!(
        flat.abs() < 0.05,
        "缺省第二中频段在 3000 Hz 应近乎 0 dB，实测 {flat:.3} dB"
    );
    // 既有中频段：1000 Hz、mid_gain +12，仍读到约 +12 dB（第二中频段缺省不干扰）。
    let mid_boosted = EqParams {
        mid_gain: 12.0,
        mid_freq: 1_000.0,
        mid_q: 0.9,
        ..EqParams::default()
    };
    let mid_at_band = mid_boosted.response_db(1_000.0, SR as f32);
    assert!(
        (10.5..=13.5).contains(&mid_at_band),
        "既有 mid_gain +12 dB 应在 1000 Hz 读到约 +12 dB，实测 {mid_at_band:.2} dB"
    );
}

/// 只开 EQ 级的通道条参数（关掉压缩/低通，隔离 EQ 本身的增益；否则缺省压缩器
/// 会把 +12 dB 的信号压回去，量不到 EQ 的真实增益）。
fn eq_only_params(eq: EqParams) -> ChannelStripParams {
    ChannelStripParams {
        eq,
        compressor_enabled: false,
        filter_enabled: false,
        ..ChannelStripParams::DEFAULT
    }
}

fn sine(freq: f32, frames: usize) -> Vec<f32> {
    let mut phase = 0.0f32;
    let step = 2.0 * std::f32::consts::PI * freq / SR as f32;
    (0..frames)
        .map(|_| {
            phase += step;
            phase.sin() * 0.25
        })
        .collect()
}

fn render(params: ChannelStripParams, freq: f32) -> Vec<f32> {
    let frames = SR as usize;
    let input = sine(freq, frames);
    let mut left = input.clone();
    let mut right = input;
    let mut strip = ChannelStrip::new(params, SR as f32);
    strip.process_stereo(&mut left, &mut right);
    left
}

fn steady_rms(samples: &[f32]) -> f32 {
    // 跳过前 0.25 s（滤波器建立），只量稳态。
    let tail = &samples[SR as usize / 4..];
    let mean_square = tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32;
    mean_square.sqrt()
}

fn db(ratio: f32) -> f32 {
    20.0 * ratio.log10()
}

/// 判据 ③：真实渲染在 3000 Hz 跟随 `mid2_gain`；`mid2_gain = 0` 与平坦逐位相同。
#[test]
fn mid2_gain_moves_the_rendered_sine() {
    let boosted_params = eq_only_params(EqParams {
        mid2_gain: 12.0,
        mid2_freq: 3_000.0,
        mid2_q: 0.9,
        ..EqParams::default()
    });
    let flat_params = eq_only_params(EqParams::default());
    let boosted =
        db(steady_rms(&render(boosted_params, 3_000.0))
            / steady_rms(&render(flat_params, 3_000.0)));
    assert!(
        (10.5..=13.5).contains(&boosted),
        "mid2_gain +12 dB 应在 3000 Hz 正弦上读到约 +12 dB，实测 {boosted:.2} dB"
    );
    // mid2_gain = 0 ⇒ 与缺省通道条逐位相同（第二中频段不染色）。
    let zero_params = eq_only_params(EqParams {
        mid2_gain: 0.0,
        mid2_freq: 3_000.0,
        mid2_q: 0.9,
        ..EqParams::default()
    });
    let zero = render(zero_params, 3_000.0);
    let flat = render(eq_only_params(EqParams::default()), 3_000.0);
    assert_eq!(zero, flat, "mid2_gain = 0 必须与平坦逐位相同");
}

/// 判据 ④：既有中频段渲染不回归（1000 Hz、mid_gain +12 仍约 +12 dB）。
#[test]
fn existing_mid_band_does_not_regress() {
    let mid_params = eq_only_params(EqParams {
        mid_gain: 12.0,
        mid_freq: 1_000.0,
        mid_q: 0.9,
        ..EqParams::default()
    });
    let flat_params = eq_only_params(EqParams::default());
    let boosted =
        db(steady_rms(&render(mid_params, 1_000.0)) / steady_rms(&render(flat_params, 1_000.0)));
    assert!(
        (10.5..=13.5).contains(&boosted),
        "既有 mid_gain +12 dB 应在 1000 Hz 正弦上读到约 +12 dB，实测 {boosted:.2} dB"
    );
}
