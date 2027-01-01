//! 单声道 48 kHz 审听对比：唐代二十五弦古瑟、竖箜篌、觱篥、双管羌笛。
//!
//! 生成两个单声道 48 kHz WAV：
//! 1. `tang_se_vs_konghou_mono.wav`:
//!    - 0.0–10.5s: 唐代二十五弦古瑟（宽长深腔桐梓箱 + 粗蚕丝弦 + 双手八度合弹）
//!    - 11.5–22.0s: 唐代竖箜篌（轻巧竖置窄箱 + 无码丝弦 + 徒指流水空灵拨奏）
//! 2. `tang_bili_vs_qiangdi_mono.wav`:
//!    - 0.0–10.0s: 唐代觱篥（圆柱竹木管 + 厚芦哨双簧 + 唇压大滑音）
//!    - 11.0–20.0s: 唐代双管羌笛（双管并列竹单簧 + 12.5 音分苍凉拍音）
//!    - 21.0–28.5s: 四件唐乐小型合奏（瑟 + 箜篌 + 觱篥 + 羌笛）

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_strings::{CoupledTangKonghouEngine, CoupledTangSeEngine};
use yeban_dsp::coupled_winds::{CoupledTangBiliEngine, CoupledTangQiangdiEngine, SuonaControl};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn midi_to_hz(m: f32) -> f32 {
    440.0 * 2.0_f32.powf((m - 69.0) / 12.0)
}

