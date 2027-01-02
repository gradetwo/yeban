//! 全量 39 种 CoupledFolkInstrument 声学左移体检工具。
//! 检测：音准偏移(cents)、峰值/削波/直流偏移、HNR、次谐波畸变、波峰因数、
//! CC11 / 力度动态跨度(dB)、尾音弯滑幅度(cents)、20ms 抵消坑与跳变、余韵衰减时长。

use yeban_dsp::coupled_folk_voice::{CoupledFolkInstrument, CoupledFolkVoice};

const SR: f32 = 48_000.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cat {
    Wind,
    Bowed,
    Plucked,
    Metal,
    Perc,
}

fn all_instruments() -> Vec<(&'static str, CoupledFolkInstrument, Cat, [f32; 3])> {
    use CoupledFolkInstrument as I;
    vec![
        // Winds (15)
        ("Dizi", I::Dizi, Cat::Wind, [392.0, 587.33, 880.0]),
        (
            "TangHengdi",
            I::TangHengdi,
            Cat::Wind,
            [392.0, 587.33, 880.0],
        ),
        ("Dongxiao", I::Dongxiao, Cat::Wind, [293.66, 440.0, 587.33]),
        (
            "TangDongxiao",
            I::TangDongxiao,
            Cat::Wind,
            [293.66, 440.0, 587.33],
        ),
        (
            "MiaoDatongxiao",
            I::MiaoDatongxiao,
            Cat::Wind,
            [220.0, 329.63, 440.0],
        ),
        (
            "TangPaixiao",
            I::TangPaixiao,
            Cat::Wind,
            [392.0, 587.33, 880.0],
        ),
        ("Xun", I::Xun, Cat::Wind, [261.63, 349.23, 440.0]),
        ("Suona", I::Suona, Cat::Wind, [392.0, 587.33, 783.99]),
        ("TangBili", I::TangBili, Cat::Wind, [293.66, 440.0, 587.33]),
        (
            "TangQiangdi",
            I::TangQiangdi,
            Cat::Wind,
            [293.66, 440.0, 587.33],
        ),
        ("Hulusi", I::Hulusi, Cat::Wind, [293.66, 392.0, 523.25]),
        ("Bawu", I::Bawu, Cat::Wind, [293.66, 392.0, 523.25]),
        ("Lusheng", I::Lusheng, Cat::Wind, [293.66, 440.0, 587.33]),
        (
            "TangSheng",
            I::TangSheng,
            Cat::Wind,
            [293.66, 440.0, 587.33],
        ),
        ("TangBei", I::TangBei, Cat::Wind, [196.0, 261.63, 329.63]),
        // Bowed (2)
        ("Erhu", I::Erhu, Cat::Bowed, [293.66, 440.0, 659.25]),
        (
            "MorinKhuur",
            I::MorinKhuur,
            Cat::Bowed,
            [196.0, 293.66, 440.0],
        ),
        // Plucked (11)
        ("Guqin", I::Guqin, Cat::Plucked, [130.81, 196.0, 293.66]),
        ("Pipa", I::Pipa, Cat::Plucked, [220.0, 329.63, 440.0]),
        (
            "TangQuxiangPipa",
            I::TangQuxiangPipa,
            Cat::Plucked,
            [196.0, 293.66, 440.0],
        ),
        (
            "TangWuxianPipa",
            I::TangWuxianPipa,
            Cat::Plucked,
            [220.0, 329.63, 523.25],
        ),
        ("Sanxian", I::Sanxian, Cat::Plucked, [196.0, 293.66, 440.0]),
        ("Guzheng", I::Guzheng, Cat::Plucked, [196.0, 329.63, 587.33]),
        (
            "TangZheng",
            I::TangZheng,
            Cat::Plucked,
            [196.0, 329.63, 587.33],
        ),
        ("TangSe", I::TangSe, Cat::Plucked, [146.83, 220.0, 329.63]),
        (
            "TangKonghou",
            I::TangKonghou,
            Cat::Plucked,
            [220.0, 392.0, 659.25],
        ),
        (
            "Zhongruan",
            I::Zhongruan,
            Cat::Plucked,
            [146.83, 220.0, 329.63],
        ),
        (
            "TangRuanxian",
            I::TangRuanxian,
            Cat::Plucked,
            [146.83, 220.0, 329.63],
        ),
        // Metallophones (4)
        (
            "Bianzhong",
            I::Bianzhong,
            Cat::Metal,
            [220.0, 329.63, 440.0],
        ),
        ("Bianqing", I::Bianqing, Cat::Metal, [392.0, 587.33, 880.0]),
        (
            "TangFangxiang",
            I::TangFangxiang,
            Cat::Metal,
            [392.0, 587.33, 880.0],
        ),
        (
            "TangTongbo",
            I::TangTongbo,
            Cat::Perc,
            [261.63, 392.0, 523.25],
        ),
        // Percussion / Drums (7)
        (
            "TangPaiban",
            I::TangPaiban,
            Cat::Perc,
            [392.0, 440.0, 523.25],
        ),
        (
            "TangGeban",
            I::TangGeban,
            Cat::Perc,
            [523.25, 659.25, 783.99],
        ),
        (
            "TangJiegu",
            I::TangJiegu,
            Cat::Perc,
            [196.0, 261.63, 329.63],
        ),
        (
            "TangMaoyuangu",
            I::TangMaoyuangu,
            Cat::Perc,
            [110.0, 146.83, 196.0],
        ),
        (
            "TangDutangu",
            I::TangDutangu,
            Cat::Perc,
            [196.0, 261.63, 329.63],
        ),
        (
            "TangDalagu",
            I::TangDalagu,
            Cat::Perc,
            [146.83, 196.0, 261.63],
        ),
        (
            "TangJilougu",
            I::TangJilougu,
            Cat::Perc,
            [261.63, 329.63, 392.0],
        ),
    ]
}

