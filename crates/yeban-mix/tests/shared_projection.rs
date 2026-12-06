//! `T-FIX-1546`：共享投影的**直接判据**。
//!
//! 这里直接断言 `yeban_mix::InsertProjection::from_devices` 这一份唯一实现，
//! 覆盖任务要求的六类器件（通道条/饱和/混响/卷积/延迟/采样延迟）投影行为，
//! 以及卷积 IR 的位级摘要（PDC 与离线导出的前提）。engine 与 render 的行为
//! 判据保持原位；本文件证明它们调用的那一份本身被钉住。

use yeban_mix::{
    DelayField, InsertProjection, StripField, convolution_ir_frames, synthesise_impulse_response,
};
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue};

const SR: u32 = 48_000;
const BPM: f64 = 120.0;

fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "Device".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

fn project(params: &[(&str, f32)]) -> InsertProjection {
    InsertProjection::from_devices(&[effect(params)], SR, BPM)
}

#[test]
fn strip_projection_preserves_gain_eq_filter_and_the_stage_switches() {
    let p = project(&[
        ("trim_db", 3.0),
        ("output_gain", -2.0),
        ("eq_low_gain", 12.0),
        ("cutoff_hz", 800.0),
        ("resonance", 0.4),
    ]);
    let strip = p.strip.first().expect("通道条应被识别");
    assert_eq!(strip.input_gain_db, 3.0);
    assert_eq!(strip.output_gain_db, -2.0);
    assert_eq!(strip.eq.low_gain, 12.0);
    assert_eq!(strip.filter.cutoff_hz, 800.0);
    assert_eq!(strip.filter.resonance, 0.4);
    assert!(strip.eq_enabled, "写了 EQ 旋钮 ⇒ 级执行");
    assert!(strip.filter_enabled);
}

#[test]
fn saturation_reverb_and_delay_collect_every_source_in_chain_order() {
    let p = InsertProjection::from_devices(
        &[
            effect(&[
                ("tape_drive", 0.3),
                ("reverb_size", 0.8),
                ("delay_time_s", 0.25),
            ]),
            effect(&[("tape_mix", 0.5), ("reverb_wet", 0.9), ("delay_mix", 0.6)]),
        ],
        SR,
        BPM,
    );
    // [T-FIX-2006378] 每族按链顺序取全部来源设备，逐台串联执行；旧口径“只取首个”已废止。
    assert_eq!(p.saturation.len(), 2);
    assert_eq!(p.saturation[0].drive, 0.3);
    assert_eq!(p.saturation[1].mix, 0.5);
    assert_eq!(p.reverb.len(), 2);
    assert_eq!(p.reverb[0].size, 0.8);
    assert_eq!(p.reverb[1].mix, 0.9); // reverb_wet 拼写映射到 mix 字段
    assert_eq!(p.delay.len(), 2);
    assert_eq!(p.delay[0].time_s, 0.25);
    assert_eq!(p.delay[1].mix, 0.6);
}

#[test]
fn convolution_plan_carries_a_bit_exact_ir_and_runtime_helpers() {
    let p = project(&[("conv_wet", 1.0), ("conv_ir_seed", 7.0)]);
    let plan = p.convolution.first().expect("卷积应被识别");
    assert_eq!(plan.ir().len(), convolution_ir_frames(SR));
    assert_eq!(plan.params().wet, 1.0);
    assert_eq!(plan.ir_r(), None, "缺省双单声道");
    // 同一组旋钮两次合成逐位相同（PDC/离线摘要不回归的前提）。
    let a = synthesise_impulse_response(plan.ir_frames(), 0.35, SR, 7);
    let b = synthesise_impulse_response(plan.ir_frames(), 0.35, SR, 7);
    assert_eq!(a, b, "IR 合成必须逐位确定");
}

#[test]
fn sample_delay_and_render_only_devices_are_projected() {
    let p = project(&[
        ("sample_delay_samples", 12.0),
        ("limiter_threshold_db", -6.0),
        ("clipper_drive_db", 12.0),
        ("transient_attack", 0.5),
        ("crush_bits", 8.0),
        ("noise_level", 0.3),
    ]);
    assert!(!p.sample_delay.is_empty(), "采样延迟应被识别");
    assert!(!p.limiter.is_empty(), "限制器应被识别");
    assert!(!p.clipper.is_empty(), "削波器应被识别");
    assert!(!p.transient.is_empty(), "瞬态应被识别");
    assert!(!p.crusher.is_empty(), "碾碎应被识别");
    assert!(!p.noise.is_empty(), "噪声应被识别");
}

#[test]
fn bypassed_and_unknown_devices_do_not_produce_any_insert() {
    let mut bypassed = effect(&[("eq_low_gain", 12.0)]);
    bypassed.bypassed = true;
    let p = InsertProjection::from_devices(&[bypassed, effect(&[("reverb_mix", 0.3)])], SR, BPM);
    assert!(p.is_empty(), "旁通设备与刻意不认的名字都不得投影出器件");
}

#[test]
fn whitelist_is_read_from_the_shared_spelling_tables() {
    // 直接遍历共享实现的拼写表：每个 strip / delay 拼写都必须被投影认下。
    for &(name, _) in StripField::SPELLINGS {
        assert!(
            !project(&[(name, 0.5)]).strip.is_empty(),
            "`{name}` 必须被共享 strip 投影认下"
        );
    }
    for &(name, _) in DelayField::SPELLINGS {
        assert!(
            !project(&[(name, 0.5)]).delay.is_empty(),
            "`{name}` 必须被共享 delay 投影认下"
        );
    }
}
