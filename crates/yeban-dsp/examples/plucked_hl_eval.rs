//! 40-dim Whole-Piece Expressive HL Evaluator for Plucked Chinese Strings:
//! Guqin (《关山月》), Pipa (《春江花月夜》), Sanxian (《十八板》), Guzheng (《渔舟唱晚》).
//!
//! Usage:
//!   cargo run --release --example plucked_hl_eval -- \
//!       --inst guqin|pipa|sanxian|guzheng --params params.json --out out.wav [--meta meta.json]

use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_strings::{
    CalibratedPluckParams, CoupledGuqinEngine, CoupledGuzhengEngine, CoupledPipaEngine,
    CoupledSanxianEngine,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn parse_params(path: &str) -> Vec<f32> {
    let text = fs::read_to_string(path).expect("read params json");
    let trimmed = text.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().parse::<f32>().expect("parse float"))
        .collect()
}

fn write_wav_mono(path: &Path, samples: &[f32], sr: u32) {
    let f = File::create(path).expect("create wav");
    let mut w = BufWriter::new(f);
    let n_samples = samples.len();
    let data_bytes = (n_samples * 2) as u32;
    let riff_size = 36 + data_bytes;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVEfmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&sr.to_le_bytes()).unwrap();
    w.write_all(&(sr * 2).to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * 32767.0).round() as i16;
        w.write_all(&q.to_le_bytes()).unwrap();
    }
}

fn scale_pluck_params(base: CalibratedPluckParams, p: &[f32]) -> CalibratedPluckParams {
    CalibratedPluckParams {
        loop_gain: (base.loop_gain + p[0]).clamp(0.986, 0.9994),
        lp_alpha: (base.lp_alpha * p[1]).clamp(0.015, 0.52),
        pluck_pos: (base.pluck_pos * p[2]).clamp(0.08, 0.40),
        hardness: (base.hardness * p[3]).clamp(0.08, 0.95),
        body_lp_alpha: (base.body_lp_alpha * p[4]).clamp(0.02, 0.82),
    }
}

#[inline]
fn reg_mul(freq: f32, lo_hz: f32, hi_hz: f32, p: &[f32]) -> f32 {
    if freq < lo_hz {
        p[6]
    } else if freq < hi_hz {
        p[7]
    } else {
        p[8]
    }
}

#[inline]
fn micro_vel(idx: usize, amp: f32) -> f32 {
    let x = idx as f32;
    1.0 + amp * (0.62 * (1.73 * x).sin() + 0.38 * (2.91 * x + 0.7).sin())
}

#[inline]
fn micro_time_samp(idx: usize, ms: f32) -> isize {
    let x = idx as f32;
    let s = 0.65 * (1.41 * x + 0.3).sin() + 0.35 * (2.57 * x + 1.2).sin();
    (s * ms * 0.001 * FS_F).round() as isize
}

