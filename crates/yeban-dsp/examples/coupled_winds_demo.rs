//! 中国民乐四大吹管乐器（唢呐、陶埙、竹笛、洞箫）三大统一物理内核实验演示。
//!
//! 渲染 4 首传统风格独奏片段 WAV 供听感验收（干声引擎 + 轻量自然声场厅堂混响）：
//! 1. `wind_suona_bainiao.wav` — 唢呐（连贯饱满长气息、铜碗穿透力、哭腔压音与花舌）
//! 2. `wind_xun_chuge.wav` — 陶埙（低音 G 调大埙，悠远空灵长乐句、俯吹压音与远场回响）
//! 3. `wind_dizi_gusu.wav` — 竹笛（曲笛，pp→ff 流畅起振、笛膜渐强绽放、打音、吐音与花舌）
//! 4. `wind_dongxiao_pingsha.wav` — 洞箫（长细竹管，丝绒边棱气声与腹震音三联动）

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_winds::{
    CoupledDiziEngine, CoupledDongxiaoEngine, CoupledSuonaEngine, CoupledXunEngine, DiziParams,
    DongxiaoParams, JetWindControl, SuonaControl, SuonaParams, XunControl, XunParams,
    XunRadiationParams,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

/// 轻量 4 通道 Hadamard FDN 立体声自然厅堂混响（仅用于试听 Demo 声场，不改变干声物理引擎）。
struct SimpleHallReverb {
    ap1: Vec<f32>,
    ap2: Vec<f32>,
    ap_pos: [usize; 2],
    lines: [Vec<f32>; 4],
    pos: [usize; 4],
    lp: [f32; 4],
    lfo_phase: f32,
    fb: f32,
    damp: f32,
    wet: f32,
}

impl SimpleHallReverb {
    fn new(rt60_s: f32, damp_hz: f32, wet: f32) -> Self {
        // 2 级输入全通扩散 + 4 通道微调制 Hadamard FDN（消除单频驻波峰）
        let lens = [1657, 2111, 2683, 3313];
        let avg_delay_s = (lens.iter().sum::<usize>() as f32 / 4.0) / FS_F;
        let fb = libm::powf(10.0, -3.0 * avg_delay_s / rt60_s.max(0.25)).clamp(0.25, 0.90);
        let damp = (2.0 * core::f32::consts::PI * damp_hz / FS_F).clamp(0.05, 0.85);
        Self {
            ap1: vec![0.0; 347],
            ap2: vec![0.0; 523],
            ap_pos: [0; 2],
            lines: [
                vec![0.0; lens[0]],
                vec![0.0; lens[1]],
                vec![0.0; lens[2]],
                vec![0.0; lens[3]],
            ],
            pos: [0; 4],
            lp: [0.0; 4],
            lfo_phase: 0.0,
            fb,
            damp,
            wet,
        }
    }

    #[inline]
    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let in_m = 0.5 * (l + r);
        let in_s = 0.5 * (l - r);
        // 2 级 Schroeder 全通扩散，打散纯音相位相干
        let g_ap = 0.58;
        let d1 = self.ap1[self.ap_pos[0]];
        let v1 = in_m - g_ap * d1;
        let o1 = d1 + g_ap * v1;
        self.ap1[self.ap_pos[0]] = v1;
        self.ap_pos[0] = (self.ap_pos[0] + 1) % self.ap1.len();

        let d2 = self.ap2[self.ap_pos[1]];
        let v2 = o1 - g_ap * d2;
        let diff_m = d2 + g_ap * v2;
        self.ap2[self.ap_pos[1]] = v2;
        self.ap_pos[1] = (self.ap_pos[1] + 1) % self.ap2.len();

        self.lfo_phase = (self.lfo_phase + 2.0 * core::f32::consts::PI * 0.43 / FS_F)
            % (2.0 * core::f32::consts::PI);
        let mod_off = [
            10.0 + 3.0 * libm::sinf(self.lfo_phase),
            10.0 + 3.0 * libm::cosf(self.lfo_phase * 1.13),
            10.0 - 3.0 * libm::sinf(self.lfo_phase * 0.87),
            10.0 - 3.0 * libm::cosf(self.lfo_phase * 0.97),
        ];

        for i in 0..4 {
            let len = self.lines[i].len();
            let off = mod_off[i];
            let oi = off as usize;
            let frac = off - oi as f32;
            // self.pos[i] 指向最旧样本（len 样本前），+oi 即读取 len - oi 样本前的长延迟线
            let idx0 = (self.pos[i] + oi) % len;
            let idx1 = (idx0 + 1) % len;
            let raw = self.lines[i][idx0] * (1.0 - frac) + self.lines[i][idx1] * frac;
            self.lp[i] += self.damp * (raw - self.lp[i]);
        }
        let y = self.lp;
        let s0 = 0.5 * (y[0] + y[1] + y[2] + y[3]);
        let s1 = 0.5 * (y[0] - y[1] + y[2] - y[3]);
        let s2 = 0.5 * (y[0] + y[1] - y[2] - y[3]);
        let s3 = 0.5 * (y[0] - y[1] - y[2] + y[3]);

        let next = [
            self.fb * s0 + 0.42 * (diff_m + in_s),
            self.fb * s1 + 0.42 * (diff_m - in_s),
            self.fb * s2 + 0.42 * (diff_m - 0.5 * in_s),
            self.fb * s3 + 0.42 * (diff_m + 0.5 * in_s),
        ];
        for i in 0..4 {
            self.lines[i][self.pos[i]] = next[i];
            self.pos[i] = (self.pos[i] + 1) % self.lines[i].len();
        }
        let wet_l = 0.55 * (y[0] + y[2]) + 0.25 * (y[1] - y[3]);
        let wet_r = 0.55 * (y[1] + y[3]) + 0.25 * (y[2] - y[0]);
        let dry = 1.0 - 0.30 * self.wet;
        (dry * l + self.wet * wet_l, dry * r + self.wet * wet_r)
    }
}

