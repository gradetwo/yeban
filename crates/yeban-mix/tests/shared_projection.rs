//! `T-FIX-1546`：共享投影的**直接判据**。

use yeban_mix::{
    DelayField, InsertProjection, StripField, convolution_ir_capacity_frames,
    convolution_ir_frames, convolution_ir_frames_for, synthesise_impulse_response,
    synthesise_impulse_response_mix3,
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
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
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

#[test]
fn mix3_ir_recipe_yields_long_energy_normalised_deterministic_ir() {
    // 长度：0.85s @ 48k，钳到容量内。
    let frames = convolution_ir_frames_for(0.85, SR);
    assert_eq!(frames, (0.85 * SR as f64).round() as usize);
    assert!(
        frames > convolution_ir_frames(SR),
        "长 IR 应明显超过旧版 0.1s"
    );
    assert!(frames <= convolution_ir_capacity_frames(SR));

    // mix3 人声配方：decay = dur/4.5 ≈ 0.189, lp≈4100, hp=200, predelay=0.014。
    let ir = synthesise_impulse_response_mix3(frames, 0.85 / 4.5, SR, 21, 4100.0, 200.0, 0.014);
    assert_eq!(ir.len(), frames);

    // L2 能量归一化 ⇒ Σ ir² ≈ 1（浮点误差 < 1e-3）。
    let energy: f64 = ir.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    assert!((energy - 1.0).abs() < 1e-3, "L2 应≈1，实际 {energy}");

    // 逐位确定 + 左右不同 seed（立体声尾音）。
    let again = synthesise_impulse_response_mix3(frames, 0.85 / 4.5, SR, 21, 4100.0, 200.0, 0.014);
    assert_eq!(ir, again, "同 seed 必须逐位确定");
    let right = synthesise_impulse_response_mix3(frames, 0.85 / 4.5, SR, 23, 4100.0, 200.0, 0.014);
    assert_ne!(ir, right, "不同 seed 应给出不同尾音");
}

#[test]
fn mix3_recipe_is_opt_in_and_old_devices_stay_bit_exact() {
    // 旧设备（无 conv_ir_len_s）仍走 0.1s 峰值归一化，逐位不变。
    let old = project(&[("conv_wet", 0.11), ("conv_ir_seed", 7.0)]);
    let old_plan = old.convolution.first().expect("旧卷积应被识别");
    assert_eq!(old_plan.ir_frames(), convolution_ir_frames(SR));

    // 带配方的新设备：进入 InsertProjection 也是 mix3 合成，长度与能量口径一致。
    let p = project(&[
        ("conv_wet", 0.11),
        ("conv_dry", 1.0),
        ("conv_ir_seed", 21.0),
        ("conv_ir_stereo", 1.0),
        ("conv_ir_len_s", 0.85),
        ("conv_ir_decay_s", 0.85 / 4.5),
        ("conv_ir_lowpass_hz", 4100.0),
        ("conv_ir_highpass_hz", 200.0),
        ("conv_ir_predelay_s", 0.014),
    ]);
    let plan = p.convolution.first().expect("mix3 卷积应被识别");
    assert_eq!(plan.ir_frames(), convolution_ir_frames_for(0.85, SR));
    assert!(plan.ir_r().is_some(), "立体声配方应给出右 IR");
    let energy: f64 = plan.ir().iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    assert!((energy - 1.0).abs() < 1e-3, "投影出的 IR 也应能量归一化");
    assert_eq!(plan.params().wet, 0.11);
    assert_eq!(plan.params().dry, 1.0);
}

#[test]
fn conv_lp_hz_and_conv_hp_hz_aliases_project_identically_to_canonical_names() {
    let canonical = project(&[
        ("conv_wet", 0.2),
        ("conv_dry", 1.0),
        ("conv_ir_len_s", 0.25),
        ("conv_ir_seed", 11.0),
        ("conv_ir_decay_s", 0.11),
        ("conv_ir_lowpass_hz", 3200.0),
        ("conv_ir_highpass_hz", 250.0),
    ]);
    let alias = project(&[
        ("conv_wet", 0.2),
        ("conv_dry", 1.0),
        ("conv_ir_len_s", 0.25),
        ("conv_ir_seed", 11.0),
        ("conv_ir_decay_s", 0.11),
        ("conv_lp_hz", 3200.0),
        ("conv_hp_hz", 250.0),
    ]);
    let a = canonical.convolution.first().expect("canonical conv");
    let b = alias.convolution.first().expect("alias conv");
    assert_eq!(
        a.ir(),
        b.ir(),
        "conv_lp_hz 别名必须与 conv_ir_lowpass_hz 同效"
    );
    assert_ne!(
        a.ir(),
        project(&[
            ("conv_wet", 0.2),
            ("conv_dry", 1.0),
            ("conv_ir_len_s", 0.25),
            ("conv_ir_seed", 11.0),
            ("conv_ir_decay_s", 0.11),
        ])
        .convolution
        .first()
        .unwrap()
        .ir(),
        "低通参数必须真的改变 IR"
    );
}

#[test]
fn real_ir_asset_overrides_synthetic_ir() {
    // 内联构造一段 16-bit mono WAV IR（0.25s，指数衰减噪声），无需外部文件。
    fn wav_ir(frames: usize, rate: u32) -> Vec<u8> {
        let mut samples = Vec::with_capacity(frames);
        let mut state = 12345u32;
        for i in 0..frames {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (state >> 16) as f32 / 32768.0 - 1.0;
            let env = (-((i as f32) / (frames as f32 / 5.0))).exp();
            samples.push((noise * env * 0.7 * 32767.0) as i16);
        }
        let data_len = (samples.len() * 2) as u32;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36u32 + data_len).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        w.extend_from_slice(&1u16.to_le_bytes()); // PCM
        w.extend_from_slice(&1u16.to_le_bytes()); // mono
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            w.extend_from_slice(&s.to_le_bytes());
        }
        w
    }

    // 一台卷积设备：复用 mix3 配方参数 + ir_asset 引用。
    let hash = "aabbccdd"; // resolver 按字符串匹配即可（model 层才强校验 hash）
    let mut dev = effect(&[("conv_dry", 1.0), ("conv_wet", 0.2), ("conv_ir_seed", 21.0)]);
    dev.ir_asset = Some(hash.to_owned());

    let wav = wav_ir(12_000, SR); // 0.25s
    let resolver = |h: &str| (h == hash).then(|| wav.clone());

    // 无 resolver：走合成 IR（0.1s ≈ 4800 帧 @48k）。
    let plain = InsertProjection::from_devices(&[dev.clone()], SR, BPM);
    assert_eq!(plain.convolution.len(), 1);
    let plain_frames = plain.convolution[0].ir_frames();

    // 有 resolver：走真实 IR（12000 帧），帧数不同 ⇒ 真实 IR 确实覆盖了合成 IR。
    let real = InsertProjection::from_devices_with_ir(&[dev], SR, BPM, &resolver);
    assert_eq!(real.convolution.len(), 1);
    let real_frames = real.convolution[0].ir_frames();
    assert_ne!(
        real_frames, plain_frames,
        "真实 IR 应覆盖合成 IR: real={real_frames} plain={plain_frames}"
    );
    assert!(
        real_frames >= 11_000,
        "真实 IR 应保留 WAV 长度(经裁剪/重采样): {real_frames}"
    );
}