fn write_mono_wav(path: &Path, samples: &[f32]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create output dir");
    }
    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&(FS as u32).to_le_bytes()).unwrap();
    w.write_all(&((FS * 2) as u32).to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples {
        let q = (s.clamp(-0.98, 0.98) * 32767.0).round() as i16;
        w.write_all(&q.to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

fn normalize_rms(buf: &mut [f32], target_rms_db: f32) {
    let mut sum = 0.0_f64;
    let mut cnt = 0usize;
    for &x in buf.iter() {
        if x.abs() > 0.002 {
            sum += f64::from(x) * f64::from(x);
            cnt += 1;
        }
    }
    if cnt < 64 {
        return;
    }
    let rms = (sum / cnt as f64).sqrt() as f32;
    let target = 10.0_f32.powf(target_rms_db / 20.0);
    let mut g = (target / rms.max(1e-6)).clamp(0.15, 6.0);
    let pk = buf.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
    if pk * g > 0.88 {
        g = 0.88 / pk;
    }
    for x in buf.iter_mut() {
        *x *= g;
    }
}

fn spectral_report(label: &str, x: &[f32]) {
    let n = x.len();
    let rms = (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / n as f64).sqrt();
    let rms_db = 20.0 * rms.max(1e-12).log10();
    let pk = x.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
    let mut lp450 = 0.0_f32;
    let mut lp2200 = 0.0_f32;
    let a1 = 1.0 - (-2.0 * std::f32::consts::PI * 450.0 / FS_F).exp();
    let a2 = 1.0 - (-2.0 * std::f32::consts::PI * 2200.0 / FS_F).exp();
    let (mut e_tot, mut e_lo, mut e_mid, mut e_hi) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    let mut zc = 0usize;
    let mut prev = 0.0_f32;
    for &v in x {
        lp450 += a1 * (v - lp450);
        lp2200 += a2 * (v - lp2200);
        let mid = lp2200 - lp450;
        let hi = v - lp2200;
        e_tot += f64::from(v * v);
        e_lo += f64::from(lp450 * lp450);
        e_mid += f64::from(mid * mid);
        e_hi += f64::from(hi * hi);
        if (prev <= 0.0 && v > 0.0) || (prev >= 0.0 && v < 0.0) {
            zc += 1;
        }
        prev = v;
    }
    let zcr_hz = (zc as f64 * 0.5) / (n as f64 / FS as f64);
    println!(
        "{label:36} | RMS={rms_db:6.1} dBFS | Peak={pk:.3} | Low(<450Hz)={:5.1}% | Mid(450-2.2k)={:5.1}% | High(>2.2k)={:5.1}% | ZCR~{zcr_hz:.0}Hz",
        100.0 * e_lo / e_tot.max(1e-12),
        100.0 * e_mid / e_tot.max(1e-12),
        100.0 * e_hi / e_tot.max(1e-12),
    );
}

fn render_tang_se() -> Vec<f32> {
    let mut eng = CoupledTangSeEngine::new(FS_F);
    let total = (10.5 * FS_F) as usize;
    let mut out = vec![0.0_f32; total];
    // (time_s, midi, vel, is_octave_pair)
    let events: &[(f32, f32, f32, bool)] = &[
        (0.15, 45.0, 0.92, true),  // A2 + A3 庄重八度合弹
        (1.45, 50.0, 0.88, true),  // D3 + D4
        (2.65, 52.0, 0.85, false), // E3 单音丝韵
        (3.40, 57.0, 0.84, false), // A3
        (4.15, 55.0, 0.82, false), // G3
        (4.85, 52.0, 0.88, true),  // E3 + E4
        (6.05, 50.0, 0.84, false), // D3
        (6.80, 48.0, 0.82, false), // C3
        (7.55, 45.0, 0.94, true),  // A2 + A3 深沉收尾
    ];
    let mut ev_idx = 0usize;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / FS_F;
        while ev_idx < events.len() && t >= events[ev_idx].0 {
            let (_, m, v, oct) = events[ev_idx];
            if oct {
                eng.pluck_octave_pair(midi_to_hz(m), v);
            } else {
                eng.pluck(midi_to_hz(m), v);
            }
            ev_idx += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    normalize_rms(&mut out, -17.0);
    out
}

fn render_tang_konghou() -> Vec<f32> {
    let mut eng = CoupledTangKonghouEngine::new(FS_F);
    let total = (10.5 * FS_F) as usize;
    let mut out = vec![0.0_f32; total];
    // (time_s, midi, vel, is_harmonic) — 《箜篌引》风格空灵流水琶音 + 泛音
    let events: &[(f32, f32, f32, bool)] = &[
        (0.15, 57.0, 0.78, false), // A3
        (0.45, 60.0, 0.76, false), // C4
        (0.75, 62.0, 0.80, false), // D4
        (1.05, 64.0, 0.84, false), // E4
        (1.40, 69.0, 0.88, false), // A4
        (2.15, 67.0, 0.80, false), // G4
        (2.55, 64.0, 0.78, false), // E4
        (2.95, 62.0, 0.82, false), // D4
        (3.60, 72.0, 0.82, true),  // C5 澄澈泛音
        (4.30, 74.0, 0.84, true),  // D5 澄澈泛音
        (5.05, 57.0, 0.74, false), // 流水上行琶音
        (5.23, 62.0, 0.76, false),
        (5.41, 64.0, 0.80, false),
        (5.59, 69.0, 0.84, false),
        (5.77, 72.0, 0.86, false),
        (5.95, 76.0, 0.88, false),
        (6.75, 74.0, 0.80, false),
        (7.25, 72.0, 0.78, false),
        (7.75, 69.0, 0.86, false),
    ];
    let mut ev_idx = 0usize;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / FS_F;
        while ev_idx < events.len() && t >= events[ev_idx].0 {
            let (_, m, v, harm) = events[ev_idx];
            if harm {
                eng.pluck_harmonic(midi_to_hz(m), v);
            } else {
                eng.pluck(midi_to_hz(m), v);
            }
            ev_idx += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    normalize_rms(&mut out, -17.0);
    out
}

fn render_tang_bili() -> Vec<f32> {
    let mut eng = CoupledTangBiliEngine::new(FS_F);
    let total = (10.0 * FS_F) as usize;
    let mut out = vec![0.0_f32; total];
    // (start_s, dur_s, midi, entry_bend, tail_bend) — 雅乐《五常乐》风格：标志性大唇压滑音（塩梅）
    let notes: &[(f32, f32, f32, f32, f32)] = &[
        (0.15, 1.85, 64.0, -0.75, 0.0),   // E4 从下方厚重滑入
        (2.10, 1.60, 67.0, -0.45, -0.20), // G4
        (3.80, 1.90, 69.0, -0.60, 0.0),   // A4 庄重长音
        (5.85, 1.40, 67.0, 0.0, -0.35),   // G4 句尾微落
        (7.35, 2.20, 64.0, -0.55, -0.50), // E4 哀婉收尾
    ];
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / FS_F;
        let mut ctrl = SuonaControl::default();
        for &(s, d, m, eb, tb) in notes {
            if t >= s && t < s + d {
                let u = (t - s) / d;
                let env = (u / 0.14).min(1.0) * ((1.0 - u) / 0.14).min(1.0);
                let vib = ((t - s - 0.35) / 0.25).clamp(0.0, 1.0)
                    * (2.0 * std::f32::consts::PI * 5.0 * t).sin();
                let entry_curve = if u < 0.28 {
                    eb * (1.0 - u / 0.28).powi(2)
                } else {
                    0.0
                };
                let tail_curve = if u > 0.72 {
                    tb * ((u - 0.72) / 0.28).powi(2)
                } else {
                    0.0
                };
                ctrl.breath_pressure = 0.76 * env * (1.0 + 0.04 * vib);
                ctrl.fingering_hz = midi_to_hz(m + 0.12 * vib);
                ctrl.lip_bend = entry_curve + tail_curve;
                ctrl.vocal_formant_hz = 820.0;
                break;
            }
        }
        let (l, r) = eng.tick(&ctrl);
        *sample = 0.5 * (l + r);
    }
    normalize_rms(&mut out, -17.0);
    out
}

fn render_tang_qiangdi() -> Vec<f32> {
    let mut eng = CoupledTangQiangdiEngine::new(FS_F);
    let total = (9.0 * FS_F) as usize;
    let mut out = vec![0.0_f32; total];
    // 边塞《折杨柳》风格：双管并列苍凉拍音 + 灵巧倚音
    let notes: &[(f32, f32, f32)] = &[
        (0.15, 1.45, 69.0), // A4
        (1.62, 0.28, 72.0), // C5 倚音
        (1.90, 1.30, 74.0), // D5
        (3.25, 1.15, 72.0), // C5
        (4.45, 0.30, 74.0), // D5 挑音
        (4.75, 1.40, 69.0), // A4
        (6.20, 0.90, 67.0), // G4
        (7.15, 1.65, 69.0), // A4 苍凉长收
    ];
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / FS_F;
        let mut ctrl = SuonaControl::default();
        for &(s, d, m) in notes {
            if t >= s && t < s + d {
                let u = (t - s) / d;
                let env = (u / 0.10).min(1.0) * ((1.0 - u) / 0.12).min(1.0);
                let vib = ((t - s - 0.22) / 0.20).clamp(0.0, 1.0)
                    * (2.0 * std::f32::consts::PI * 5.4 * t).sin();
                ctrl.breath_pressure = 0.78 * env * (1.0 + 0.035 * vib);
                ctrl.fingering_hz = midi_to_hz(m + 0.10 * vib);
                ctrl.vocal_formant_hz = 960.0;
                break;
            }
        }
        let (l, r) = eng.tick(&ctrl);
        *sample = 0.5 * (l + r);
    }
    normalize_rms(&mut out, -17.0);
    out
}

fn render_four_tang_ensemble() -> Vec<f32> {
    let mut se = CoupledTangSeEngine::new(FS_F);
    let mut kh = CoupledTangKonghouEngine::new(FS_F);
    let mut bili = CoupledTangBiliEngine::new(FS_F);
    let mut qd = CoupledTangQiangdiEngine::new(FS_F);
    let total = (7.8 * FS_F) as usize;
    let mut out = vec![0.0_f32; total];

    let se_ev: &[(f32, f32, f32)] = &[
        (0.10, 45.0, 0.86),
        (2.00, 50.0, 0.84),
        (3.90, 52.0, 0.84),
        (5.80, 45.0, 0.90),
    ];
    let kh_ev: &[(f32, f32, f32)] = &[
        (0.35, 64.0, 0.70),
        (0.85, 69.0, 0.72),
        (1.35, 72.0, 0.70),
        (2.25, 62.0, 0.70),
        (2.75, 69.0, 0.72),
        (3.25, 74.0, 0.74),
        (4.15, 64.0, 0.72),
        (4.65, 67.0, 0.72),
        (5.15, 71.0, 0.74),
        (6.05, 69.0, 0.76),
        (6.55, 72.0, 0.74),
    ];
    let bili_notes: &[(f32, f32, f32)] = &[(0.45, 1.50, 64.0), (2.10, 1.55, 67.0)];
    let qd_notes: &[(f32, f32, f32)] = &[(3.95, 1.55, 74.0), (5.60, 1.85, 69.0)];

    let (mut is_se, mut is_kh) = (0usize, 0usize);
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / FS_F;
        while is_se < se_ev.len() && t >= se_ev[is_se].0 {
            se.pluck_octave_pair(midi_to_hz(se_ev[is_se].1), se_ev[is_se].2);
            is_se += 1;
        }
        while is_kh < kh_ev.len() && t >= kh_ev[is_kh].0 {
            kh.pluck(midi_to_hz(kh_ev[is_kh].1), kh_ev[is_kh].2);
            is_kh += 1;
        }
        let mut bc = SuonaControl::default();
        for &(s, d, m) in bili_notes {
            if t >= s && t < s + d {
                let u = (t - s) / d;
                let env = (u / 0.14).min(1.0) * ((1.0 - u) / 0.14).min(1.0);
                bc.breath_pressure = 0.72 * env;
                bc.fingering_hz = midi_to_hz(m);
                bc.lip_bend = if u < 0.25 {
                    -0.5 * (1.0 - u / 0.25)
                } else {
                    0.0
                };
                break;
            }
        }
        let mut qc = SuonaControl::default();
        for &(s, d, m) in qd_notes {
            if t >= s && t < s + d {
                let u = (t - s) / d;
                let env = (u / 0.12).min(1.0) * ((1.0 - u) / 0.14).min(1.0);
                qc.breath_pressure = 0.74 * env;
                qc.fingering_hz = midi_to_hz(m);
                break;
            }
        }
        let (sl, sr) = se.process_sample();
        let (kl, kr) = kh.process_sample();
        let (bl, br) = bili.tick(&bc);
        let (ql, qr) = qd.tick(&qc);
        *sample = 0.36 * (sl + sr) + 0.30 * (kl + kr) + 0.28 * (bl + br) + 0.32 * (ql + qr);
    }
    normalize_rms(&mut out, -16.5);
    out
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    let gap = vec![0.0_f32; FS];

    let se = render_tang_se();
    let kh = render_tang_konghou();
    spectral_report("Tang Se (25-Str Silk Zither)", &se);
    spectral_report("Tang Konghou (Angular Silk Harp)", &kh);
    let mut wav1 = Vec::new();
    wav1.extend_from_slice(&se);
    wav1.extend_from_slice(&gap);
    wav1.extend_from_slice(&kh);
    let p1 = out_dir.join("tang_se_vs_konghou_mono.wav");
    write_mono_wav(&p1, &wav1);
    println!("Wrote {} ({:.2}s)", p1.display(), wav1.len() as f32 / FS_F);

    let bili = render_tang_bili();
    let qd = render_tang_qiangdi();
    let ens = render_four_tang_ensemble();
    spectral_report("Tang Bili (Cylindrical Double Reed)", &bili);
    spectral_report("Tang Qiangdi (Twin-Pipe Single Reed)", &qd);
    spectral_report("Tang 4-Instrument Silk & Reed Ens", &ens);
    let mut wav2 = Vec::new();
    wav2.extend_from_slice(&bili);
    wav2.extend_from_slice(&gap);
    wav2.extend_from_slice(&qd);
    wav2.extend_from_slice(&gap);
    wav2.extend_from_slice(&ens);
    let p2 = out_dir.join("tang_bili_vs_qiangdi_mono.wav");
    write_mono_wav(&p2, &wav2);
    println!("Wrote {} ({:.2}s)", p2.display(), wav2.len() as f32 / FS_F);
}