#[allow(dead_code)]
fn apply_hall(samples: &mut Vec<(f32, f32)>, rt60_s: f32, damp_hz: f32, wet: f32, tail_s: f32) {
    let mut rev = SimpleHallReverb::new(rt60_s, damp_hz, wet);
    for s in samples.iter_mut() {
        *s = rev.process(s.0, s.1);
    }
    let tail_n = (tail_s * FS_F) as usize;
    for _ in 0..tail_n {
        samples.push(rev.process(0.0, 0.0));
    }
}

/// 严格单声道厅堂混响（对称汇聚 FDN 四路输出，消除纯音/管乐左右相位抵消与摆动，适合调音审听）。
fn apply_hall_mono(samples: &mut Vec<f32>, rt60_s: f32, damp_hz: f32, wet: f32, tail_s: f32) {
    let mut rev = SimpleHallReverb::new(rt60_s, damp_hz, wet);
    for s in samples.iter_mut() {
        let (l, r) = rev.process(*s, *s);
        *s = 0.5 * (l + r);
    }
    let tail_n = (tail_s * FS_F) as usize;
    for _ in 0..tail_n {
        let (l, r) = rev.process(0.0, 0.0);
        samples.push(0.5 * (l + r));
    }
}

fn write_wav_mono_16(path: &Path, samples: &[f32], sample_rate: u32) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut peak = 1e-6_f32;
    for &x in samples {
        peak = peak.max(x.abs());
    }
    let norm = (0.88 / peak).min(6.0);

    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let num_samples = samples.len() as u32;
    let byte_rate = sample_rate * 2;
    let data_bytes = num_samples * 2;

    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&sample_rate.to_le_bytes()).unwrap();
    w.write_all(&byte_rate.to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();

    for &x in samples {
        let s = (x * norm).clamp(-1.0, 1.0);
        w.write_all(&((s * 32767.0) as i16).to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

#[allow(dead_code)]
fn write_wav_stereo_16(path: &Path, samples: &[(f32, f32)], sample_rate: u32) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut peak = 1e-6_f32;
    for &(l, r) in samples {
        peak = peak.max(l.abs()).max(r.abs());
    }
    let norm = (0.88 / peak).min(6.0);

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

fn midi_hz(midi: f32) -> f32 {
    440.0 * libm::powf(2.0, (midi - 69.0) / 12.0)
}

fn render_suona_demo(out_dir: &Path) {
    let mut eng = CoupledSuonaEngine::new(FS_F, SuonaParams::default());
    // 真实唢呐高穿透力演奏包络：足气丹田支撑 + 干脆单吐/上滑音衔接 + 利落收尾
    // 双簧片最佳声压甜点（0.695-0.745，既不憋片也不发虚，发挥最大穿透力）
    let breath_base: f32 = 0.705;
    let atk_s: f32 = 0.020;
    let rel_mid_s: f32 = 0.14;
    let rel_end_s: f32 = 0.20;
    let vib_rate_hz: f32 = 6.2;
    let vib_pm_depth: f32 = 0.048;

    // 唢呐《百鸟朝凤》风格片段：(midi, dur_s, breath_scale, open_holes, bend_end, flutter, phrase_end, entry_scoop_cents, tongue_dip)
    // 融入真实唢呐短倚音（38ms 快打音）与干脆单吐/气滑衔接，彻底告别生硬合成器换音
    type SuonaNote = (f32, f32, f32, u8, f32, f32, bool, f32, f32);
    let notes: &[SuonaNote] = &[
        (62.0, 1.25, 1.00, 0, 0.0, 0.0, false, -30.0, 0.00), // D4 筒音亮声起势（气冲上挑）
        (69.0, 0.75, 1.01, 4, 0.0, 0.0, false, -45.0, 0.15), // A4 大跳上行：干脆短吐 + 上滑音
        (71.0, 0.65, 1.01, 5, 0.0, 0.0, false, -14.0, 0.06), // B4 级进紧连（气柱不断）
        (76.0, 0.045, 1.01, 7, 0.0, 0.0, false, 0.0, 0.00),  // E5 短上倚音（真唢呐活指打音！）
        (74.0, 1.50, 1.02, 6, -0.22, 0.0, true, 0.0, 0.00),  // D5 饱满长音 + 哭腔收句
        (71.0, 0.65, 1.01, 5, 0.0, 0.0, false, -24.0, 0.00), // B4 新乐句干脆吐音起势
        (69.0, 0.70, 1.01, 4, 0.0, 0.0, false, 18.0, 0.08),  // A4 级进下行
        (74.0, 0.65, 1.01, 6, 0.0, 0.0, false, -40.0, 0.15), // D5 大跳上行（短吐上挑）
        (76.0, 1.15, 1.02, 7, 0.0, 0.45, false, -18.0, 0.08), // E5 花舌长音（高潮穿云）
        (74.0, 0.75, 1.01, 6, 0.0, 0.0, false, 16.0, 0.06),  // D5 紧连回落
        (71.0, 0.042, 1.01, 5, 0.0, 0.0, false, 0.0, 0.00),  // B4 短上倚音（真唢呐叠打音！）
        (69.0, 1.31, 1.02, 4, -0.18, 0.0, false, 0.0, 0.00), // A4 饱满托气 + 下滑哭腔
        (62.0, 2.10, 1.01, 0, 0.0, 0.0, true, 24.0, 0.14),   // D4 筒音厚实归宿（足气利落收尾）
    ];
    let mut out = Vec::new();
    let mut first_in_phrase = true;
    let total_notes = notes.len();
    for (idx, &(midi, dur_s, b_scale, holes, bend_end, flutter, phrase_end, entry_scoop, t_dip)) in
        notes.iter().enumerate()
    {
        let n = (dur_s * FS_F) as usize;
        let f0 = midi_hz(midi);
        let rel_dur = if idx + 1 == total_notes {
            rel_end_s
        } else {
            rel_mid_s
        };
        let breath = (breath_base * b_scale).clamp(0.62, 0.92);
        let tongue_s: f32 = 0.015;
        let scoop_s: f32 = if first_in_phrase { 0.048 } else { 0.034 };
        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            // 句首干脆起音 + 气冲音头（+8% 瞬时推气）；句内采用短促单吐/紧连，不断气不发虚
            let env_atk = if first_in_phrase {
                let au = (t / atk_s).clamp(0.0, 1.0);
                let rise = 0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au);
                let push = if t < 0.075 {
                    let pu = ((t - atk_s).max(0.0) / (0.075 - atk_s)).clamp(0.0, 1.0);
                    1.0 + 0.08 * (1.0 - pu) * rise
                } else {
                    1.0
                };
                rise * push
            } else if t < tongue_s && t_dip > 0.0 {
                let tu = (t / tongue_s).clamp(0.0, 1.0);
                1.0 - t_dip * libm::sinf(core::f32::consts::PI * tu)
            } else if t < 0.055 && t_dip > 0.0 {
                // 吐音释放后的微小气冲（+4%），带出真实唢呐的音头颗粒感
                let pu = ((t - tongue_s) / (0.055 - tongue_s)).clamp(0.0, 1.0);
                1.0 + 0.04 * (1.0 - pu)
            } else {
                1.0
            };
            // 句尾利落收气；句内全程不断气衔接（零松垮掉气）
            let env_rel = if phrase_end && (dur_s - t) < rel_dur {
                let ru = ((dur_s - t) / rel_dur).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };
            // 自然音头滑音（上挑/下垫），体现真实唢呐活指与气滑韵味
            let scoop_ratio = if entry_scoop != 0.0 && t < scoop_s {
                let su = (t / scoop_s).clamp(0.0, 1.0);
                let curve = (1.0 - su) * (1.0 - su);
                libm::powf(2.0, (entry_scoop * curve) / 1200.0)
            } else {
                1.0
            };
            // 长音中后段保持稳健腹压支撑（+2.5%，停在双簧片最佳声压甜点不憋片）
            let sustain_support = if dur_s >= 1.0 {
                1.0 + 0.025 * u * env_rel
            } else {
                1.0
            };
            let vib_ramp = ((u - 0.20).max(0.0) / 0.22).min(1.0);
            let vib_s = if bend_end == 0.0 {
                libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_ramp
            } else {
                0.0
            };
            let vib_pm = 1.0 + vib_pm_depth * vib_s;
            let vib_pitch = libm::powf(2.0, (14.0 * vib_s) / 1200.0);

            // 哭腔压音延后至音符后 45% 再下压，非句尾音最后 45 ms 平滑回正
            let bend = if bend_end != 0.0 && u > 0.52 {
                let bu = ((u - 0.52) / 0.36).min(1.0);
                let mut b = bend_end * bu * bu * (3.0 - 2.0 * bu);
                if !phrase_end && (dur_s - t) < 0.045 {
                    let back = ((dur_s - t) / 0.045).clamp(0.0, 1.0);
                    b *= back;
                }
                b
            } else {
                0.0
            };
            let ctrl = SuonaControl {
                breath_pressure: (breath * env_atk * env_rel * sustain_support * vib_pm)
                    .clamp(0.0, 1.25),
                fingering_hz: (f0 * scoop_ratio * vib_pitch).clamp(140.0, 2200.0),
                open_holes: holes,
                lip_bend: bend,
                vocal_formant_hz: 960.0 + 280.0 * bend,
                flutter: if u > 0.14 && u < 0.88 { flutter } else { 0.0 },
                tongue_contact: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }
        if phrase_end {
            let tail_ctrl = SuonaControl {
                breath_pressure: 0.0,
                fingering_hz: f0,
                open_holes: holes,
                lip_bend: 0.0,
                vocal_formant_hz: 960.0,
                flutter: 0.0,
                tongue_contact: 0.0,
            };
            for _ in 0..(FS / 2) {
                let (l, r) = eng.tick(&tail_ctrl);
                out.push(0.5 * (l + r));
            }
            first_in_phrase = true;
        } else {
            first_in_phrase = false;
        }
    }
    apply_hall_mono(&mut out, 1.85, 4200.0, 0.22, 2.0);
    write_wav_mono_16(&out_dir.join("wind_suona_bainiao.wav"), &out, FS as u32);
}

fn render_xun_demo(out_dir: &Path) {
    // 低音 G 调大埙（G3 = 196 Hz），40 维整曲 HL 拟合参数（零削波 + 自然气口起伏）
    const P: [f32; 40] = [
        0.87487, 0.84037, -0.06218, 1.40883, 1.12442, 0.92055, 0.72054, 1.18838, 1.13047, 0.67359,
        0.89312, 0.70470, 0.94700, 0.90800, 0.06226, 0.45459, 1.11173, 0.05329, 75.00000, 37.86228,
        0.86568, 0.02851, 0.24000, 0.67605, 1.08574, 1.32821, 0.01659, 2.44992, 3.23099, 3.98405,
        0.12000, 0.35178, 0.05979, 17.54187, 7.00000, -28.00000, 41.31688, 0.65877, 0.97266,
        1.11736,
    ];
    let mut xp = XunParams::default();
    xp.q_helm_0 = (xp.q_helm_0 * P[0]).clamp(28.0, 62.0);
    xp.b_jet_soft = (xp.b_jet_soft * P[1]).clamp(0.18, 0.52);
    xp.eta_bias_0 = (xp.eta_bias_0 + P[2]).clamp(-0.30, 0.15);
    xp.r_vortex_nl = (xp.r_vortex_nl * P[3]).clamp(0.25, 1.80);
    xp.kappa_turb = (xp.kappa_turb * P[4]).clamp(0.001, 0.025);
    xp.alpha_clay_hf = (xp.alpha_clay_hf * P[5]).clamp(0.40, 0.95);
    let mut xr = XunRadiationParams::default();
    xr.drive_gain_scale = (xr.drive_gain_scale * P[6]).clamp(0.22, 0.55);
    xr.pm_exp = (xr.pm_exp * P[7]).clamp(0.52, 0.95);
    xr.rad_lp_hz = (xr.rad_lp_hz * P[8]).clamp(1400.0, 4200.0);
    let mut eng = CoupledXunEngine::with_radiation(FS_F, 196.0, xp, xr);

    let notes: &[(f32, f32, f32, f32, bool)] = &[
        (55.0, 2.10, 0.98, 0.0, false),
        (57.0, 1.40, 1.00, 0.0, false),
        (60.0, 2.25, 1.01, 0.05, true),
        (57.0, 1.40, 0.99, 0.0, false),
        (62.0, 1.75, 1.01, 0.0, false),
        (64.0, 2.15, 1.01, 0.05, true),
        (62.0, 1.50, 1.00, 0.0, false),
        (60.0, 1.40, 0.98, 0.0, false),
        (57.0, 1.65, 0.98, 0.0, false),
        (55.0, 3.10, 0.98, 0.0, true),
    ];
    let mut out = Vec::new();
    let mut first_in_phrase = true;
    let total_notes = notes.len();
    let mut t_global = 0.0_f32;
    let atk_s = P[14].clamp(0.025, 0.18);
    let legato_dip_s = (P[18] * 0.001).clamp(0.012, 0.090);
    let pre_legato_s = (P[19] * 0.001).clamp(0.008, 0.060);
    let scoop_s = (P[36] * 0.001).clamp(0.020, 0.120);
    for (idx, &(midi, dur_s, b_scale, shade_target, phrase_end)) in notes.iter().enumerate() {
        let is_last = idx + 1 == total_notes;
        let dur_eff = if is_last {
            dur_s * P[39]
        } else if phrase_end {
            dur_s * P[38]
        } else {
            dur_s
        };
        let n = (dur_eff * FS_F) as usize;
        let f0 = midi_hz(midi);
        let rel_dur = (if is_last { P[16] } else { P[15] }).min(dur_eff * 0.72);
        let reg_base = if midi <= 57.5 {
            P[9]
        } else if midi <= 60.5 {
            P[10]
        } else {
            P[11]
        };
        let role_mul = if first_in_phrase {
            P[12]
        } else if phrase_end {
            P[13]
        } else {
            1.0
        };
        let breath = (reg_base * b_scale * role_mul).clamp(0.48, 1.08);
        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (dur_eff - t).max(0.0);
            let env_atk = if first_in_phrase {
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * (t / atk_s).clamp(0.0, 1.0))
            } else if t < legato_dip_s {
                1.0 - P[17] * libm::sinf(core::f32::consts::PI * (t / legato_dip_s).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let pre_leg = if !phrase_end && t_rem < pre_legato_s {
                let pu = (1.0 - t_rem / pre_legato_s).clamp(0.0, 1.0);
                1.0 - 0.5 * P[17] * (0.5 - 0.5 * libm::cosf(core::f32::consts::PI * pu))
            } else {
                1.0
            };
            let env_rel = if phrase_end && t_rem < rel_dur {
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * (t_rem / rel_dur).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let tail_dim = if phrase_end && u > 0.60 {
                let du = ((u - 0.60) / 0.40).clamp(0.0, 1.0);
                1.0 - P[21] * du * du
            } else {
                1.0
            };
            let ph = if u < P[23] {
                0.5 * u / P[23]
            } else {
                0.5 + 0.5 * (u - P[23]) / (1.0 - P[23])
            };
            let swell_shape = libm::sinf(core::f32::consts::PI * ph);
            let amp_eff = if idx == 0 {
                (P[22] * P[24]).min(0.40)
            } else if is_last {
                (P[22] * P[25]).min(0.36)
            } else {
                P[22]
            };
            let swell = (1.0 - 0.52 * amp_eff) + amp_eff * swell_shape;
            let micro_b = 1.0
                + P[26]
                    * (0.62 * libm::sinf(2.0 * core::f32::consts::PI * P[27] * t_global)
                        + 0.38 * libm::sinf(2.0 * core::f32::consts::PI * P[28] * t_global + 0.8));
            let vib_r = ((u - P[30]).max(0.0) / P[31]).min(1.0);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * P[29] * t)
                * (vib_r * vib_r * (3.0 - 2.0 * vib_r));
            let scoop_c = if first_in_phrase && t < scoop_s {
                let su = (t / scoop_s).clamp(0.0, 1.0);
                P[35] * (1.0 - su) * (1.0 - su)
            } else {
                0.0
            };
            let pitch_mul = libm::powf(
                2.0,
                (P[33] * vib_s + scoop_c + P[34] * swell_shape) / 1200.0,
            );
            let shade = if shade_target > 0.0 && u > 0.65 {
                let su = ((u - 0.65) / 0.35).min(1.0);
                (shade_target * P[37] * su * su * (3.0 - 2.0 * su)).clamp(0.0, 0.25)
            } else {
                0.0
            };
            let ctrl = XunControl {
                breath_pressure: (breath
                    * env_atk
                    * pre_leg
                    * env_rel
                    * tail_dim
                    * swell
                    * (1.0 + P[32] * vib_s)
                    * micro_b)
                    .clamp(0.0, 1.15),
                target_hz: (f0 * pitch_mul).clamp(130.0, 1200.0),
                custom_holes: None,
                shade,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        if phrase_end {
            let gap_n = ((FS_F * 0.62 * P[20]) as usize).max(1200);
            for _ in 0..gap_n {
                let (l, r) = eng.tick(&XunControl {
                    breath_pressure: 0.0,
                    target_hz: f0,
                    ..Default::default()
                });
                out.push(0.5 * (l + r));
                t_global += 1.0 / FS_F;
            }
            first_in_phrase = true;
        } else {
            first_in_phrase = false;
        }
    }
    apply_hall_mono(&mut out, 3.20, 2100.0, 0.26, 2.2);
    write_wav_mono_16(&out_dir.join("wind_xun_chuge.wav"), &out, FS as u32);
}

fn render_dizi_demo(out_dir: &Path) {
    let mut dp = DiziParams::default();
    // CMA-ES 40 维整曲 HL 最优笛膜耦合与运吐/气息时间常数（loss 1.649 -> 0.358）
    dp.chi_dimo = (dp.chi_dimo * 0.7895).clamp(0.05, 0.45);
    let mut eng = CoupledDiziEngine::new(FS_F, dp);
    eng.set_articulation(0.02017, 0.01855, 0.00204, 0.00230, 0.00363, 0.4861);

    // 《姑苏行》风格曲笛片段：(role, midi, dur_s, dyn_bias, tongue_dip, slap_u, flutter, vib_w, swell_w, scoop_c, gap_s, rel_s)
    // role: 0=LongLyrical, 1=StrongBeat, 2=WeakBeat, 3=FastTongue, 4=Ornament, 5=FlutterClimax
    type DiziNote = (u8, f32, f32, f32, f32, f32, f32, f32, f32, f32, f32, f32);
    let notes: &[DiziNote] = &[
        (
            0, 74.0, 1.38, 0.96, 0.00, -1.0, 0.00, 1.0, 1.00, -22.0, 0.00, 0.00,
        ), // D5 pp->ff 笛膜渐强绽放
        (
            1, 76.0, 0.50, 1.00, 0.72, 0.10, 0.00, 0.4, 0.20, -12.0, 0.00, 0.00,
        ), // E5 打音颗粒
        (
            2, 79.0, 0.56, 0.86, 0.65, 0.08, 0.00, 0.5, 0.20, -14.0, 0.00, 0.00,
        ), // G5 轻盈上行
        (
            5, 81.0, 0.92, 1.05, 0.78, -1.0, 0.65, 0.0, 0.60, -18.0, 0.00, 0.00,
        ), // A5 高潮花舌
        (
            1, 79.0, 0.46, 0.98, 0.75, 0.10, 0.00, 0.3, 0.00, 0.0, 0.00, 0.00,
        ), // G5
        (
            2, 76.0, 0.42, 0.82, 0.60, -1.0, 0.00, 0.2, 0.00, 0.0, 0.00, 0.00,
        ), // E5
        (
            0, 74.0, 0.82, 0.94, 0.68, 0.08, 0.00, 0.9, 0.70, 0.0, 0.14, 0.11,
        ), // D5 乐句呼吸收束
        (
            3, 74.0, 0.24, 0.96, 0.00, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // D5 吐音颗粒起势
        (
            3, 76.0, 0.22, 0.88, 0.85, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // E5
        (
            3, 79.0, 0.22, 0.98, 0.88, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // G5
        (
            3, 81.0, 0.24, 1.02, 0.88, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // A5
        (
            3, 79.0, 0.22, 0.88, 0.85, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // G5
        (
            3, 76.0, 0.22, 0.84, 0.82, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // E5
        (
            1, 74.0, 0.56, 0.98, 0.78, 0.08, 0.00, 0.5, 0.30, 0.0, 0.00, 0.00,
        ), // D5 落拍
        (
            2, 71.0, 0.50, 0.82, 0.65, -1.0, 0.00, 0.4, 0.20, 12.0, 0.00, 0.00,
        ), // B4
        (
            2, 69.0, 0.58, 0.80, 0.62, 0.09, 0.00, 0.6, 0.30, 0.0, 0.00, 0.00,
        ), // A4
        (
            4, 76.0, 0.055, 0.92, 0.00, -1.0, 0.00, 0.0, 0.00, 0.0, 0.00, 0.00,
        ), // E5 短倚音活指打音
        (
            0, 74.0, 1.48, 0.96, 0.00, -1.0, 0.00, 1.0, 0.95, -16.0, 0.25, 0.22,
        ), // D5 悠扬收尾
    ];
    let mut out = Vec::new();
    let mut after_gap = true;
    let mut t_global = 0.0_f32;
    let pre_tongue_s = 0.01609_f32;
    let tongue_peak = 0.8991_f32;
    let tongue_rel_s = 0.00617_f32;
    let atk_s_phrase = 0.04272_f32;
    let scoop_dur_s = 0.04546_f32;
    let rebound_dur_s = 0.02504_f32;
    for (
        idx,
        &(
            role,
            midi,
            dur_s,
            dyn_bias,
            tongue_dip,
            slap_u,
            flutter,
            vib_w,
            swell_w,
            scoop_c,
            gap_s,
            rel_s,
        ),
    ) in notes.iter().enumerate()
    {
        let dur_scale = match role {
            0 => 1.0862_f32, // lyrical_rubato
            3 => 0.9345_f32, // fast_run_push
            _ => 1.0,
        };
        let dur_eff = (dur_s * dur_scale).max(0.035);
        let n = (dur_eff * FS_F) as usize;
        let f0 = midi_hz(midi);
        let reg_base = if midi < 72.5 {
            0.6792
        } else if midi < 78.5 {
            0.7244
        } else {
            0.9619
        };
        let role_dyn = match role {
            0 | 1 | 5 => 1.0820_f32,
            2 => 0.7755,
            3 => 1.0104,
            _ => 0.9800,
        };
        let p_nom = (reg_base * dyn_bias * role_dyn).clamp(0.36, 1.18);
        let next_pre = if gap_s <= 0.001 && idx + 1 < notes.len() {
            notes[idx + 1].4
        } else {
            0.0
        };
        let reg_tight = 0.3524 + 0.2629 * ((midi - 69.0) / 14.0).clamp(0.0, 1.0);
        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (dur_eff - t).max(0.0);
            let mut tongue = 0.0_f32;
            if tongue_dip > 0.01 && !after_gap && t < tongue_rel_s {
                let ru = (t / tongue_rel_s).clamp(0.0, 1.0);
                tongue = tongue.max(
                    (tongue_dip
                        * tongue_peak
                        * 0.5
                        * (1.0 + libm::cosf(core::f32::consts::PI * ru)))
                    .clamp(0.0, 0.95),
                );
            }
            if next_pre > 0.01 && t_rem < pre_tongue_s {
                let pu = (1.0 - t_rem / pre_tongue_s).clamp(0.0, 1.0);
                tongue = tongue.max(
                    (next_pre * tongue_peak * 0.5 * (1.0 - libm::cosf(core::f32::consts::PI * pu)))
                        .clamp(0.0, 0.95),
                );
            }
            let atk = if after_gap {
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * (t / atk_s_phrase).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let rebound = if tongue_dip > 0.01
                && !after_gap
                && t >= tongue_rel_s
                && t < tongue_rel_s + rebound_dur_s
            {
                1.0 + 0.0329
                    * libm::sinf(
                        core::f32::consts::PI
                            * ((t - tongue_rel_s) / rebound_dur_s).clamp(0.0, 1.0),
                    )
            } else {
                1.0
            };
            let mut swell_shape = 0.0_f32;
            let swell = if swell_w > 0.01 {
                let pk = 0.7752_f32;
                let ph = if u < pk {
                    0.5 * u / pk
                } else {
                    0.5 + 0.5 * (u - pk) / (1.0 - pk)
                };
                let amp_eff = if idx == 0 {
                    (0.4940_f32 * 1.8568).min(0.66)
                } else {
                    (0.4940 * swell_w).min(0.58)
                };
                swell_shape = libm::sinf(core::f32::consts::PI * ph);
                (1.0 - 0.58 * amp_eff) + amp_eff * swell_shape
            } else {
                1.0
            };
            let rel = if rel_s > 0.005 && t_rem < rel_s {
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * (t_rem / rel_s).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let micro_b = 1.0
                + 0.0066
                    * (0.62 * libm::sinf(2.0 * core::f32::consts::PI * 2.3 * t_global)
                        + 0.38 * libm::sinf(2.0 * core::f32::consts::PI * 3.7 * t_global + 0.9));
            let vib_r = ((u - 0.2573).max(0.0) / 0.26).min(1.0);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * 5.2043 * t)
                * (vib_r * vib_r * (3.0 - 2.0 * vib_r) * vib_w);
            let scoop_cents = if scoop_c.abs() > 0.5 && t < scoop_dur_s {
                let su = (t / scoop_dur_s).clamp(0.0, 1.0);
                scoop_c * 0.9507 * (1.0 - su) * (1.0 - su)
            } else {
                0.0
            };
            let swell_cents = 4.3547 * swell_shape * swell_w;
            let tail_cents = if rel_s > 0.005 && t_rem < rel_s {
                let ru = (1.0 - t_rem / rel_s).clamp(0.0, 1.0);
                -4.7594 * ru * ru
            } else {
                0.0
            };
            let pitch_mul = libm::powf(
                2.0,
                (14.5446 * vib_s + scoop_cents + swell_cents + tail_cents) / 1200.0,
            );
            let slap = if slap_u > 0.0 {
                let du = (u - slap_u) / 0.010;
                if du.abs() < 2.5 {
                    0.6670 * libm::expf(-0.5 * du * du)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let p_now = (p_nom * atk * rebound * swell * rel * (1.0 + 0.0819 * vib_s) * micro_b)
                .clamp(0.0, 1.24);
            let ctrl = JetWindControl {
                breath_pressure: p_now,
                target_hz: (f0 * pitch_mul).clamp(220.0, 2200.0),
                embouchure_tightness: (reg_tight + 0.1457 * (p_now - 0.78)).clamp(0.28, 0.88),
                tongue_valve: tongue,
                flutter_depth: if flutter > 0.01 && u > 0.16 && u < 0.86 {
                    (flutter * 1.3199).clamp(0.0, 0.95)
                } else {
                    0.0
                },
                finger_slap_impulse: slap,
                vib_ref_pressure: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        let gap_n = (gap_s * 0.8613 * FS_F) as usize;
        for _ in 0..gap_n {
            let (l, r) = eng.tick(&JetWindControl {
                breath_pressure: 0.0,
                target_hz: f0,
                embouchure_tightness: reg_tight,
                ..Default::default()
            });
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        after_gap = gap_n > 0;
    }
    apply_hall_mono(&mut out, 1.45, 4600.0, 0.20, 1.0);
    write_wav_mono_16(&out_dir.join("wind_dizi_gusu.wav"), &out, FS as u32);
}

fn render_dongxiao_demo(out_dir: &Path) {
    // 《平沙落雁》风格洞箫：40 维整曲 HL 拟合参数（单声道精准镜像，零左右偏频）
    const P: [f32; 40] = [
        0.00517, 0.01174, 0.00371, 0.00293, 0.00566, 0.12000, 0.80000, 1.08812, 1.00775, 0.44000,
        0.76000, 0.86153, 0.61012, 0.81466, 0.73692, 1.04648, 0.89397, 0.05538, 0.09427, 48.34654,
        0.23064, 0.59088, 0.40189, 0.10873, 0.00550, 0.26535, 0.52133, 1.34391, 0.00898, 0.79094,
        5.07692, 0.25093, 0.33064, 0.12306, 12.50381, 1.15963, -19.88867, 41.07199, -8.09317,
        0.95812,
    ];
    let mut dp = DongxiaoParams::default();
    dp.g_jet_0 = (dp.g_jet_0 * P[6]).clamp(0.45, 1.35);
    dp.b_jet_ratio = (dp.b_jet_ratio * P[7]).clamp(0.32, 0.62);
    dp.f_emb_inertance = (dp.f_emb_inertance * P[8]).clamp(1200.0, 3200.0);
    dp.kappa_velvet = (dp.kappa_velvet * P[9]).clamp(0.015, 0.14);
    dp.f_velvet_lp = (dp.f_velvet_lp * P[10]).clamp(800.0, 2600.0);
    dp.kappa_lip = (dp.kappa_lip * P[11]).clamp(-0.08, 0.28);
    let mut eng = CoupledDongxiaoEngine::new(FS_F, dp);
    eng.set_articulation(P[0], P[1], P[2], P[3], P[4], P[5]);

    let notes: &[(f32, f32, f32, u8)] = &[
        (62.0, 1.55, 0.96, 0),
        (64.0, 1.00, 0.98, 2),
        (67.0, 1.25, 1.00, 1),
        (69.0, 1.60, 1.05, 3),
        (67.0, 0.95, 0.98, 0),
        (64.0, 0.90, 0.94, 2),
        (62.0, 1.25, 0.92, 3),
        (69.0, 1.15, 1.02, 0),
        (71.0, 1.20, 1.05, 1),
        (69.0, 1.05, 0.98, 2),
        (62.0, 2.10, 0.94, 3),
    ];
    let mut out = Vec::new();
    let mut first_in_phrase = true;
    let total_notes = notes.len();
    let mut t_global = 0.0_f32;
    let atk_s = P[17].clamp(0.025, 0.16);
    let legato_dip_s = (P[19] * 0.001).clamp(0.015, 0.095);
    let scoop_s = (P[37] * 0.001).clamp(0.020, 0.110);
    for (idx, &(midi, dur_s, b_bias, role)) in notes.iter().enumerate() {
        let is_last = idx + 1 == total_notes;
        let phrase_end = role == 3;
        let dur_eff = if phrase_end || role == 0 {
            dur_s * P[39]
        } else {
            dur_s
        };
        let n = (dur_eff * FS_F) as usize;
        let f0 = midi_hz(midi);
        let reg_base = if midi <= 64.5 {
            P[12]
        } else if midi <= 67.5 {
            P[13]
        } else {
            P[14]
        };
        let role_mul = match role {
            0 | 1 => P[15],
            2 => P[16],
            _ => 0.96,
        };
        let breath = (reg_base * b_bias * role_mul).clamp(0.45, 1.12);
        let rel_dur = (if is_last { P[21] } else { P[20] }).min(dur_eff * 0.65);
        let emb_reg = P[22] + P[23] * ((midi - 62.0) / 10.0).clamp(0.0, 1.0);
        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (dur_eff - t).max(0.0);
            let atk = if first_in_phrase {
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * (t / atk_s).clamp(0.0, 1.0))
            } else if t < legato_dip_s {
                1.0 - P[18] * libm::sinf(core::f32::consts::PI * (t / legato_dip_s).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let rel = if phrase_end && t_rem < rel_dur {
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * (t_rem / rel_dur).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let ph = if u < P[26] {
                0.5 * u / P[26]
            } else {
                0.5 + 0.5 * (u - P[26]) / (1.0 - P[26])
            };
            let swell_shape = libm::sinf(core::f32::consts::PI * ph);
            let amp_eff = if idx == 0 {
                (P[25] * P[27]).min(0.45)
            } else {
                P[25]
            };
            let swell = (1.0 - 0.54 * amp_eff) + amp_eff * swell_shape;
            let micro_b = 1.0
                + P[28]
                    * (0.60 * libm::sinf(2.0 * core::f32::consts::PI * 2.1 * t_global)
                        + 0.40 * libm::sinf(2.0 * core::f32::consts::PI * 3.5 * t_global + 1.1));
            let vib_r = ((u - P[31]).max(0.0) / P[32]).min(1.0);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * P[30] * t)
                * (vib_r * vib_r * (3.0 - 2.0 * vib_r));
            let scoop_c = if first_in_phrase && t < scoop_s {
                let su = (t / scoop_s).clamp(0.0, 1.0);
                P[36] * (1.0 - su) * (1.0 - su)
            } else {
                0.0
            };
            let tail_c = if phrase_end && t_rem < rel_dur {
                let ru = (1.0 - t_rem / rel_dur).clamp(0.0, 1.0);
                P[38] * ru * ru
            } else {
                0.0
            };
            let pitch_mul = libm::powf(2.0, (P[34] * vib_s + scoop_c + tail_c) / 1200.0);
            let p_now =
                (breath * atk * rel * swell * (1.0 + P[33] * vib_s) * micro_b).clamp(0.0, 1.18);
            let ctrl = JetWindControl {
                breath_pressure: p_now,
                target_hz: (f0 * pitch_mul).clamp(200.0, 1800.0),
                embouchure_tightness: (emb_reg + P[24] * (p_now - 0.76)).clamp(0.18, 0.78),
                tongue_valve: 0.0,
                flutter_depth: 0.0,
                finger_slap_impulse: 0.0,
                vib_ref_pressure: (breath * P[35]).clamp(0.35, 1.15),
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        if phrase_end {
            let gap_n = ((FS_F * 0.28 * P[29]) as usize).max(800);
            for _ in 0..gap_n {
                let (l, r) = eng.tick(&JetWindControl {
                    breath_pressure: 0.0,
                    target_hz: f0,
                    embouchure_tightness: emb_reg,
                    ..Default::default()
                });
                out.push(0.5 * (l + r));
                t_global += 1.0 / FS_F;
            }
            first_in_phrase = true;
        } else {
            first_in_phrase = false;
        }
    }
    apply_hall_mono(&mut out, 2.10, 2800.0, 0.24, 1.4);
    write_wav_mono_16(&out_dir.join("wind_dongxiao_pingsha.wav"), &out, FS as u32);
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    println!(
        "Rendering 4 Chinese wind physical modeling demos to {}...",
        out_dir.display()
    );
    render_suona_demo(out_dir);
    render_xun_demo(out_dir);
    render_dizi_demo(out_dir);
    render_dongxiao_demo(out_dir);
    println!("Done!");
}