fn render_guqin(p: &[f32]) -> (Vec<f32>, Vec<(f32, f32, u8)>) {
    let cp = scale_pluck_params(CoupledGuqinEngine::DEFAULT_PARAMS, p);
    let mut gq = CoupledGuqinEngine::with_params(FS_F, cp);
    let beat_s = 0.68 * p[10].clamp(0.86, 1.16);
    let beat = beat_s * FS_F;

    // (beat_pos, freq, vel, mode: 0=散音 1=按音 2=泛音, slide, phrase_id)
    type Ev = (f32, f32, f32, u8, Option<(f32, f32)>, u8);
    let raw: &[Ev] = &[
        (0.0, 98.00, 0.92, 0, None, 0),
        (1.0, 196.00, 0.85, 0, None, 0),
        (2.0, 220.00, 0.82, 1, Some((196.00, 0.24)), 0),
        (3.0, 164.81, 0.78, 1, None, 0),
        (4.0, 146.83, 0.86, 0, None, 0),
        (5.0, 130.81, 0.80, 1, Some((146.83, 0.28)), 0),
        (7.0, 164.81, 0.76, 1, Some((196.00, 0.18)), 0),
        (8.0, 220.00, 0.88, 1, None, 0),
        (9.0, 196.00, 0.80, 1, Some((164.81, 0.26)), 0),
        (10.0, 146.83, 0.82, 0, None, 0),
        (11.0, 130.81, 0.90, 0, None, 0),
        (13.0, 130.81, 0.80, 0, None, 1),
        (14.0, 146.83, 0.82, 1, Some((164.81, 0.20)), 1),
        (15.0, 196.00, 0.92, 0, None, 1),
        (16.0, 220.00, 0.90, 1, Some((261.63, 0.22)), 1),
        (17.0, 196.00, 0.84, 1, Some((164.81, 0.25)), 1),
        (18.0, 146.83, 0.82, 1, None, 1),
        (19.0, 130.81, 0.85, 1, Some((110.00, 0.28)), 1),
        (20.0, 98.00, 0.88, 0, None, 1),
        (21.0, 392.00, 0.92, 2, None, 2),
        (22.0, 440.00, 0.88, 2, None, 2),
        (22.5, 329.63, 0.86, 2, None, 2),
        (23.5, 261.63, 0.95, 2, None, 2),
        (24.0, 65.41, 0.82, 0, None, 2),
    ];

    type GuqinSchedEv = (usize, f32, f32, u8, Option<(f32, f32)>);
    let mut events: Vec<GuqinSchedEv> = Vec::with_capacity(raw.len());
    let mut meta = Vec::with_capacity(raw.len());
    for (idx, &(bpos, freq, vel0, mode, slide, phr)) in raw.iter().enumerate() {
        let phr_u = match phr {
            0 => (bpos / 11.0).clamp(0.0, 1.0),
            1 => ((bpos - 13.0) / 7.0).clamp(0.0, 1.0),
            _ => ((bpos - 21.0) / 3.0).clamp(0.0, 1.0),
        };
        let phr_vel = match phr {
            0 => p[11],
            1 => p[12],
            _ => p[13],
        };
        let rit = match phr {
            0 => p[30],
            1 => p[31],
            _ => p[32],
        };
        let mode_vel = match mode {
            0 => p[22],
            1 => p[23] * (1.0 + p[33] * ((freq - 130.0) / 140.0).clamp(0.0, 1.0)),
            _ => p[24],
        };
        let is_downbeat = (bpos - bpos.round()).abs() < 0.05;
        let sw = if is_downbeat {
            1.0 + 0.5 * p[9]
        } else {
            1.0 - 0.5 * p[9]
        };
        let arch = 1.0 + p[14] * (core::f32::consts::PI * phr_u).sin();
        let is_cadence = matches!(idx, 10 | 18 | 22 | 23);
        let cad_mul = if is_cadence { 1.0 + p[19] } else { 1.0 };
        let special = if idx == 0 {
            p[37]
        } else if idx == 10 {
            p[39]
        } else if idx == 23 {
            p[29]
        } else {
            1.0
        };
        let slide_boost = if slide.is_some() { 1.0 + p[36] } else { 1.0 };
        let vel = (vel0
            * p[5]
            * reg_mul(freq, 150.0, 260.0, p)
            * phr_vel
            * mode_vel
            * sw
            * arch
            * cad_mul
            * special
            * slide_boost
            * micro_vel(idx, p[18]))
        .clamp(0.28, 1.25);

        let extra_b = if phr == 2 {
            (bpos - 21.0) * (p[28] - 1.0)
        } else {
            0.0
        };
        let mid_breath = if phr >= 1 { p[38] * 0.001 * FS_F } else { 0.0 };
        let rit_b = (p[15] + rit) * phr_u * phr_u * 0.65;
        let mode_delay = match mode {
            0 => p[34],
            2 => p[35],
            _ => 0.0,
        } * 0.001
            * FS_F;
        let swing_off = if !is_downbeat {
            p[16] * 0.25 * beat
        } else {
            0.0
        };
        let samp = ((bpos + extra_b + rit_b) * beat + mid_breath + mode_delay + swing_off) as isize
            + micro_time_samp(idx, p[17]);
        let samp_u = samp.max(0) as usize;
        let slide_eff = slide.map(|(tf, gt)| {
            let dir_s = if tf > freq { p[26] } else { p[27] };
            (tf, (gt * p[25] * dir_s).clamp(0.06, 0.55))
        });
        events.push((samp_u, freq, vel, mode, slide_eff));
        meta.push((samp_u as f32 / FS_F, freq, mode));
    }

    events.sort_by_key(|e| e.0);
    let last_samp = events.last().map(|e| e.0).unwrap_or(0);
    let total = last_samp + (beat * 3.0 * p[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            let (_, f, v, mode, slide) = events[idx];
            if mode == 2 {
                gq.pluck_harmonic(f, v);
            } else {
                gq.pluck(f, v, mode == 1);
                if let Some((tf, gt)) = slide {
                    gq.slide_to(tf, gt);
                }
            }
            idx += 1;
        }
        let (l, r) = gq.process_sample();
        out.push(0.45 * 0.5 * (l + r));
    }
    (out, meta)
}

