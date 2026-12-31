//! 五大中国传统弦乐（古琴、二胡、琵琶、三弦、古筝）耦合声振物理模型——名曲独奏展示。
//!
//! 曲目：
//! 1. 古琴：《关山月》主题（散按交替、走手滑音、吟猱留白）
//! 2. 二胡：《二泉映月》引子与第一乐句（内外弦切换、滑音、滚揉、推拉弓气口）
//! 3. 琵琶：《春江花月夜》主题（轮指长音、弹挑颗粒、扫拂重音触发品相煞音）
//! 4. 三弦：《十八板》曲牌主题（双面蟒皮脆亮切分弹拨）
//! 5. 古筝：《渔舟唱晚》主题（标志性五声刮奏、按滑与八度点奏）

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_strings::{
    CoupledErhuEngine, CoupledGuqinEngine, CoupledGuzhengEngine, CoupledPipaEngine,
    CoupledSanxianEngine,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn write_wav_stereo_16(path: &Path, samples: &[(f32, f32)], sample_rate: u32) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut peak = 1e-6_f32;
    for &(l, r) in samples {
        peak = peak.max(l.abs()).max(r.abs());
    }
    let norm = (0.86 / peak).min(4.0);

    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let num_samples = samples.len() as u32;
    let byte_rate = sample_rate * 4;
    let data_bytes = num_samples * 4;

    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&sample_rate.to_le_bytes()).unwrap();
    w.write_all(&byte_rate.to_le_bytes()).unwrap();
    w.write_all(&4u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();

    for &(l, r) in samples {
        let sl = (l * norm).clamp(-1.0, 1.0);
        let sr = (r * norm).clamp(-1.0, 1.0);
        w.write_all(&((sl * 32767.0) as i16).to_le_bytes()).unwrap();
        w.write_all(&((sr * 32767.0) as i16).to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

/// 极轻度木质琴房自然空间感（约 12% 早期反射与温暖短尾，绝不遮盖物理模型原声）。
fn apply_subtle_room(dry: &[(f32, f32)], wet: f32) -> Vec<(f32, f32)> {
    let n = dry.len();
    let mut out = dry.to_vec();
    let taps_l: &[(usize, f32)] = &[
        (720, 0.32),
        (1340, -0.25),
        (2180, 0.20),
        (3410, -0.15),
        (5120, 0.11),
        (7680, -0.08),
    ];
    let taps_r: &[(usize, f32)] = &[
        (860, 0.30),
        (1510, -0.24),
        (2490, 0.19),
        (3890, -0.14),
        (5690, 0.10),
        (8320, -0.07),
    ];
    let mut lp_l = 0.0_f32;
    let mut lp_r = 0.0_f32;
    for i in 0..n {
        let mut rl = 0.0_f32;
        let mut rr = 0.0_f32;
        for &(d, g) in taps_l {
            if i >= d {
                rl += g * (0.75 * dry[i - d].0 + 0.25 * dry[i - d].1);
            }
        }
        for &(d, g) in taps_r {
            if i >= d {
                rr += g * (0.75 * dry[i - d].1 + 0.25 * dry[i - d].0);
            }
        }
        // 温暖木墙高频吸收（约 3.2 kHz 一阶低通）
        lp_l += 0.32 * (rl - lp_l);
        lp_r += 0.32 * (rr - lp_r);
        out[i].0 += wet * lp_l;
        out[i].1 += wet * lp_r;
    }
    out
}

/// 1. 古琴名曲：《关山月》主题（正调 1=C，散按交替 + 走手滑音）
fn render_guqin_guanshanyue() -> Vec<(f32, f32)> {
    let mut gq = CoupledGuqinEngine::new(FS_F);
    let beat = (FS as f32 * 0.68) as usize; // 约 88 BPM 沉静行板
    let total = beat * 27;
    let mut out = Vec::with_capacity(total);

    // mode: 0 = 散音, 1 = 按音, 2 = 泛音（钟磬余韵）
    type GuqinEv = (usize, f32, f32, u8, Option<(f32, f32)>);
    let events: &[GuqinEv] = &[
        // 乐句一：明月出天山，苍茫云海间（散按交替）
        (0, 98.00, 0.92, 0, None),                      // 散音 G2
        (beat, 196.00, 0.85, 0, None),                  // 5 (G3) 散音
        (beat * 2, 220.00, 0.82, 1, Some((196.00, 0.24))), // 6 -> 5 走手下滑
        (beat * 3, 164.81, 0.78, 1, None),              // 3 (E3) 按音
        (beat * 4, 146.83, 0.86, 0, None),              // 2 (D3) 散音
        (beat * 5, 130.81, 0.80, 1, Some((146.83, 0.28))), // 1 -> 2 走手上滑留韵
        (beat * 7, 164.81, 0.76, 1, Some((196.00, 0.18))), // 3 -> 5 绰起
        (beat * 8, 220.00, 0.88, 1, None),              // 6 (A3)
        (beat * 9, 196.00, 0.80, 1, Some((164.81, 0.26))), // 5 -> 3 走手吟
        (beat * 10, 146.83, 0.82, 0, None),             // 2 (D3)
        (beat * 11, 130.81, 0.90, 0, None),             // 1 (C3) 散音落拍
        // 乐句二：长风几万里，吹度玉门关
        (beat * 13, 130.81, 0.80, 0, None),
        (beat * 14, 146.83, 0.82, 1, Some((164.81, 0.20))),
        (beat * 15, 196.00, 0.92, 0, None),
        (beat * 16, 220.00, 0.90, 1, Some((261.63, 0.22))),
        (beat * 17, 196.00, 0.84, 1, Some((164.81, 0.25))),
        (beat * 18, 146.83, 0.82, 1, None),
        (beat * 19, 130.81, 0.85, 1, Some((110.00, 0.28))),
        (beat * 20, 98.00, 0.88, 0, None),
        // 乐句三：标志性七徽/五徽泛音收束（清越空灵、余韵悠长）
        (beat * 21, 392.00, 0.92, 2, None),             // 泛音 G4 (七徽)
        (beat * 22, 440.00, 0.88, 2, None),             // 泛音 A4
        (beat * 22 + beat / 2, 329.63, 0.86, 2, None),  // 泛音 E4
        (beat * 23 + beat / 2, 261.63, 0.95, 2, None),  // 泛音 C4 钟磬收韵
        (beat * 24, 65.41, 0.82, 0, None),              // 散音 C2 与泛音共鸣留白
    ];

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
        out.push(gq.process_sample());
    }
    apply_subtle_room(&out, 0.12)
}

/// 2. 二胡名曲：《二泉映月》引子与第一乐句（G调 5=D4=293.66 Hz，内外弦歌唱性演绎）
fn render_erhu_erquan() -> Vec<(f32, f32)> {
    let mut erhu = CoupledErhuEngine::new(FS_F);
    let beat = (FS as f32 * 0.78) as usize; // 深沉慢板 ~77 BPM
    let total = beat * 20;
    let mut out = Vec::with_capacity(total);

    // (sample, freq_hz, bow_vel, bow_force, glide_s, vib_semi)
    // 1=G4(392.00), 6,=E4(329.63), 5,=D4(293.66), 2=A4(440.00), 3=B4(493.88), 5=D5(587.33), 6=E5(659.25)
    type ErhuSeg = (usize, f32, f32, f32, f32, f32);
    let segs: &[ErhuSeg] = &[
        // 标志性悲叹引子：5, -> 1 -> 6, -> 5,
        (0, 293.66, 0.24, 0.21, 0.03, 0.10),                  // D4 内空弦 长拉弓渐起
        (beat * 2, 392.00, 0.28, 0.23, 0.16, 0.24),           // G4 慢上滑+深滚揉
        (beat * 3 + beat / 2, 329.63, -0.25, 0.21, 0.10, 0.20), // E4 推弓回落
        (beat * 4 + beat / 2, 293.66, -0.22, 0.19, 0.08, 0.12), // D4 叹息收句
        // 第一乐句：5, 6, 1 2 | 3 - 2 1 | 6, 1 2 3 | 5 - 3 2
        (beat * 6, 293.66, 0.23, 0.20, 0.04, 0.08),           // D4
        (beat * 6 + beat / 2, 329.63, 0.26, 0.22, 0.06, 0.18), // E4
        (beat * 7, 392.00, -0.27, 0.22, 0.07, 0.20),          // G4 推弓
        (beat * 8, 440.00, 0.28, 0.22, 0.08, 0.16),           // A4 外空弦 拉弓（丝滑过渡！）
        (beat * 9, 493.88, 0.30, 0.23, 0.12, 0.25),           // B4 慢滑揉弦
        (beat * 10 + beat / 2, 440.00, -0.26, 0.21, 0.07, 0.16), // A4
        (beat * 11, 392.00, -0.25, 0.21, 0.08, 0.18),         // G4
        // 高潮推向 D5-E5 再回落：1 2 3 5 | 6 5 3 2 | 1 6, 5, -
        (beat * 12, 440.00, 0.27, 0.22, 0.06, 0.15),          // A4
        (beat * 12 + beat / 2, 493.88, 0.29, 0.23, 0.06, 0.20), // B4
        (beat * 13, 587.33, 0.31, 0.24, 0.12, 0.26),          // D5 抒情高点
        (beat * 14 + beat / 2, 659.25, -0.29, 0.23, 0.10, 0.24), // E5 推弓
        (beat * 15 + beat / 2, 587.33, -0.27, 0.22, 0.08, 0.22), // D5
        (beat * 16, 493.88, 0.26, 0.21, 0.09, 0.20),          // B4
        (beat * 16 + beat / 2, 440.00, 0.24, 0.20, 0.08, 0.16), // A4
        (beat * 17, 392.00, -0.24, 0.20, 0.10, 0.20),         // G4 落定
        (beat * 18, 329.63, -0.21, 0.18, 0.10, 0.16),         // E4
        (beat * 18 + beat / 2, 293.66, 0.18, 0.17, 0.08, 0.10), // D4 渐弱长音
        (beat * 19 + beat / 2, 293.66, 0.00, 0.00, 0.05, 0.00), // 离弓余韵
    ];

    let mut idx = 0;
    let mut cur_start = 0usize;
    let mut cur_end = beat * 2;
    let mut cur_f = 293.66_f32;
    let mut cur_bv = 0.24_f32;
    let mut cur_bf = 0.21_f32;
    let mut cur_gt = 0.03_f32;
    let mut cur_vib = 0.10_f32;

    for n in 0..total {
        let mut changed = false;
        while idx < segs.len() && segs[idx].0 == n {
            let (st, f, bv, bf, gt, vib) = segs[idx];
            cur_start = st;
            cur_end = if idx + 1 < segs.len() { segs[idx + 1].0 } else { total };
            cur_f = f;
            cur_bv = bv;
            cur_bf = bf;
            cur_gt = gt;
            cur_vib = vib;
            idx += 1;
            changed = true;
        }
        // 每 64 采样 (~1.3 ms) 更新真实二胡运弓呼吸弧线：起弓渐强 -> 弓腹歌唱 -> 换弓前柔和气口收束
        if changed || n % 64 == 0 {
            let seg_len = (cur_end.saturating_sub(cur_start)).max(1) as f32;
            let u = ((n.saturating_sub(cur_start)) as f32 / seg_len).clamp(0.0, 1.0);
            let arch = if cur_bv.abs() < 1e-4 {
                0.0
            } else {
                let attack = (u / 0.12).min(1.0);
                let attack_s = attack * attack * (3.0 - 2.0 * attack);
                let release = ((1.0 - u) / 0.14).min(1.0);
                let release_s = release * release * (3.0 - 2.0 * release);
                let belly = 0.78 + 0.30 * (std::f32::consts::PI * u).sin();
                (0.28 + 0.72 * attack_s) * (0.36 + 0.64 * release_s) * belly
            };
            let gt_use = if changed { cur_gt } else { 0.015 };
            erhu.set_bow_state(cur_f, cur_bv * (0.72 + 0.30 * arch), cur_bf * (0.78 + 0.26 * arch), gt_use, cur_vib);
        }
        out.push(erhu.process_sample());
    }
    apply_subtle_room(&out, 0.16)
}

/// 3. 琵琶名曲：《春江花月夜》主题（轮指长音 + 弹挑颗粒 + 扫拂煞音）
fn render_pipa_chunjiang() -> Vec<(f32, f32)> {
    let mut pipa = CoupledPipaEngine::new(FS_F);
    let beat = (FS as f32 * 0.56) as usize;
    let total = beat * 24;
    let mut out = Vec::with_capacity(total);

    // (sample_idx, freq_hz, velocity, lunzhi_finger: Option<usize>)
    let mut events: Vec<(usize, f32, f32, Option<usize>)> = Vec::new();
    // 辅助函数：琵琶五指轮指（大食中名小不均匀微节奏 + 渐强渐弱歌唱包络，消除机械哒哒感）
    fn push_lunzhi(
        events: &mut Vec<(usize, f32, f32, Option<usize>)>,
        start: usize,
        dur: usize,
        freq: f32,
        base_vel: f32,
    ) {
        const STEP_RATIOS: [f32; 5] = [1.06, 0.94, 0.97, 1.02, 1.01];
        const FINGER_VEL: [f32; 5] = [1.02, 0.86, 0.82, 0.78, 0.88];
        let base_step = (FS as f32) / 15.5;
        let mut t = start;
        let mut k = 0usize;
        while t < start + dur {
            let u = ((t - start) as f32) / (dur.max(1) as f32);
            // 纺锤形歌唱呼吸包络：起轮柔进、中段饱满、收轮渐弱
            let swell = 0.62 + 0.42 * (core::f32::consts::PI * u).sin();
            let fi = k % 5;
            events.push((t, freq, base_vel * FINGER_VEL[fi] * swell, Some(fi)));
            t += (base_step * STEP_RATIOS[fi]) as usize;
            k += 1;
        }
    }

    // 1=D4(293.66), 2=E4(329.63), 3=F#4(369.99), 5=A4(440.00), 6=B4(493.88), 1'=D5(587.33)
    // 开头江楼钟鼓扫拂和弦
    events.push((0, 146.83, 1.35, None));
    events.push((700, 220.00, 1.20, None));
    events.push((1400, 293.66, 1.15, None));
    events.push((2100, 440.00, 1.28, None));

    // 主题乐句：5 6 1' 6 5 (轮指) | 3 5 6 5 3 | 2 3 5 3 2 | 1 2 3 5 6
    events.push((beat * 2, 440.00, 0.95, None));
    events.push((beat * 2 + beat / 2, 493.88, 0.92, None));
    events.push((beat * 3, 587.33, 1.18, None)); // 1' 亮音
    events.push((beat * 3 + beat / 2, 493.88, 0.95, None));
    push_lunzhi(&mut events, beat * 4, beat * 2 - 1500, 440.00, 0.82); // 5 绵长轮指

    events.push((beat * 6, 369.99, 0.95, None));
    events.push((beat * 6 + beat / 2, 440.00, 1.00, None));
    events.push((beat * 7, 493.88, 1.05, None));
    events.push((beat * 7 + beat / 2, 440.00, 0.92, None));
    push_lunzhi(&mut events, beat * 8, beat * 2 - 1500, 369.99, 0.78); // 3 轮指

    events.push((beat * 10, 329.63, 0.95, None));
    events.push((beat * 10 + beat / 2, 369.99, 0.98, None));
    events.push((beat * 11, 440.00, 1.12, None));
    events.push((beat * 11 + beat / 2, 369.99, 0.92, None));
    events.push((beat * 12, 329.63, 0.96, None));
    events.push((beat * 13, 293.66, 1.15, None)); // 1 落句

    // 鱼尾连环推进 + 扫拂收束
    events.push((beat * 14, 293.66, 0.92, None));
    events.push((beat * 14 + beat / 2, 329.63, 0.95, None));
    events.push((beat * 15, 369.99, 1.00, None));
    events.push((beat * 15 + beat / 2, 440.00, 1.08, None));
    events.push((beat * 16, 493.88, 1.15, None));
    events.push((beat * 17, 440.00, 1.02, None));
    events.push((beat * 17 + beat / 2, 369.99, 0.96, None));
    events.push((beat * 18, 329.63, 1.00, None));
    push_lunzhi(&mut events, beat * 19, beat * 2 - 1500, 293.66, 0.85); // 1 轮指收尾

    // 尾声低音钟鼓扫拂
    events.push((beat * 21, 146.83, 1.38, None));
    events.push((beat * 21 + 800, 220.00, 1.18, None));
    events.push((beat * 21 + 1600, 293.66, 1.25, None));

    events.sort_by_key(|e| e.0);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            if let Some(fi) = events[idx].3 { pipa.pluck_lunzhi(events[idx].1, events[idx].2, fi); } else { pipa.pluck(events[idx].1, events[idx].2); }
            idx += 1;
        }
        out.push(pipa.process_sample());
    }
    apply_subtle_room(&out, 0.12)
}

