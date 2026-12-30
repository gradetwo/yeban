//! 渲染四件民族乐器（二胡、马头琴、中国竹笛、洞箫）真实表现力对比演示 WAV。
//!
//! - 第 1 段（A/B）：旧版静态模态弓弦基线 vs 72B 连续物理建模二胡（含上滑音、压揉揉弦、蟒皮共鸣体）；
//! - 第 2 段：72B 马头琴独奏（低音区草原旋律 + 开放空弦持续低音伴鸣 + 马尾擦弦质感）；
//! - 第 3 段：72B 中国曲笛独奏（含清晰吐音、气震音与力度触发的笛膜非线性高频共振）；
//! - 第 4 段：72B 洞箫独奏（空灵竹筒基频 + 柔润边棱气声 + 舒缓气息微滑音）；
//! - 第 5 段：洞箫 → 竹笛连续 Morph 演示（直观听见笛膜共振逐步点亮）。

use std::env;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use yeban_dsp::folk_law::{FolkTimbreLaw, FolkVoice, lookup_folk_law};
use yeban_dsp::modal::{ModalExcitation, ModalModel, ModalParams, ModalVoice};

const SR: f32 = 48_000.0;

/// `(start_s, midi_note, velocity, dur_s, legato)`
type FolkEvent = (f32, u8, u8, f32, bool);

fn rms_stereo(l: &[f32], r: &[f32]) -> f32 {
    if l.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0_f64;
    for (&a, &b) in l.iter().zip(r.iter()) {
        sum += 0.5 * (f64::from(a) * f64::from(a) + f64::from(b) * f64::from(b));
    }
    (sum / l.len() as f64).sqrt() as f32
}

fn scale_to_rms(l: &mut [f32], r: &mut [f32], target_rms: f32) {
    let cur = rms_stereo(l, r);
    if cur > 1e-6 {
        let g = (target_rms / cur).min(6.0);
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            *a *= g;
            *b *= g;
        }
    }
}

fn render_legacy_bowed(events: &[FolkEvent], total_s: f32) -> (Vec<f32>, Vec<f32>) {
    let n = (total_s * SR) as usize;
    let mut out = vec![0.0_f32; n];
    let params = ModalParams {
        damping: 0.0022,
        damping_slope: 0.0018,
        stiffness: 0.0002,
        excitation_x: 0.14,
        pickup_x: 0.28,
        coupling: 0.015,
        coupling_ratio: 1.002,
        ..ModalParams::default()
    };
    let mut voice = ModalVoice::idle(ModalExcitation::Bowed);
    let mut next_idx = 0usize;
    let mut off_sample = usize::MAX;
    for (i, slot) in out.iter_mut().enumerate() {
        while next_idx < events.len() && (events[next_idx].0 * SR) as usize <= i {
            let (_, note, vel, dur, _) = events[next_idx];
            voice.note_on(SR, ModalModel::String, note, vel, &params);
            off_sample = i + (dur * SR) as usize;
            next_idx += 1;
        }
        if i == off_sample {
            voice.note_off();
        }
        *slot = voice.process();
    }
    (out.clone(), out)
}

fn render_folk_phrase(
    law: &FolkTimbreLaw,
    events: &[FolkEvent],
    total_s: f32,
) -> (Vec<f32>, Vec<f32>) {
    let n = (total_s * SR) as usize;
    let mut l = vec![0.0_f32; n];
    let mut r = vec![0.0_f32; n];
    let mut voice = FolkVoice::new();
    let mut next_idx = 0usize;
    let mut off_sample = usize::MAX;
    for i in 0..n {
        while next_idx < events.len() && (events[next_idx].0 * SR) as usize <= i {
            let (_, note, vel, dur, leg) = events[next_idx];
            voice.note_on(SR, law, note, vel, leg);
            off_sample = i + (dur * SR) as usize;
            next_idx += 1;
        }
        if i == off_sample {
            voice.note_off();
        }
        let (sl, sr) = voice.process_stereo();
        l[i] = sl;
        r[i] = sr;
    }
    (l, r)
}

