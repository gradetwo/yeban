//! 六款 Studio 插件（AmpCab / MultibandComp / DeEsser / MicroPitch / VocalRider / VocalShifter）
//! 的数值鲁棒性、多采样率切换、高采样率 PDC 延迟一致性与 `reset()` 逐位确定性判据。

use yeban_dsp::amp_cab::{AmpCab, AmpCabParams, CabModel};
use yeban_dsp::deesser::{DeEsser, DeEsserParams};
use yeban_dsp::modulation::{Modulation, ModulationKind, ModulationParams};
use yeban_dsp::multiband_comp::{MultibandComp, MultibandCompParams};
use yeban_dsp::vocal_rider::{VocalRider, VocalRiderParams};
use yeban_dsp::vocal_shifter::{VocalShifter, VocalShifterParams};

fn sine_block(frames: usize, freq_hz: f32, sr: f32, amp: f32) -> (Vec<f32>, Vec<f32>) {
    let mut l = Vec::with_capacity(frames);
    let mut r = Vec::with_capacity(frames);
    for i in 0..frames {
        let phase = 2.0 * core::f32::consts::PI * freq_hz * (i as f32) / sr;
        let v = libm::sinf(phase) * amp;
        l.push(v);
        r.push(v * 0.85);
    }
    (l, r)
}

fn active_amp_params() -> AmpCabParams {
    AmpCabParams {
        drive: 0.75,
        cab_model: CabModel::from_f32(1.0),
        mix: 1.0,
        ..AmpCabParams::DEFAULT
    }
}

fn active_mb_params() -> MultibandCompParams {
    MultibandCompParams {
        low_threshold_db: -24.0,
        low_ratio: 4.0,
        mid_threshold_db: -24.0,
        mid_ratio: 4.0,
        high_threshold_db: -24.0,
        high_ratio: 4.0,
        mix: 1.0,
        ..MultibandCompParams::DEFAULT
    }
}

fn active_deesser_params() -> DeEsserParams {
    DeEsserParams {
        freq_hz: 7_000.0,
        q: 2.0,
        threshold_db: -24.0,
        range_db: 12.0,
        ratio: 6.0,
        split_band: true,
        listen: false,
        ..DeEsserParams::DEFAULT
    }
}

fn active_micropitch_params() -> ModulationParams {
    ModulationParams {
        mix: 0.5,
        ..ModulationParams::for_kind(ModulationKind::MicroPitch)
    }
}

fn active_vocal_rider_params() -> VocalRiderParams {
    VocalRiderParams {
        target_db: -18.0,
        max_boost_db: 6.0,
        max_cut_db: 6.0,
        lookahead_ms: 15.0,
        mix: 1.0,
        ..VocalRiderParams::DEFAULT
    }
}

fn active_vocal_shifter_params() -> VocalShifterParams {
    VocalShifterParams {
        pitch_st: 3.0,
        formant_st: -2.0,
        formant_link: 0.0,
        drive: 0.25,
        mix: 1.0,
        ..VocalShifterParams::DEFAULT
    }
}

fn process_rider_block(vr: &mut VocalRider, l: &mut [f32], r: &mut [f32]) {
    for (ls, rs) in l.iter_mut().zip(r.iter_mut()) {
        let (ol, or) = vr.process_stereo(*ls, *rs);
        *ls = ol;
        *rs = or;
    }
}

fn process_shifter_block(vs: &mut VocalShifter, l: &mut [f32], r: &mut [f32]) {
    for (ls, rs) in l.iter_mut().zip(r.iter_mut()) {
        let (ol, or) = vs.process_stereo(*ls, *rs);
        *ls = ol;
        *rs = or;
    }
}

#[test]
fn six_studio_plugins_sanitise_nan_inf_and_recover_cleanly() {
    let sr = 48_000.0;
    let frames = 2048;

    let mut amp = AmpCab::new(sr);
    amp.set_params(active_amp_params());
    let mut mb = MultibandComp::new(sr);
    mb.set_params(active_mb_params());
    let mut ds = DeEsser::new(sr);
    ds.set_params(active_deesser_params());
    let mut mp = Modulation::new(sr);
    mp.set_params(active_micropitch_params());
    let mut vr = VocalRider::new(sr);
    vr.set_params(active_vocal_rider_params());
    let mut vs = VocalShifter::new(sr);
    vs.set_params(active_vocal_shifter_params());

    // 1. 注入 NaN / ±Inf 的脏块：输出必须全有限，不能污染内部状态。
    let (mut pl, mut pr) = sine_block(frames, 440.0, sr, 0.4);
    pl[0] = f32::NAN;
    pr[1] = f32::INFINITY;
    pl[17] = f32::NEG_INFINITY;
    pr[64] = f32::NAN;

    let mut run_all = |l: &mut [f32], r: &mut [f32]| {
        amp.process_stereo(l, r);
        mb.process_stereo(l, r);
        ds.process_stereo(l, r);
        mp.process_stereo(l, r);
        process_rider_block(&mut vr, l, r);
        process_shifter_block(&mut vs, l, r);
    };

    run_all(&mut pl, &mut pr);
    assert!(
        pl.iter().chain(pr.iter()).all(|v| v.is_finite()),
        "脏输入块经六款 Studio 插件串行处理后不得产生 NaN/Inf"
    );

    // 2. 紧跟干净块：确认内部滤波器/包络/环形缓冲未被 NaN 永久毒化。
    let (mut cl, mut cr) = sine_block(frames, 440.0, sr, 0.4);
    run_all(&mut cl, &mut cr);
    assert!(
        cl.iter().chain(cr.iter()).all(|v| v.is_finite()),
        "脏块之后的干净块必须保持全有限"
    );
    let rms = (cl.iter().map(|v| v * v).sum::<f32>() / cl.len() as f32).sqrt();
    assert!(rms > 1e-4, "干净块应继续输出有效音频，实际 rms={rms}");
}