fn render_pipa(p: &[f32]) -> (Vec<f32>, Vec<(f32, f32, u8)>) {
    let cp = scale_pluck_params(CoupledPipaEngine::DEFAULT_PARAMS, p);
    let mut pipa = CoupledPipaEngine::with_params(FS_F, cp);
    let beat_s = 0.56 * p[10].clamp(0.86, 1.16);
    let beat = beat_s * FS_F;

    let mut events: Vec<(usize, f32, f32, Option<usize>)> = Vec::new();
    let mut meta: Vec<(f32, f32, u8)> = Vec::new();

    let step_ratios = [
        p[32].clamp(0.82, 1.22),
        p[33].clamp(0.82, 1.22),
        p[34].clamp(0.82, 1.22),
        p[35].clamp(0.82, 1.22),
        p[36].clamp(0.82, 1.22),
    ];
    let mean_sr = step_ratios.iter().sum::<f32>() / 5.0;
    let finger_vel = [
        p[27].clamp(0.60, 1.20),
        p[28].clamp(0.60, 1.20),
        p[29].clamp(0.60, 1.20),
        p[30].clamp(0.60, 1.20),
        p[31].clamp(0.60, 1.20),
    ];

    let push_lunzhi = |events: &mut Vec<(usize, f32, f32, Option<usize>)>,
                       meta: &mut Vec<(f32, f32, u8)>,
                       start: usize,
                       dur: usize,
                       freq: f32,
                       base_vel: f32| {
        let rate = p[22].clamp(11.5, 21.0);
        let base_step = FS_F / rate;
        let dur_eff = ((dur as f32) * p[39].clamp(0.82, 1.12)) as usize;
        let mut t = start;
        let mut k = 0usize;
        let pk = p[26].clamp(0.28, 0.72);
        meta.push((start as f32 / FS_F, freq, 2));
        while t < start + dur_eff {
            let u = ((t - start) as f32) / (dur_eff.max(1) as f32);
            let ph = if u < pk {
                0.5 * u / pk
            } else {
                0.5 + 0.5 * (u - pk) / (1.0 - pk)
            };
            let swell = p[24].clamp(0.38, 0.85)
                + p[25].clamp(0.15, 0.65) * (core::f32::consts::PI * ph).sin();
            let fi = k % 5;
            let v = (base_vel * p[23] * finger_vel[fi] * swell * p[5]).clamp(0.20, 1.25);
            events.push((t, freq, v, Some(fi)));
            t += ((base_step * (step_ratios[fi] / mean_sr)) as usize).max(400);
            k += 1;
        }
    };

    // 开头江楼钟鼓扫拂和弦
    let spread = p[37].clamp(0.55, 1.65);
    let strum_v = p[38].clamp(0.75, 1.25) * p[5];
    for (k, &(off, f, v)) in [
        (0.0_f32, 146.83_f32, 1.35_f32),
        (700.0, 220.00, 1.20),
        (1400.0, 293.66, 1.15),
        (2100.0, 440.00, 1.28),
    ]
    .iter()
    .enumerate()
    {
        let s = (off * spread) as usize;
        events.push((
            s,
            f,
            (v * strum_v * reg_mul(f, 240.0, 420.0, p)).clamp(0.30, 1.35),
            None,
        ));
        if k == 0 {
            meta.push((s as f32 / FS_F, f, 3));
        }
    }

    // 旋律弹挑：(beat_pos, freq, vel, phrase)
    let mel: &[(f32, f32, f32, u8)] = &[
        (2.0, 440.00, 0.95, 0),
        (2.5, 493.88, 0.92, 0),
        (3.0, 587.33, 1.18, 0),
        (3.5, 493.88, 0.95, 0),
        (6.0, 369.99, 0.95, 1),
        (6.5, 440.00, 1.00, 1),
        (7.0, 493.88, 1.05, 1),
        (7.5, 440.00, 0.92, 1),
        (10.0, 329.63, 0.95, 1),
        (10.5, 369.99, 0.98, 1),
        (11.0, 440.00, 1.12, 1),
        (11.5, 369.99, 0.92, 1),
        (12.0, 329.63, 0.96, 1),
        (13.0, 293.66, 1.15, 1),
        (14.0, 293.66, 0.92, 2),
        (14.5, 329.63, 0.95, 2),
        (15.0, 369.99, 1.00, 2),
        (15.5, 440.00, 1.08, 2),
        (16.0, 493.88, 1.15, 2),
        (17.0, 440.00, 1.02, 2),
        (17.5, 369.99, 0.96, 2),
        (18.0, 329.63, 1.00, 2),
    ];

    for (idx, &(bpos, freq, vel0, phr)) in mel.iter().enumerate() {
        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let phr_vel = match phr {
            0 => p[11],
            1 => p[12],
            _ => p[13],
        };
        let sw = if is_down {
            1.0 + 0.5 * p[9]
        } else {
            1.0 - 0.5 * p[9]
        };
        let phr_u = (bpos / 19.0).clamp(0.0, 1.0);
        let arch = 1.0 + p[14] * (core::f32::consts::PI * phr_u).sin();
        let asc = 1.0 + p[20] * ((freq - 293.0) / 300.0).clamp(0.0, 1.0);
        let cad = if idx == 13 { 1.0 + p[19] } else { 1.0 };
        let vel = (vel0
            * p[5]
            * reg_mul(freq, 340.0, 480.0, p)
            * phr_vel
            * sw
            * arch
            * asc
            * cad
            * micro_vel(idx, p[18]))
        .clamp(0.28, 1.32);
        let swing_off = if !is_down { p[16] * 0.25 * beat } else { 0.0 };
        let rit_off = p[15] * phr_u * phr_u * 0.35 * beat;
        let s = ((bpos * beat + swing_off + rit_off) as isize + micro_time_samp(idx, p[17])).max(0)
            as usize;
        events.push((s, freq, vel, None));
        meta.push((s as f32 / FS_F, freq, if is_down { 0 } else { 1 }));
    }

    // 三处绵长轮指
    push_lunzhi(
        &mut events,
        &mut meta,
        (4.0 * beat) as usize,
        ((2.0 * beat) as usize).saturating_sub(1500),
        440.00,
        0.82 * p[11] * reg_mul(440.0, 340.0, 480.0, p),
    );
    push_lunzhi(
        &mut events,
        &mut meta,
        (8.0 * beat) as usize,
        ((2.0 * beat) as usize).saturating_sub(1500),
        369.99,
        0.78 * p[12] * reg_mul(369.99, 340.0, 480.0, p),
    );
    push_lunzhi(
        &mut events,
        &mut meta,
        (19.0 * beat) as usize,
        ((2.0 * beat) as usize).saturating_sub(1500),
        293.66,
        0.85 * p[13] * reg_mul(293.66, 340.0, 480.0, p),
    );

    // 尾声低音钟鼓扫拂
    let tail_b = (21.0 + p[15] * 0.45) * beat;
    for &(off, f, v) in [
        (0.0_f32, 146.83_f32, 1.38_f32),
        (800.0, 220.00, 1.18),
        (1600.0, 293.66, 1.25),
    ]
    .iter()
    {
        let s = (tail_b + off * spread) as usize;
        events.push((
            s,
            f,
            (v * strum_v * (1.0 + p[19]) * reg_mul(f, 240.0, 420.0, p)).clamp(0.30, 1.38),
            None,
        ));
    }

    events.sort_by_key(|e| e.0);
    let last_s = events.last().map(|e| e.0).unwrap_or(0);
    let total = last_s + (beat * 3.0 * p[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            if let Some(fi) = events[idx].3 {
                pipa.pluck_lunzhi(events[idx].1, events[idx].2, fi);
            } else {
                pipa.pluck(events[idx].1, events[idx].2);
            }
            idx += 1;
        }
        let (l, r) = pipa.process_sample();
        out.push(0.5 * (l + r));
    }
    (out, meta)
}

