//! DSP 纯逻辑的粗略吞吐测量：声道条、鼓机与混响各跑固定块数，只用于本机对比。
use std::hint::black_box;
use std::time::Instant;

use yeban_dsp::channel_strip::{ChannelStrip, ChannelStripParams};
use yeban_dsp::drums::{DrumHit, DrumKitParams, DrumMachine, DrumVoice, KickStyle};
use yeban_dsp::reverb::{Reverb, ReverbKind, ReverbParams};

fn main() {
    let sr = 48_000u32;
    let block = 256usize;
    let total_seconds = 10.0f64;
    let blocks = ((sr as f64 * total_seconds) / block as f64) as usize;
    let total_samples = (blocks * block) as f64;
    let fifth = 2.0_f32.powf(7.0 / 12.0);

    // 1. DrumMachine::render_stereo (heavy active voices: Anatomy kick, bleed snare, talking tom,
    //    phonk cowbell, 808 portamento, hihat)
    {
        let mut dm = DrumMachine::<16>::new(sr);
        let mut kit = DrumKitParams::DEFAULT;
        kit.kick_style = KickStyle::Anatomy;
        kit.snare.bleed = 0.65;
        kit.tom.talking = 0.75;
        kit.cowbell.phonk = 0.85;
        kit.bass808.portamento_s = 0.08;
        kit.bass808.drive = 0.5;
        dm.set_params(kit);

        let mut left = vec![0.0f32; block];
        let mut right = vec![0.0f32; block];
        let t0 = Instant::now();
        for b in 0..blocks {
            let pos = (b * block) as u64;
            if b % 40 == 0 {
                dm.trigger(DrumHit::new(DrumVoice::Kick, pos, 0.95));
                let ratio = if (b / 40) % 2 == 0 { 1.0 } else { fifth };
                dm.trigger(DrumHit::new(DrumVoice::Bass808, pos, 0.9).with_pitch_ratio(ratio));
            }
            if b % 40 == 20 {
                dm.trigger(DrumHit::new(DrumVoice::Snare, pos, 0.9));
            }
            if b % 20 == 10 {
                dm.trigger(DrumHit::new(DrumVoice::TomMid, pos, 0.8));
                dm.trigger(DrumHit::new(DrumVoice::Cowbell, pos, 0.85).with_pitch_ratio(fifth));
            }
            if b % 10 == 0 {
                dm.trigger(DrumHit::new(DrumVoice::ClosedHat, pos, 0.7));
            }
            dm.render_stereo(pos, &mut left, &mut right);
            black_box((left[0], right[0]));
        }
        let elapsed = t0.elapsed();
        let ns_per_sample = elapsed.as_nanos() as f64 / total_samples;
        let cpu_pct = (elapsed.as_secs_f64() / total_seconds) * 100.0;
        println!(
            "DrumMachine (heavy 6-voice kit): {:.2} ms for {:.0}s audio | {:.1} ns/frame | {:.3}% RT CPU",
            elapsed.as_secs_f64() * 1000.0,
            total_seconds,
            ns_per_sample,
            cpu_pct
        );
    }

    // 2. Reverb::process (80s Gated + Self-Ducking Plate)
    {
        let mut rev = Reverb::new();
        rev.set_sample_rate(sr as f32);
        rev.set_params(ReverbParams {
            kind: ReverbKind::Plate,
            decay_s: 2.2,
            damp: 0.25,
            mix: 0.45,
            predelay: 0.015,
            duck: 0.35,
            gate_s: 0.22,
            ..ReverbParams::default()
        });
        let mut left = vec![0.1f32; block];
        let mut right = vec![-0.1f32; block];
        let t0 = Instant::now();
        for b in 0..blocks {
            if b % 40 == 0 {
                left[0] = 0.9;
                right[0] = 0.9;
            } else {
                left[0] = 0.01;
                right[0] = -0.01;
            }
            rev.process(&mut left, &mut right);
            black_box((left[0], right[0]));
        }
        let elapsed = t0.elapsed();
        let ns_per_sample = elapsed.as_nanos() as f64 / total_samples;
        let cpu_pct = (elapsed.as_secs_f64() / total_seconds) * 100.0;
        println!(
            "Reverb (Gated + Ducking Plate):  {:.2} ms for {:.0}s audio | {:.1} ns/frame | {:.3}% RT CPU",
            elapsed.as_secs_f64() * 1000.0,
            total_seconds,
            ns_per_sample,
            cpu_pct
        );
    }

    // 3. ChannelStrip::process_stereo (EQ + Parallel NY Comp)
    {
        let params = ChannelStripParams {
            eq_enabled: true,
            eq: yeban_dsp::shaping::EqParams {
                low_gain: 2.0,
                high_gain: 1.5,
                ..Default::default()
            },
            compressor_enabled: true,
            compressor: yeban_dsp::compressor::CompressorParams {
                threshold_db: -18.0,
                ratio: 6.0,
                mix: 0.45,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut strip = ChannelStrip::new(params, sr as f32);
        let mut left = vec![0.25f32; block];
        let mut right = vec![-0.25f32; block];
        let t0 = Instant::now();
        for _ in 0..blocks {
            strip.process_stereo(&mut left, &mut right);
            black_box((left[0], right[0]));
        }
        let elapsed = t0.elapsed();
        let ns_per_sample = elapsed.as_nanos() as f64 / total_samples;
        let cpu_pct = (elapsed.as_secs_f64() / total_seconds) * 100.0;
        println!(
            "ChannelStrip (EQ + Parallel):    {:.2} ms for {:.0}s audio | {:.1} ns/frame | {:.3}% RT CPU",
            elapsed.as_secs_f64() * 1000.0,
            total_seconds,
            ns_per_sample,
            cpu_pct
        );
    }
}