fn render_morin_with_drone(
    law: &FolkTimbreLaw,
    melody: &[FolkEvent],
    drone_note: u8,
    total_s: f32,
) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = render_folk_phrase(law, melody, total_s);
    // 叠加轻柔的马头琴低音空弦伴鸣（双弦共振特征）
    let mut drone_law = *law;
    drone_law.vib_depth_cents = 6.0;
    drone_law.scoop_cents = -10.0;
    let drone_events = [(0.02_f32, drone_note, 52_u8, total_s - 0.55, false)];
    let (dl, dr) = render_folk_phrase(&drone_law, &drone_events, total_s);
    for i in 0..l.len() {
        l[i] += dl[i] * 0.34;
        r[i] += dr[i] * 0.34;
    }
    (l, r)
}

fn write_wav_24bit_stereo(path: &Path, l: &[f32], r: &[f32]) {
    let peak = l
        .iter()
        .chain(r.iter())
        .fold(0.0_f32, |acc, &x| acc.max(x.abs()));
    let norm = if peak > 0.82 { 0.82 / peak } else { 1.0 };
    let num_frames = l.len().min(r.len());
    let data_bytes = (num_frames * 2 * 3) as u32;
    let mut f = File::create(path).expect("create wav");
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    f.write_all(b"WAVE").unwrap();
    f.write_all(b"fmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    f.write_all(&2u16.to_le_bytes()).unwrap(); // stereo
    f.write_all(&(SR as u32).to_le_bytes()).unwrap();
    f.write_all(&((SR as u32) * 6).to_le_bytes()).unwrap();
    f.write_all(&6u16.to_le_bytes()).unwrap();
    f.write_all(&24u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_bytes.to_le_bytes()).unwrap();
    for i in 0..num_frames {
        for &s in &[l[i] * norm, r[i] * norm] {
            let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            let b = v.to_le_bytes();
            f.write_all(&b[0..3]).unwrap();
        }
    }
    let final_rms = rms_stereo(l, r) * norm;
    let final_peak = peak * norm;
    println!(
        "Wrote {} ({:.2}s, Peak {:.1} dBFS, RMS {:.1} dBFS)",
        path.display(),
        num_frames as f32 / SR,
        20.0 * final_peak.max(1e-9).log10(),
        20.0 * final_rms.max(1e-9).log10()
    );
}

fn append_gap(l: &mut Vec<f32>, r: &mut Vec<f32>, secs: f32) {
    let n = (secs * SR) as usize;
    l.resize(l.len() + n, 0.0);
    r.resize(r.len() + n, 0.0);
}

fn main() {
    let out_dir = env::args().nth(1).unwrap_or_else(|| "/tmp".to_owned());
    let out_dir = Path::new(&out_dir);

    let erhu = lookup_folk_law("erhu_concert").expect("erhu");
    let morin = lookup_folk_law("morin_khuur").expect("morin");
    let dizi = lookup_folk_law("dizi_qudi").expect("dizi");
    let xiao = lookup_folk_law("xiao_bamboo").expect("xiao");

    let mut out_l = Vec::new();
    let mut out_r = Vec::new();
    let target_rms = 0.14_f32;

    // 1. 二胡 A/B 对比（D 调五声音阶，含上滑音与连奏压揉）
    let erhu_phrase: [FolkEvent; 7] = [
        (0.00, 62, 82, 0.72, false), // D4
        (0.70, 64, 92, 0.45, true),  // E4 (连奏上滑)
        (1.12, 69, 108, 0.95, true), // A4 (高把位歌唱强奏)
        (2.05, 71, 102, 0.48, true), // B4
        (2.50, 74, 114, 0.95, true), // D5 (高潮压揉)
        (3.45, 69, 96, 0.55, true),  // A4
        (3.98, 62, 80, 0.95, true),  // D4 收尾
    ];
    let t_erhu_a = out_l.len() as f32 / SR;
    let (mut al, mut ar) = render_legacy_bowed(&erhu_phrase, 5.20);
    scale_to_rms(&mut al, &mut ar, target_rms);
    out_l.extend_from_slice(&al);
    out_r.extend_from_slice(&ar);
    append_gap(&mut out_l, &mut out_r, 0.50);

    let t_erhu_b = out_l.len() as f32 / SR;
    let (mut bl, mut br) = render_folk_phrase(&erhu, &erhu_phrase, 5.30);
    scale_to_rms(&mut bl, &mut br, target_rms);
    out_l.extend_from_slice(&bl);
    out_r.extend_from_slice(&br);
    append_gap(&mut out_l, &mut out_r, 0.65);

    // 2. 马头琴独奏（降 B 调草原长调 + 空弦低音伴鸣）
    let morin_phrase: [FolkEvent; 7] = [
        (0.05, 46, 92, 0.85, false), // Bb2
        (0.88, 53, 108, 0.95, true), // F3
        (1.80, 55, 102, 0.50, true), // G3
        (2.28, 58, 116, 1.05, true), // Bb3 (草原高亢长音)
        (3.32, 55, 96, 0.55, true),  // G3
        (3.85, 53, 92, 0.60, true),  // F3
        (4.42, 46, 86, 1.05, true),  // Bb2 深沉落音
    ];
    let t_morin = out_l.len() as f32 / SR;
    let (mut ml, mut mr) = render_morin_with_drone(&morin, &morin_phrase, 46, 5.85);
    scale_to_rms(&mut ml, &mut mr, target_rms);
    out_l.extend_from_slice(&ml);
    out_r.extend_from_slice(&mr);
    append_gap(&mut out_l, &mut out_r, 0.65);

    // 3. 中国竹笛（曲笛 G 调《姑苏行》风格：吐音 + 笛膜亮泽 + 气震音）
    let dizi_phrase: [FolkEvent; 9] = [
        (0.00, 74, 88, 0.42, false), // D5 (轻吐)
        (0.45, 76, 98, 0.36, false), // E5 (吐音)
        (0.82, 79, 114, 0.92, true), // G5 (强吹激发笛膜亮彩)
        (1.74, 81, 108, 0.40, true), // A5
        (2.14, 83, 118, 0.88, true), // B5 (高音清脆气震音)
        (3.04, 79, 102, 0.45, false),
        (3.50, 76, 94, 0.42, true),
        (3.92, 74, 92, 0.45, true),
        (4.38, 71, 86, 0.95, true), // B4 悠扬收尾
    ];
    let t_dizi = out_l.len() as f32 / SR;
    let (mut dl, mut dr) = render_folk_phrase(&dizi, &dizi_phrase, 5.60);
    scale_to_rms(&mut dl, &mut dr, target_rms);
    out_l.extend_from_slice(&dl);
    out_r.extend_from_slice(&dr);
    append_gap(&mut out_l, &mut out_r, 0.65);

    // 4. 洞箫独奏（G 调低中音区：空灵深沉 + 柔润边棱气声 + 零笛膜）
    let xiao_phrase: [FolkEvent; 7] = [
        (0.00, 62, 78, 0.95, false), // D4
        (0.95, 64, 86, 0.65, true),  // E4
        (1.58, 67, 94, 1.05, true),  // G4
        (2.64, 69, 88, 0.65, true),  // A4
        (3.28, 67, 82, 0.65, true),  // G4
        (3.92, 64, 76, 0.60, true),  // E4
        (4.50, 62, 72, 1.15, true),  // D4 气息渐隐
    ];
    let t_xiao = out_l.len() as f32 / SR;
    let (mut xl, mut xr) = render_folk_phrase(&xiao, &xiao_phrase, 5.95);
    scale_to_rms(&mut xl, &mut xr, target_rms);
    out_l.extend_from_slice(&xl);
    out_r.extend_from_slice(&xr);
    append_gap(&mut out_l, &mut out_r, 0.65);

    // 5. 洞箫 → 竹笛连续 Morph（5 步渐变，直观感受笛膜从 0% 点亮到 100%）
    let t_morph = out_l.len() as f32 / SR;
    let mut morph_l = Vec::new();
    let mut morph_r = Vec::new();
    for step in 0..5 {
        let t = step as f32 / 4.0;
        let m_law = xiao.lerp(&dizi, t);
        let ev = [(0.00_f32, 74_u8, 104_u8, 0.72_f32, false)];
        let (mut sl, mut sr) = render_folk_phrase(&m_law, &ev, 0.85);
        scale_to_rms(&mut sl, &mut sr, target_rms);
        morph_l.extend_from_slice(&sl);
        morph_r.extend_from_slice(&sr);
    }
    out_l.extend_from_slice(&morph_l);
    out_r.extend_from_slice(&morph_r);

    println!(
        "Timecodes: erhu_A={:.2}s | erhu_B={:.2}s | morin_khuur={:.2}s | dizi_qudi={:.2}s | xiao_bamboo={:.2}s | xiao_to_dizi_morph={:.2}s",
        t_erhu_a, t_erhu_b, t_morin, t_dizi, t_xiao, t_morph
    );

    write_wav_24bit_stereo(
        &out_dir.join("yeban_folk_erhu_morin_dizi_xiao.wav"),
        &out_l,
        &out_r,
    );
}