#[test]
fn vocal_rider_and_shifter_preserve_exact_pdc_latency_up_to_192khz() {
    let mut rider = VocalRider::new(192_000.0);
    let rider_params = active_vocal_rider_params();
    rider.set_params(rider_params);

    let mut shifter = VocalShifter::new(192_000.0);
    let shifter_params = active_vocal_shifter_params();
    shifter.set_params(shifter_params);

    for sr in [44_100u32, 48_000, 96_000, 192_000] {
        rider.set_sample_rate(sr as f32);
        shifter.set_sample_rate(sr as f32);

        assert_eq!(
            rider.latency_frames(),
            rider_params.latency_frames(sr) as usize,
            "VocalRider 在 {sr} Hz 下实时前瞻延迟必须与 PDC 声明逐帧一致"
        );
        assert_eq!(
            shifter.latency_frames(),
            shifter_params.latency_frames(sr) as usize,
            "VocalShifter 在 {sr} Hz 下实时颗粒延迟必须与 PDC 声明逐帧一致"
        );

        let (mut l, mut r) = sine_block(512, 330.0, sr as f32, 0.35);
        process_rider_block(&mut rider, &mut l, &mut r);
        process_shifter_block(&mut shifter, &mut l, &mut r);
        assert!(
            l.iter().chain(r.iter()).all(|v| v.is_finite()),
            "{sr} Hz 下输出必须全有限"
        );
    }
}

#[test]
fn six_studio_plugins_reset_is_bit_exact_deterministic() {
    let sr = 48_000.0;
    let (src_l, src_r) = sine_block(512, 660.0, sr, 0.45);

    macro_rules! check_reset {
        ($name:literal, $proc:expr, $run:expr) => {{
            let mut proc = $proc;
            let mut l1 = src_l.clone();
            let mut r1 = src_r.clone();
            $run(&mut proc, &mut l1, &mut r1);

            proc.reset();

            let mut l2 = src_l.clone();
            let mut r2 = src_r.clone();
            $run(&mut proc, &mut l2, &mut r2);

            assert_eq!(
                l1.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                l2.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "{} reset() 后左声道必须逐位一致",
                $name
            );
            assert_eq!(
                r1.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                r2.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "{} reset() 后右声道必须逐位一致",
                $name
            );
        }};
    }

    let mut amp = AmpCab::new(sr);
    amp.set_params(active_amp_params());
    check_reset!(
        "AmpCab",
        amp,
        |p: &mut AmpCab, l: &mut [f32], r: &mut [f32]| p.process_stereo(l, r)
    );

    let mut mb = MultibandComp::new(sr);
    mb.set_params(active_mb_params());
    check_reset!(
        "MultibandComp",
        mb,
        |p: &mut MultibandComp, l: &mut [f32], r: &mut [f32]| p.process_stereo(l, r)
    );

    let mut ds = DeEsser::new(sr);
    ds.set_params(active_deesser_params());
    check_reset!(
        "DeEsser",
        ds,
        |p: &mut DeEsser, l: &mut [f32], r: &mut [f32]| p.process_stereo(l, r)
    );

    let mut mp = Modulation::new(sr);
    mp.set_params(active_micropitch_params());
    check_reset!(
        "MicroPitch",
        mp,
        |p: &mut Modulation, l: &mut [f32], r: &mut [f32]| p.process_stereo(l, r)
    );

    let mut vr = VocalRider::new(sr);
    vr.set_params(active_vocal_rider_params());
    check_reset!("VocalRider", vr, process_rider_block);

    let mut vs = VocalShifter::new(sr);
    vs.set_params(active_vocal_shifter_params());
    check_reset!("VocalShifter", vs, process_shifter_block);
}

#[test]
fn deesser_gain_reduction_db_tracks_sibilance_and_recovers_on_silence() {
    let sr = 48_000.0;
    let mut ds = DeEsser::new(sr);
    ds.set_params(active_deesser_params());
    assert_eq!(ds.gain_reduction_db(), 0.0);

    let (mut l, mut r) = sine_block(1024, 7_000.0, sr, 0.6);
    ds.process_stereo(&mut l, &mut r);
    let gr_active = ds.gain_reduction_db();
    assert!(
        gr_active < -1.0,
        "强 7kHz 齿音输入时 gain_reduction_db 应明显为负，实际 {gr_active}"
    );

    let mut sil_l = vec![0.0_f32; 8192];
    let mut sil_r = vec![0.0_f32; 8192];
    ds.process_stereo(&mut sil_l, &mut sil_r);
    let gr_after = ds.gain_reduction_db();
    assert!(
        gr_after > -0.2 && gr_after <= 0.0,
        "静音释放后 gain_reduction_db 应恢复至接近 0 dB，实际 {gr_after}"
    );
}