fn render_sanxian(p: &[f32]) -> (Vec<f32>, Vec<(f32, f32, u8)>) {
    let cp = scale_pluck_params(CoupledSanxianEngine::DEFAULT_PARAMS, p);
    let mut sx = CoupledSanxianEngine::with_params(FS_F, cp);
    let beat_s = 0.44 * p[10].clamp(0.86, 1.14);
    let beat = beat_s * FS_F;

    let raw: &[(f32, f32, f32, u8)] = &[
        (0.0, 293.66, 1.15, 0),
        (0.5, 293.66, 0.88, 0),
        (1.0, 329.63, 1.05, 0),
        (1.5, 293.66, 0.92, 0),
        (2.0, 246.94, 1.08, 0),
        (2.5, 220.00, 0.95, 0),
        (3.0, 196.00, 1.18, 0),
        (4.0, 196.00, 0.96, 0),
        (4.5, 220.00, 0.95, 0),
        (5.0, 246.94, 1.05, 0),
        (5.5, 293.66, 1.12, 0),
        (6.0, 246.94, 0.96, 0),
        (6.5, 220.00, 1.02, 0),
        (7.0, 196.00, 1.10, 0),
        (8.0, 293.66, 1.12, 1),
        (8.5, 329.63, 1.05, 1),
        (9.0, 392.00, 1.25, 1),
        (9.5, 329.63, 0.98, 1),
        (10.0, 293.66, 1.15, 1),
        (10.5, 246.94, 0.95, 1),
        (11.0, 220.00, 1.12, 1),
        (12.0, 220.00, 0.95, 1),
        (12.5, 246.94, 1.02, 1),
        (13.0, 293.66, 1.15, 1),
        (13.5, 246.94, 0.96, 1),
        (14.0, 220.00, 1.05, 1),
        (14.5, 196.00, 0.98, 1),
        (15.0, 146.83, 1.22, 1),
        (16.0, 164.81, 1.02, 2),
        (16.5, 196.00, 1.06, 2),
        (17.0, 220.00, 1.10, 2),
        (17.5, 246.94, 1.08, 2),
        (18.0, 293.66, 1.18, 2),
        (18.5, 329.63, 1.12, 2),
        (19.0, 293.66, 1.06, 2),
        (19.5, 246.94, 0.98, 2),
        (20.0, 220.00, 1.08, 2),
        (21.0, 196.00, 1.25, 2),
        (22.0, 146.83, 1.18, 2),
        (22.5, 196.00, 1.28, 2),
    ];

    let groove = [p[33], p[34], p[35], p[36]];
    let mut events: Vec<(usize, f32, f32)> = Vec::with_capacity(raw.len());
    let mut meta: Vec<(f32, f32, u8)> = Vec::with_capacity(raw.len());

    let mut cur_t = 0.0_f32;
    let mut prev_b = 0.0_f32;
    let mut prev_f = 293.66_f32;

    for (idx, &(bpos, freq, vel0, sec)) in raw.iter().enumerate() {
        let db = bpos - prev_b;
        let sec_tempo = match sec {
            0 => p[26],
            1 => p[27],
            _ => p[28],
        };
        let final_rit = if bpos >= 20.0 {
            1.0 + p[37] * ((bpos - 20.0) / 3.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        cur_t += db * beat * sec_tempo * final_rit;
        prev_b = bpos;

        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let phr_vel = match sec {
            0 => p[11],
            1 => p[12],
            _ => p[13],
        };
        let role_v = if is_down { p[22] } else { p[23] };
        let sw = if is_down {
            1.0 + 0.5 * p[9]
        } else {
            1.0 - 0.5 * p[9]
        };
        let repeat_mul = if idx > 0 && (freq - prev_f).abs() < 1.0 {
            p[30]
        } else {
            1.0
        };
        let slope = if freq > prev_f {
            1.0 + p[20] * 0.5
        } else if freq < prev_f {
            1.0 + p[31] * 0.5
        } else {
            1.0
        };
        let special = if freq < 155.0 {
            p[24]
        } else if freq < 175.0 {
            p[38]
        } else if freq > 370.0 {
            p[25] * p[39]
        } else {
            1.0
        };
        let is_cad = idx == 6 || idx == 13 || idx == 27 || idx >= 37;
        let cad_m = if is_cad { (1.0 + p[19]) * p[32] } else { 1.0 };
        let phr_u = (bpos / 22.5).clamp(0.0, 1.0);
        let arch = 1.0 + p[14] * (core::f32::consts::PI * phr_u).sin();
        let g_mul = groove[idx % 4];
        let vel = (vel0
            * p[5]
            * reg_mul(freq, 200.0, 300.0, p)
            * phr_vel
            * role_v
            * sw
            * repeat_mul
            * slope
            * special
            * cad_m
            * arch
            * g_mul
            * micro_vel(idx, p[18]))
        .clamp(0.32, 1.38);

        let swing_off = if !is_down {
            p[16] * 0.25 * beat + p[29] * 0.001 * FS_F
        } else {
            0.0
        };
        let samp = ((cur_t + swing_off) as isize + micro_time_samp(idx, p[17])).max(0) as usize;
        events.push((samp, freq, vel));
        meta.push((samp as f32 / FS_F, freq, if is_down { 0 } else { 1 }));
        prev_f = freq;
    }

    events.sort_by_key(|e| e.0);
    let last_s = events.last().map(|e| e.0).unwrap_or(0);
    let total = last_s + (beat * 3.5 * p[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            sx.pluck(events[idx].1, events[idx].2);
            idx += 1;
        }
        let (l, r) = sx.process_sample();
        out.push(0.5 * (l + r));
    }
    (out, meta)
}

fn render_guzheng(p: &[f32]) -> (Vec<f32>, Vec<(f32, f32, u8)>) {
    let cp = scale_pluck_params(CoupledGuzhengEngine::DEFAULT_PARAMS, p);
    let mut gz = CoupledGuzhengEngine::with_params(FS_F, cp);
    let beat_s = 0.62 * p[10].clamp(0.86, 1.16);
    let beat = beat_s * FS_F;

    let mut events: Vec<(usize, f32, f32, bool)> = Vec::new();
    let mut meta: Vec<(f32, f32, u8)> = Vec::new();

    // 1. 标志性 D 调五声上行刮奏引子（带自然加速与渐强）
    let gliss = [
        146.83_f32, 164.81, 185.00, 220.00, 246.94, 293.66, 329.63, 369.99, 440.00, 493.88, 587.33,
    ];
    let g_step = FS_F / p[22].clamp(18.0, 36.0);
    let g_accel = p[23].clamp(0.65, 1.35);
    let mut gt = 0.0_f32;
    meta.push((0.0, 293.66, 3));
    for (i, &f) in gliss.iter().enumerate() {
        let u = i as f32 / (gliss.len() - 1) as f32;
        let v = (p[24] + (p[25] - p[24]) * u) * p[5] * reg_mul(f, 250.0, 450.0, p);
        events.push((gt as usize, f, v.clamp(0.28, 1.25), false));
        gt += g_step * (1.0 - (1.0 - g_accel) * 0.5 * u).clamp(0.55, 1.45);
    }

    // 2. 主题旋律：(beat_offset_from_b0, freq, vel, is_octave_bass, phrase)
    let b0 = (2.0 * beat).max(gt + 0.12 * beat);
    let theme: &[(f32, f32, f32, bool, u8)] = &[
        (0.0, 587.33, 1.05, false, 0),
        (0.0, 293.66, 0.85, true, 0),
        (1.0, 493.88, 0.92, false, 0),
        (1.5, 440.00, 0.95, false, 0),
        (2.0, 369.99, 0.90, false, 0),
        (2.5, 440.00, 0.96, false, 0),
        (3.0, 493.88, 1.02, false, 0),
        (3.5, 440.00, 0.90, false, 0),
        (4.0, 369.99, 0.92, false, 0),
        (4.5, 329.63, 0.88, false, 0),
        (5.0, 293.66, 1.08, false, 0),
        (5.0, 146.83, 0.82, true, 0),
        (7.0, 329.63, 0.92, false, 1),
        (7.5, 369.99, 0.94, false, 1),
        (8.0, 440.00, 1.02, false, 1),
        (8.5, 493.88, 0.98, false, 1),
        (9.0, 440.00, 0.94, false, 1),
        (9.5, 369.99, 0.90, false, 1),
        (10.0, 329.63, 0.95, false, 1),
        (10.5, 293.66, 0.92, false, 1),
        (11.0, 329.63, 0.96, false, 1),
        (11.5, 369.99, 0.98, false, 1),
        (12.0, 440.00, 1.08, false, 1),
        (12.0, 220.00, 0.85, true, 1),
        (14.0, 493.88, 0.96, false, 2),
        (14.5, 587.33, 1.04, false, 2),
        (15.0, 659.25, 1.10, false, 2),
        (15.5, 587.33, 0.98, false, 2),
        (16.0, 493.88, 0.95, false, 2),
        (16.5, 440.00, 0.96, false, 2),
        (17.0, 369.99, 0.92, false, 2),
        (17.5, 440.00, 0.95, false, 2),
        (18.0, 493.88, 0.98, false, 2),
        (18.5, 440.00, 0.92, false, 2),
        (19.0, 369.99, 0.90, false, 2),
        (19.5, 329.63, 0.88, false, 2),
        (20.0, 293.66, 1.12, false, 2),
        (20.0, 146.83, 0.90, true, 2),
    ];

    for (idx, &(bpos, freq, vel0, is_bass, phr)) in theme.iter().enumerate() {
        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let phr_vel = match phr {
            0 => p[11],
            1 => p[12],
            _ => p[13],
        };
        let phr_u = match phr {
            0 => (bpos / 5.0).clamp(0.0, 1.0),
            1 => ((bpos - 7.0) / 5.0).clamp(0.0, 1.0),
            _ => ((bpos - 14.0) / 6.0).clamp(0.0, 1.0),
        };
        let rit_p = match phr {
            0 => p[35],
            1 => p[36],
            _ => p[37],
        };
        let sw = if is_down {
            1.0 + 0.5 * p[9]
        } else {
            1.0 - 0.5 * p[9]
        };
        let arch = 1.0 + p[14] * (core::f32::consts::PI * phr_u).sin();
        let asc = 1.0 + p[20] * ((freq - 293.0) / 370.0).clamp(0.0, 1.0);
        let climax = if freq > 620.0 { p[39] } else { 1.0 };
        let bass_mul = if is_bass { p[26] } else { 1.0 };
        let cad = if matches!(bpos as i32, 5 | 12 | 20) && is_down {
            1.0 + p[19]
        } else {
            1.0
        };
        let vel = (vel0
            * p[5]
            * reg_mul(freq, 260.0, 500.0, p)
            * phr_vel
            * sw
            * arch
            * asc
            * climax
            * bass_mul
            * cad
            * micro_vel(idx, p[18]))
        .clamp(0.28, 1.32);

        let bass_delay = if is_bass {
            p[27].clamp(3.0, 26.0) * 0.001 * FS_F
        } else {
            0.0
        };
        let swing_off = if !is_down {
            p[16] * 0.25 * beat + p[38] * 0.001 * FS_F
        } else {
            0.0
        };
        let rit_off = (p[15] + rit_p) * phr_u * phr_u * 0.45 * beat;
        let s = ((b0 + bpos * beat + bass_delay + swing_off + rit_off) as isize
            + micro_time_samp(idx, p[17]))
        .max(0) as usize;
        events.push((s, freq, vel, false));
        if !is_bass {
            meta.push((s as f32 / FS_F, freq, if is_down { 0 } else { 1 }));
        }
    }

    // 3. 尾声轻盈下行花指
    let h_step = FS_F / p[28].clamp(14.0, 30.0);
    let h_base = b0 + (20.5 + p[15] * 0.40) * beat;
    for (i, &f) in [587.33_f32, 493.88, 440.00, 369.99, 293.66]
        .iter()
        .enumerate()
    {
        let s = (h_base + (i as f32) * h_step) as usize;
        events.push((
            s,
            f,
            (p[29] * p[5] * reg_mul(f, 260.0, 500.0, p)).clamp(0.25, 1.15),
            false,
        ));
    }

    // 4. 尾声标志性高八度泛音
    let ht_scale = p[31].clamp(0.75, 1.35);
    let harm_base = b0 + (21.2 + p[15] * 0.45) * beat;
    for &(dt_b, f, v) in [
        (0.0_f32, 587.33_f32, 0.85 * p[32]),
        (0.5 * ht_scale, 880.00, 0.82 * p[33]),
        (1.25 * ht_scale, 1174.66, 0.78 * p[34]),
    ]
    .iter()
    {
        let s = (harm_base + dt_b * beat) as usize;
        events.push((s, f, (v * p[30] * p[5]).clamp(0.28, 1.25), true));
        meta.push((s as f32 / FS_F, f, 2));
    }

    events.sort_by_key(|e| e.0);
    let last_s = events.last().map(|e| e.0).unwrap_or(0);
    let total = last_s + (beat * 3.2 * p[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            if events[idx].3 {
                gz.pluck_harmonic(events[idx].1, events[idx].2);
            } else {
                gz.pluck(events[idx].1, events[idx].2);
            }
            idx += 1;
        }
        let (l, r) = gz.process_sample();
        out.push(0.09 * 0.5 * (l + r));
    }
    (out, meta)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut inst = String::new();
    let mut params_path = String::new();
    let mut out_path = String::new();
    let mut meta_path = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--inst" => {
                i += 1;
                inst = args[i].clone();
            }
            "--params" => {
                i += 1;
                params_path = args[i].clone();
            }
            "--out" => {
                i += 1;
                out_path = args[i].clone();
            }
            "--meta" => {
                i += 1;
                meta_path = args[i].clone();
            }
            _ => {}
        }
        i += 1;
    }
    let p = parse_params(&params_path);
    assert!(p.len() >= 40, "expected 40 params");
    let (out, meta) = match inst.as_str() {
        "guqin" => render_guqin(&p),
        "pipa" => render_pipa(&p),
        "sanxian" => render_sanxian(&p),
        "guzheng" => render_guzheng(&p),
        _ => panic!("unknown --inst {inst}"),
    };
    write_wav_mono(Path::new(&out_path), &out, FS as u32);
    if !meta_path.is_empty() {
        let mut s = String::from("[");
        for (idx, (t0, f0, role)) in meta.iter().enumerate() {
            if idx > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"t0\":{:.5},\"f0\":{:.3},\"role\":{}}}",
                t0, f0, role
            ));
        }
        s.push(']');
        fs::write(&meta_path, s).expect("write meta");
    }
}