/// 4. 三弦名曲：《十八板》经典民间曲牌（双面蟒皮铿锵弹拨切分）
fn render_sanxian_shibaban() -> Vec<(f32, f32)> {
    let mut sx = CoupledSanxianEngine::new(FS_F);
    let beat = (FS as f32 * 0.44) as usize; // 明快评弹/曲艺板眼 ~136 BPM
    let total = beat * 26;
    let mut out = Vec::with_capacity(total);

    // 1=G3(196.00), 2=A3(220.00), 3=B3(246.94), 5=D4(293.66), 6=E4(329.63), 1'=G4(392.00), 5,=D3(146.83)
    let melody: &[(usize, f32, f32)] = &[
        (0, 293.66, 1.15),
        (beat / 2, 293.66, 0.88),
        (beat, 329.63, 1.05),
        (beat + beat / 2, 293.66, 0.92),
        (beat * 2, 246.94, 1.08),
        (beat * 2 + beat / 2, 220.00, 0.95),
        (beat * 3, 196.00, 1.18),
        (beat * 4, 196.00, 0.96),
        (beat * 4 + beat / 2, 220.00, 0.95),
        (beat * 5, 246.94, 1.05),
        (beat * 5 + beat / 2, 293.66, 1.12),
        (beat * 6, 246.94, 0.96),
        (beat * 6 + beat / 2, 220.00, 1.02),
        (beat * 7, 196.00, 1.10),
        // 第二段翻高亮脆
        (beat * 8, 293.66, 1.12),
        (beat * 8 + beat / 2, 329.63, 1.05),
        (beat * 9, 392.00, 1.25),
        (beat * 9 + beat / 2, 329.63, 0.98),
        (beat * 10, 293.66, 1.15),
        (beat * 10 + beat / 2, 246.94, 0.95),
        (beat * 11, 220.00, 1.12),
        (beat * 12, 220.00, 0.95),
        (beat * 12 + beat / 2, 246.94, 1.02),
        (beat * 13, 293.66, 1.15),
        (beat * 13 + beat / 2, 246.94, 0.96),
        (beat * 14, 220.00, 1.05),
        (beat * 14 + beat / 2, 196.00, 0.98),
        (beat * 15, 146.83, 1.22), // 低音空弦定拍
        // 尾句加花收板
        (beat * 16, 164.81, 1.02),
        (beat * 16 + beat / 2, 196.00, 1.06),
        (beat * 17, 220.00, 1.10),
        (beat * 17 + beat / 2, 246.94, 1.08),
        (beat * 18, 293.66, 1.18),
        (beat * 18 + beat / 2, 329.63, 1.12),
        (beat * 19, 293.66, 1.06),
        (beat * 19 + beat / 2, 246.94, 0.98),
        (beat * 20, 220.00, 1.08),
        (beat * 21, 196.00, 1.25),
        (beat * 22, 146.83, 1.18),
        (beat * 22 + beat / 2, 196.00, 1.28),
    ];

    let mut idx = 0;
    for n in 0..total {
        while idx < melody.len() && melody[idx].0 == n {
            sx.pluck(melody[idx].1, melody[idx].2);
            idx += 1;
        }
        out.push(sx.process_sample());
    }
    apply_subtle_room(&out, 0.11)
}

