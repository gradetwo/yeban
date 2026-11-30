//! **静态 `amplitude` 值域判据**（ISS-MX3395J4-C1D8B0）。
//!
//! 规范页 <https://sfzformat.com/opcodes/amplitude/> 的表行是
//! `amplitude | ARIA | float | Default = 100 | Range = 0 to 100 | Unit = %`。
//! 装载期必须把越界有限值钳到 `0..=100` 并留下
//! [`Warning::ClampedStaticValue`]；域内值原样、无告警；非有限值仍明确报错。
//!
//! 这些判据在修复前是红的：旧口径原样接受 `amplitude=150` / `-25`，
//! 既不钳位也不告警。

use yeban_sfz::{ParseLimits, SfzError, Warning, parse_text};

fn load(text: &str) -> yeban_sfz::Instrument<'_> {
    parse_text(text, &ParseLimits::default())
        .unwrap_or_else(|error| panic!("`{text}` 必须可装载：{error}"))
}

fn static_clamp_notes(text: &str) -> Vec<Warning> {
    load(text)
        .warnings()
        .iter()
        .filter(|warning| matches!(warning, Warning::ClampedStaticValue { .. }))
        .cloned()
        .collect()
}

#[test]
fn amplitude_above_range_is_clamped_to_100_at_load_with_a_warning() {
    let text = "<region> sample=a.wav amplitude=150";
    let instrument = load(text);
    assert_eq!(
        instrument.regions()[0].amplitude,
        100.0,
        "存储的 amplitude 必须在装载期落到规范上界 100"
    );
    assert_eq!(
        instrument.warnings(),
        &[Warning::ClampedStaticValue {
            line: 1,
            opcode: "amplitude".to_string(),
            value: "150".to_string(),
            clamped: "100".to_string(),
        }]
    );
    assert_eq!(
        instrument.warnings()[0].to_string(),
        "line 1: `amplitude` value 150 out of range, clamped to 100"
    );
}

#[test]
fn amplitude_below_range_is_clamped_to_zero_at_load() {
    let text = "<region> sample=a.wav amplitude=-25";
    let instrument = load(text);
    assert_eq!(
        instrument.regions()[0].amplitude,
        0.0,
        "负 amplitude 必须钳到 0，不能被当成反相因子"
    );
    assert_eq!(
        static_clamp_notes(text),
        vec![Warning::ClampedStaticValue {
            line: 1,
            opcode: "amplitude".to_string(),
            value: "-25".to_string(),
            clamped: "0".to_string(),
        }]
    );
}

#[test]
fn in_range_amplitude_is_unchanged_and_silent() {
    for (text, want) in [
        ("<region> sample=a.wav amplitude=0", 0.0),
        ("<region> sample=a.wav amplitude=50", 50.0),
        ("<region> sample=a.wav amplitude=100", 100.0),
    ] {
        let instrument = load(text);
        assert_eq!(
            instrument.regions()[0].amplitude,
            want,
            "`{text}` 的 amplitude 必须原样"
        );
        assert!(
            instrument.warnings().is_empty(),
            "`{text}` 在规范域内不得产生告警，实得 {:?}",
            instrument.warnings()
        );
    }
}

#[test]
fn inherited_out_of_range_amplitude_warns_once_across_regions() {
    let text = "<global> amplitude=150\n\
                <region> sample=a.wav\n\
                <region> sample=b.wav\n\
                <region> sample=c.wav";
    let instrument = load(text);
    assert_eq!(instrument.regions().len(), 3);
    assert!(
        instrument
            .regions()
            .iter()
            .all(|region| region.amplitude == 100.0),
        "每条 region 的 amplitude 都必须继承钳位后的 100"
    );
    assert_eq!(
        static_clamp_notes(text),
        vec![Warning::ClampedStaticValue {
            line: 2,
            opcode: "amplitude".to_string(),
            value: "150".to_string(),
            clamped: "100".to_string(),
        }],
        "同一越界声明跨 region 只记一次"
    );
}

#[test]
fn non_finite_amplitude_still_is_an_error() {
    for text in [
        "<region> sample=a.wav amplitude=NaN",
        "<region> sample=a.wav amplitude=inf",
    ] {
        let outcome = parse_text(text, &ParseLimits::default());
        assert!(
            matches!(outcome, Err(SfzError::NonFiniteFloat { .. })),
            "`{text}` 必须继续明确拒绝，实得 {outcome:?}"
        );
    }
}