fn estimate_f0_hnr(buf: &[f32], fmin: f32, fmax: f32) -> (f32, f32) {
    let n = buf.len();
    if n < 256 {
        return (0.0, 0.0);
    }
    let mean = buf.iter().copied().sum::<f32>() / n as f32;
    let w: Vec<f32> = buf.iter().map(|&x| x - mean).collect();
    let energy: f32 = w.iter().map(|&x| x * x).sum();
    if energy < 1e-9 {
        return (0.0, 0.0);
    }
    let lag_min = ((SR / fmax).floor() as usize).max(2);
    let lag_max = ((SR / fmin).ceil() as usize).min(n / 2);
    if lag_max <= lag_min {
        return (0.0, 0.0);
    }
    let mut best_lag = lag_min;
    let mut best_r = -1.0_f32;
    let mut rs = vec![0.0_f32; lag_max + 2];
    for lag in lag_min..=lag_max {
        let m = n - lag;
        let mut dot = 0.0_f32;
        let mut ea = 0.0_f32;
        let mut eb = 0.0_f32;
        for i in 0..m {
            let a = w[i];
            let b = w[i + lag];
            dot += a * b;
            ea += a * a;
            eb += b * b;
        }
        let r = dot / ((ea * eb).sqrt() + 1e-12);
        rs[lag] = r;
        if r > best_r {
            best_r = r;
            best_lag = lag;
        }
    }
    let mut lag_ref = best_lag as f32;
    if best_lag > lag_min && best_lag < lag_max {
        let y0 = rs[best_lag - 1];
        let y1 = rs[best_lag];
        let y2 = rs[best_lag + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-10 {
            lag_ref += (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
        }
    }
    let f0 = SR / lag_ref;
    let r_clamped = best_r.clamp(1e-6, 0.999999);
    let hnr = 10.0 * (r_clamped / (1.0 - r_clamped)).log10();
    (f0, hnr)
}

fn goertzel_mag(buf: &[f32], freq_hz: f32) -> f32 {
    let n = buf.len() as f32;
    let omega = 2.0 * core::f32::consts::PI * freq_hz / SR;
    let coeff = 2.0 * omega.cos();
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    for (i, &x) in buf.iter().enumerate() {
        let win = 0.5 - 0.5 * (2.0 * core::f32::consts::PI * i as f32 / n).cos();
        let s0 = x * win + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt()
}

fn subharmonic_db(buf: &[f32], f0: f32) -> f32 {
    if f0 < 100.0 {
        return -99.0;
    }
    let p_f0 = goertzel_mag(buf, f0).max(1e-9);
    let p_sub = goertzel_mag(buf, 0.5 * f0).max(goertzel_mag(buf, 1.5 * f0));
    20.0 * (p_sub / p_f0).max(1e-6).log10()
}

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    (buf.iter().map(|&x| x * x).sum::<f32>() / buf.len() as f32).sqrt()
}

fn render_note(
    inst: CoupledFolkInstrument,
    hz: f32,
    vel: f32,
    cc11: u8,
    hold_s: f32,
    tail_s: f32,
    tail_turn: bool,
) -> Vec<f32> {
    let mut v = CoupledFolkVoice::new();
    v.set_midi_cc(11, cc11);
    v.set_midi_cc(2, 127);
    v.set_midi_cc(74, 68);
    v.note_on_hz(SR, inst, hz, vel, false, 0.0, 5.2, 0.0, 200.0);
    let n_hold = (hold_s * SR) as usize;
    let n_tail = (tail_s * SR) as usize;
    let turn_at = if tail_turn {
        ((hold_s - 0.25).max(0.1) * SR) as usize
    } else {
        usize::MAX
    };
    let mut out = Vec::with_capacity(n_hold + n_tail);
    for i in 0..n_hold {
        if i == turn_at {
            v.trigger_tail_turn(-0.40, 220.0);
        }
        let (l, r) = v.process_stereo();
        out.push(0.5 * (l + r));
    }
    v.note_off();
    for _ in 0..n_tail {
        let (l, r) = v.process_stereo();
        out.push(0.5 * (l + r));
    }
    out
}

fn main() {
    println!(
        "{:<16} {:<5} {:>7} {:>7} {:>7} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6}  FLAGS",
        "Instrument",
        "Cat",
        "c_lo",
        "c_mid",
        "c_hi",
        "HNR",
        "SubdB",
        "Peak",
        "Crest",
        "DynDB",
        "TurnC",
        "DipR",
        "RelMs"
    );
    println!("{}", "-".repeat(122));

    for (name, inst, cat, freqs) in all_instruments() {
        let is_sustained = matches!(cat, Cat::Wind | Cat::Bowed);
        let hold_s = if is_sustained { 1.1 } else { 0.8 };
        let tail_s = if is_sustained { 0.6 } else { 1.4 };

        // 1. Pitch accuracy on 3 notes
        let mut cents_err = [0.0_f32; 3];
        let mut mid_buf = Vec::new();
        for (idx, &hz) in freqs.iter().enumerate() {
            let buf = render_note(inst, hz, 0.82, 100, hold_s, tail_s, false);
            if matches!(cat, Cat::Wind | Cat::Bowed | Cat::Plucked | Cat::Metal) {
                let s0 = if is_sustained {
                    (0.35 * SR) as usize
                } else {
                    (0.10 * SR) as usize
                };
                let s1 = (s0 + 8192).min(buf.len());
                let (f0, _) = estimate_f0_hnr(&buf[s0..s1], (hz * 0.72).max(55.0), hz * 1.38);
                cents_err[idx] = if f0 > 1.0 {
                    1200.0 * (f0 / hz).log2()
                } else {
                    999.0
                };
            }
            if idx == 1 {
                mid_buf = buf;
            }
        }

        // 2. Steady metrics on mid note
        let peak = mid_buf.iter().fold(
            0.0_f32,
            |m, &x| if x.is_finite() { m.max(x.abs()) } else { 99.0 },
        );
        let has_nan = mid_buf.iter().any(|x| !x.is_finite());
        let s0 = if is_sustained {
            (0.35 * SR) as usize
        } else {
            (0.06 * SR) as usize
        };
        let s1 = (s0 + 12000).min(mid_buf.len());
        let steady = &mid_buf[s0..s1];
        let steady_rms = rms(steady);
        let steady_peak = steady.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        let crest = if steady_rms > 1e-7 {
            steady_peak / steady_rms
        } else {
            0.0
        };
        let (f0_mid, hnr) = if cat != Cat::Perc {
            estimate_f0_hnr(steady, (freqs[1] * 0.72).max(55.0), freqs[1] * 1.38)
        } else {
            (0.0, 0.0)
        };
        let subd = if cat != Cat::Perc && f0_mid > 80.0 {
            subharmonic_db(steady, f0_mid)
        } else {
            -99.0
        };

        // 3. Dynamic range (CC11 35 vs 120 for sustained; vel 0.35 vs 0.95 for impulse)
        let dyn_db = if is_sustained {
            let b_lo = render_note(inst, freqs[1], 0.80, 35, 0.8, 0.1, false);
            let b_hi = render_note(inst, freqs[1], 0.80, 120, 0.8, 0.1, false);
            let r_lo = rms(&b_lo[(0.35 * SR) as usize..(0.75 * SR) as usize]).max(1e-7);
            let r_hi = rms(&b_hi[(0.35 * SR) as usize..(0.75 * SR) as usize]).max(1e-7);
            20.0 * (r_hi / r_lo).log10()
        } else {
            let b_lo = render_note(inst, freqs[1], 0.35, 100, 0.6, 0.4, false);
            let b_hi = render_note(inst, freqs[1], 0.95, 100, 0.6, 0.4, false);
            let r_lo = rms(&b_lo[0..(0.30 * SR) as usize]).max(1e-7);
            let r_hi = rms(&b_hi[0..(0.30 * SR) as usize]).max(1e-7);
            20.0 * (r_hi / r_lo).log10()
        };

        // 4. Tail-turn max pitch excursion (for sustained)
        let mut turn_cents = 0.0_f32;
        if is_sustained {
            let bt = render_note(inst, freqs[1], 0.82, 100, 1.1, 0.3, true);
            let mut min_c = 0.0_f32;
            let base_hz = if f0_mid > 50.0 { f0_mid } else { freqs[1] };
            let mut pos = (0.80 * SR) as usize;
            let end = (1.10 * SR) as usize;
            while pos + 2048 <= end {
                let (f_t, h_t) = estimate_f0_hnr(
                    &bt[pos..pos + 2048],
                    (freqs[1] * 0.60).max(55.0),
                    freqs[1] * 1.35,
                );
                if h_t > 6.0 && f_t > 50.0 {
                    let c = 1200.0 * (f_t / base_hz).log2();
                    if c < min_c {
                        min_c = c;
                    }
                }
                pos += 480; // 10ms hop
            }
            turn_cents = min_c;
        }

        // 5. 20ms choke dip during steady hold (for sustained)
        let mut min_dip_ratio = 1.0_f32;
        if is_sustained && steady_rms > 1e-5 {
            let win = (0.020 * SR) as usize;
            let mut pos = (0.25 * SR) as usize;
            let end = (1.02 * SR) as usize;
            while pos + win <= end {
                let r = rms(&mid_buf[pos..pos + win]);
                min_dip_ratio = min_dip_ratio.min(r / steady_rms);
                pos += win / 2;
            }
        }

        // 6. Release / decay time to -30 dB
        let rel_start = if is_sustained {
            (hold_s * SR) as usize
        } else {
            (0.02 * SR) as usize
        };
        let ref_rms = if is_sustained {
            steady_rms
        } else {
            rms(&mid_buf[0..(0.06 * SR) as usize]).max(1e-7)
        };
        let thresh = ref_rms * 0.0316; // -30 dB
        let mut rel_ms = 0.0_f32;
        let win = (0.020 * SR) as usize;
        let mut pos = rel_start;
        while pos + win <= mid_buf.len() {
            if rms(&mid_buf[pos..pos + win]) < thresh {
                rel_ms = (pos - rel_start) as f32 / SR * 1000.0;
                break;
            }
            rel_ms = (pos - rel_start) as f32 / SR * 1000.0;
            pos += win / 2;
        }

        // Flag anomalies
        let mut flags = Vec::new();
        if has_nan {
            flags.push("NAN!");
        }
        if peak < 0.02 {
            flags.push("SILENT/WEAK");
        }
        if peak > 0.96 {
            flags.push("CLIP");
        }
        if matches!(cat, Cat::Wind | Cat::Bowed | Cat::Plucked | Cat::Metal)
            && cents_err.iter().any(|c| c.abs() > 20.0)
        {
            flags.push("PITCH_ERR");
        }
        if is_sustained {
            if hnr < 12.0 {
                flags.push("LOW_HNR/NOISY");
            }
            if subd > -18.0 {
                flags.push("SUBHARM");
            }
            if crest < 1.65 && steady_rms > 0.01 {
                flags.push("SQUARED");
            }
            if dyn_db < 4.5 {
                flags.push("FLAT_CC11");
            }
            if turn_cents < -75.0 {
                flags.push("DOUBLE_TURN");
            }
            if min_dip_ratio < 0.55 {
                flags.push("CHOKE_DIP");
            }
        } else if matches!(cat, Cat::Plucked | Cat::Metal) {
            if dyn_db < 4.5 {
                flags.push("FLAT_VEL");
            }
            if rel_ms < 220.0 {
                flags.push("SHORT_TAIL");
            }
        } else {
            if dyn_db < 4.5 {
                flags.push("FLAT_VEL");
            }
        }

        let cat_s = match cat {
            Cat::Wind => "Wind",
            Cat::Bowed => "Bow",
            Cat::Plucked => "Pluk",
            Cat::Metal => "Metl",
            Cat::Perc => "Perc",
        };
        println!(
            "{:<16} {:<5} {:>+7.1} {:>+7.1} {:>+7.1} {:>6.1} {:>6.1} {:>6.3} {:>6.2} {:>6.1} {:>+7.1} {:>6.2} {:>6.0}  {}",
            name,
            cat_s,
            cents_err[0],
            cents_err[1],
            cents_err[2],
            hnr,
            subd,
            peak,
            crest,
            dyn_db,
            turn_cents,
            min_dip_ratio,
            rel_ms,
            flags.join(",")
        );
    }
}