/// 5. 古筝名曲：《渔舟唱晚》经典主题（标志性上行五声刮奏 + 悠扬唱晚旋律）
fn render_guzheng_yuzhou() -> Vec<(f32, f32)> {
    let mut gz = CoupledGuzhengEngine::new(FS_F);
    let beat = (FS as f32 * 0.62) as usize;
    let total = beat * 24;

    let mut events: Vec<(usize, f32, f32)> = Vec::new();
    // 标志性 D 调五声上行刮奏引子
    let gliss = [
        146.83, 164.81, 185.00, 220.00, 246.94, 293.66, 329.63, 369.99, 440.00, 493.88, 587.33,
    ];
    for (i, &f) in gliss.iter().enumerate() {
        events.push((i * (FS / 26), f, 0.62 + 0.04 * (i as f32)));
    }

    // 《渔舟唱晚》主题：1' 6 5 3 5 | 6 5 3 2 1 | 2 3 5 6 5 3 | 2 1 2 3 5
    // 1=D4(293.66), 2=E4(329.63), 3=F#4(369.99), 5=A4(440.00), 6=B4(493.88), 1'=D5(587.33), 2'=E5(659.25)
    let b0 = beat * 2;
    let theme: &[(usize, f32, f32)] = &[
        // 落句配低八度左手托劈
        (b0, 587.33, 1.05),
        (b0 + 400, 293.66, 0.85),
        (b0 + beat, 493.88, 0.92),
        (b0 + beat + beat / 2, 440.00, 0.95),
        (b0 + beat * 2, 369.99, 0.90),
        (b0 + beat * 2 + beat / 2, 440.00, 0.96),
        (b0 + beat * 3, 493.88, 1.02),
        (b0 + beat * 3 + beat / 2, 440.00, 0.90),
        (b0 + beat * 4, 369.99, 0.92),
        (b0 + beat * 4 + beat / 2, 329.63, 0.88),
        (b0 + beat * 5, 293.66, 1.08),
        (b0 + beat * 5 + 400, 146.83, 0.82),
        // 第二乐句
        (b0 + beat * 7, 329.63, 0.92),
        (b0 + beat * 7 + beat / 2, 369.99, 0.94),
        (b0 + beat * 8, 440.00, 1.02),
        (b0 + beat * 8 + beat / 2, 493.88, 0.98),
        (b0 + beat * 9, 440.00, 0.94),
        (b0 + beat * 9 + beat / 2, 369.99, 0.90),
        (b0 + beat * 10, 329.63, 0.95),
        (b0 + beat * 10 + beat / 2, 293.66, 0.92),
        (b0 + beat * 11, 329.63, 0.96),
        (b0 + beat * 11 + beat / 2, 369.99, 0.98),
        (b0 + beat * 12, 440.00, 1.08),
        (b0 + beat * 12 + 400, 220.00, 0.85),
        // 晚霞归舟：6 1' 2' 1' 6 5 | 3 5 6 5 3 2 | 1 -
        (b0 + beat * 14, 493.88, 0.96),
        (b0 + beat * 14 + beat / 2, 587.33, 1.04),
        (b0 + beat * 15, 659.25, 1.10),
        (b0 + beat * 15 + beat / 2, 587.33, 0.98),
        (b0 + beat * 16, 493.88, 0.95),
        (b0 + beat * 16 + beat / 2, 440.00, 0.96),
        (b0 + beat * 17, 369.99, 0.92),
        (b0 + beat * 17 + beat / 2, 440.00, 0.95),
        (b0 + beat * 18, 493.88, 0.98),
        (b0 + beat * 18 + beat / 2, 440.00, 0.92),
        (b0 + beat * 19, 369.99, 0.90),
        (b0 + beat * 19 + beat / 2, 329.63, 0.88),
        (b0 + beat * 20, 293.66, 1.12),
        (b0 + beat * 20 + 500, 146.83, 0.90),
    ];
    events.extend_from_slice(theme);
    // 尾声轻盈下行花指收束
    for (i, &f) in [587.33_f32, 493.88, 440.00, 369.99, 293.66].iter().enumerate() {
        events.push((b0 + beat * 20 + beat / 2 + i * (FS / 20), f, 0.65));
    }

    events.sort_by_key(|e| e.0);
    // 尾声加入古筝标志性高八度泛音点缀（晶莹清越、余韵绵长）
    let harm_events: &[(usize, f32, f32)] = &[
        (beat * 21, 587.33, 0.85),       // 泛音 D5
        (beat * 21 + beat / 2, 880.00, 0.82), // 泛音 A5
        (beat * 22 + beat / 4, 1174.66, 0.78), // 泛音 D6
    ];
    let total_ext = total + beat * 2;
    let mut out_ext = Vec::with_capacity(total_ext);
    let mut idx = 0;
    let mut h_idx = 0;
    for n in 0..total_ext {
        while idx < events.len() && events[idx].0 == n {
            gz.pluck(events[idx].1, events[idx].2);
            idx += 1;
        }
        while h_idx < harm_events.len() && harm_events[h_idx].0 == n {
            gz.pluck_harmonic(harm_events[h_idx].1, harm_events[h_idx].2);
            h_idx += 1;
        }
        out_ext.push(gz.process_sample());
    }
    apply_subtle_room(&out_ext, 0.15)
}

fn main() {
    let out_dir = Path::new(
        "/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output",
    );
    let items: [(&str, Vec<(f32, f32)>); 5] = [
        ("famous_guqin_guanshanyue.wav", render_guqin_guanshanyue()),
        ("famous_erhu_erquan.wav", render_erhu_erquan()),
        ("famous_pipa_chunjiang.wav", render_pipa_chunjiang()),
        ("famous_sanxian_shibaban.wav", render_sanxian_shibaban()),
        ("famous_guzheng_yuzhou.wav", render_guzheng_yuzhou()),
    ];
    for (name, buf) in &items {
        let p = out_dir.join(name);
        write_wav_stereo_16(&p, buf, FS as u32);
        println!("Rendered {} ({:.2} s)", p.display(), buf.len() as f32 / FS_F);
    }
}
