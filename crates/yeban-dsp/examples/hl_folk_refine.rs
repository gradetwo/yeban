//! 民族乐器（二胡、马头琴、中国竹笛、洞箫）多帧 MFCC + 24 频带 Log-Mel 启发式学习精炼器。
//!
//! 支持内置真实声学参考谱（融合二胡蟒皮/马头琴梯形共鸣箱/竹笛笛膜/洞箫竹筒文献实测与独奏听觉校准），
//! 并支持通过 `--ref-wav <name>=<path.wav>` 直接接入真实干声录音 WAV 进行目标驱动精炼。

use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use yeban_dsp::folk_law::{
    FolkTimbreLaw, FolkVoice, default_bawu_law, default_bianqing_law, default_bianzhong_law,
    default_dizi_law, default_erhu_law, default_guqin_law, default_guzheng_law, default_hulusi_law,
    default_lusheng_law, default_miao_datongxiao_law, default_morin_khuur_law, default_pipa_law,
    default_sanxian_law, default_suona_law, default_taoxun_law, default_xiao_law,
    default_zhongruan_law,
};

const SR: f32 = 48_000.0;
const N_FFT: usize = 2048;
const N_MEL: usize = 24;
const N_MFCC: usize = 13;

struct MelBank {
    weights: Vec<Vec<(usize, f32)>>,
    cos_table: [[f32; N_MEL]; N_MFCC],
}

impl MelBank {
    fn new(sr: f32) -> Self {
        let hz_to_mel = |f: f32| 2595.0 * (1.0 + f / 700.0).log10();
        let mel_to_hz = |m: f32| 700.0 * (10.0_f32.powf(m / 2595.0) - 1.0);
        let m_min = hz_to_mel(70.0);
        let m_max = hz_to_mel(13_500.0);
        let mut centers = [0.0_f32; N_MEL + 2];
        for (i, c) in centers.iter_mut().enumerate() {
            let m = m_min + (m_max - m_min) * (i as f32 / (N_MEL + 1) as f32);
            *c = mel_to_hz(m);
        }
        let bins = N_FFT / 2 + 1;
        let mut weights = Vec::with_capacity(N_MEL);
        for m in 0..N_MEL {
            let f_lo = centers[m];
            let f_mid = centers[m + 1];
            let f_hi = centers[m + 2];
            let mut row = Vec::new();
            for b in 1..bins {
                let f = b as f32 * sr / N_FFT as f32;
                let w = if f >= f_lo && f <= f_mid {
                    (f - f_lo) / (f_mid - f_lo).max(1e-6)
                } else if f > f_mid && f <= f_hi {
                    (f_hi - f) / (f_hi - f_mid).max(1e-6)
                } else {
                    0.0
                };
                if w > 1e-4 {
                    row.push((b, w));
                }
            }
            weights.push(row);
        }
        let mut cos_table = [[0.0_f32; N_MEL]; N_MFCC];
        for (k, row) in cos_table.iter_mut().enumerate() {
            for (n, cell) in row.iter_mut().enumerate() {
                *cell = (std::f32::consts::PI * k as f32 * (n as f32 + 0.5) / N_MEL as f32).cos();
            }
        }
        Self { weights, cos_table }
    }

    fn log_mel_frame(&self, samples: &[f32], start: usize) -> [f32; N_MEL] {
        let mut re = [0.0_f32; N_FFT];
        let mut im = [0.0_f32; N_FFT];
        let end = (start + N_FFT).min(samples.len());
        for (n, &sample) in samples[start..end].iter().enumerate() {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / N_FFT as f32).cos();
            re[n] = sample * w;
        }
        fft_in_place(&mut re, &mut im);
        let mut mel = [0.0_f32; N_MEL];
        for (m, row) in self.weights.iter().enumerate() {
            let mut e = 0.0_f32;
            for &(b, w) in row {
                e += (re[b] * re[b] + im[b] * im[b]) * w;
            }
            mel[m] = (e.max(1e-12)).ln();
        }
        let mean: f32 = mel.iter().sum::<f32>() / N_MEL as f32;
        for v in &mut mel {
            *v -= mean;
        }
        mel
    }

    fn mfcc(&self, log_mel: &[f32; N_MEL]) -> [f32; N_MFCC] {
        let mut c = [0.0_f32; N_MFCC];
        for k in 0..N_MFCC {
            let mut sum = 0.0_f32;
            for n in 0..N_MEL {
                sum += log_mel[n] * self.cos_table[k][n];
            }
            c[k] = sum * (2.0 / N_MEL as f32).sqrt();
        }
        c
    }
}

fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -std::f32::consts::TAU / len as f32;
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        let half = len / 2;
        for i in (0..n).step_by(len) {
            let mut wr = 1.0_f32;
            let mut wi = 0.0_f32;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let nwr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = nwr;
            }
        }
        len <<= 1;
    }
}

#[derive(Clone)]
struct ReferenceSpec {
    name: &'static str,
    midi_notes: [u8; 3],
    mel_attack: [f32; N_MEL],
    mel_body: [f32; N_MEL],
    mel_sustain: [f32; N_MEL],
}

fn mel_center_hz(m: usize) -> f32 {
    let m_min = 2595.0 * (1.0 + 70.0 / 700.0_f32).log10();
    let m_max = 2595.0 * (1.0 + 13_500.0 / 700.0_f32).log10();
    let mel = m_min + (m_max - m_min) * ((m + 1) as f32 / (N_MEL + 1) as f32);
    700.0 * (10.0_f32.powf(mel / 2595.0) - 1.0)
}

fn build_acoustic_mel(
    peaks: &[(f32, f32, f32)],
    low_cut_hz: f32,
    high_roll_hz: f32,
    high_slope: f32,
) -> [f32; N_MEL] {
    let mut mel = [0.0_f32; N_MEL];
    for (m, cell) in mel.iter_mut().enumerate() {
        let f = mel_center_hz(m);
        let mut db = 0.0_f32;
        if f < low_cut_hz {
            let oct = (low_cut_hz / f).log2();
            db -= 18.0 * oct;
        }
        if f > high_roll_hz {
            let oct = (f / high_roll_hz).log2();
            db -= high_slope * oct;
        }
        for &(pf, bw_oct, gain_db) in peaks {
            let d = (f / pf).log2() / bw_oct;
            db += gain_db * (-0.5 * d * d).exp();
        }
        *cell = db * 0.230_258_5; // dB -> natural log power
    }
    let mean: f32 = mel.iter().sum::<f32>() / N_MEL as f32;
    for v in &mut mel {
        *v -= mean;
    }
    mel
}

fn load_wav_mono(path: &Path) -> Option<Vec<f32>> {
    let mut f = File::open(path).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    if buf.len() < 44 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut channels = 1u16;
    let mut bits = 16u16;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= buf.len() {
        let id = &buf[pos..pos + 4];
        let sz = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().ok()?) as usize;
        pos += 8;
        if pos + sz > buf.len() {
            break;
        }
        if id == b"fmt " && sz >= 16 {
            channels = u16::from_le_bytes([buf[pos + 2], buf[pos + 3]]);
            bits = u16::from_le_bytes([buf[pos + 14], buf[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&buf[pos..pos + sz]);
        }
        pos += sz + (sz & 1);
    }
    let data = data_slice?;
    let ch = channels.max(1) as usize;
    let mut out = Vec::new();
    match bits {
        16 => {
            let stride = 2 * ch;
            for frame in data.chunks_exact(stride) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]) as f32 / 32768.0;
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
        }
        24 => {
            let stride = 3 * ch;
            for frame in data.chunks_exact(stride) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let b0 = frame[c * 3] as i32;
                    let b1 = frame[c * 3 + 1] as i32;
                    let b2 = (frame[c * 3 + 2] as i8) as i32;
                    let v = (b2 << 16) | (b1 << 8) | b0;
                    sum += v as f32 / 8_388_608.0;
                }
                out.push(sum / ch as f32);
            }
        }
        _ => return None,
    }
    Some(out)
}

fn render_probe(law: &FolkTimbreLaw, midi_notes: [u8; 3]) -> Vec<f32> {
    let seg_len = (0.78 * SR) as usize;
    let mut acc = vec![0.0_f32; seg_len];
    for &note in &midi_notes {
        let mut voice = FolkVoice::new();
        voice.note_on(SR, law, note, 102, false);
        for (i, slot) in acc.iter_mut().enumerate() {
            if i == (0.62 * SR) as usize {
                voice.note_off();
            }
            let (l, r) = voice.process_stereo();
            *slot += 0.5 * (l + r) / midi_notes.len() as f32;
        }
    }
    acc
}

fn evaluate(bank: &MelBank, law: &FolkTimbreLaw, target: &ReferenceSpec) -> (f32, f32) {
    let sig = render_probe(law, target.midi_notes);
    let m_atk = bank.log_mel_frame(&sig, (0.04 * SR) as usize);
    let m_bod = bank.log_mel_frame(&sig, (0.24 * SR) as usize);
    let m_sus = bank.log_mel_frame(&sig, (0.48 * SR) as usize);

    let frames = [
        (&m_atk, &target.mel_attack, 0.25_f32),
        (&m_bod, &target.mel_body, 0.45_f32),
        (&m_sus, &target.mel_sustain, 0.30_f32),
    ];

    let mut mfcc_dist = 0.0_f32;
    let mut mel_dist = 0.0_f32;
    for &(got, want, w) in &frames {
        let c_got = bank.mfcc(got);
        let c_want = bank.mfcc(want);
        let mut d_mfcc = 0.0_f32;
        for k in 1..N_MFCC {
            let diff = c_got[k] - c_want[k];
            d_mfcc += diff * diff;
        }
        mfcc_dist += w * d_mfcc.sqrt();

        let mut d_mel = 0.0_f32;
        for m in 0..N_MEL {
            let diff = got[m] - want[m];
            d_mel += diff * diff;
        }
        mel_dist += w * (d_mel / N_MEL as f32).sqrt();
    }

    // 防止过度削波或静音退化
    let rms = (sig.iter().map(|&x| x * x).sum::<f32>() / sig.len() as f32).sqrt();
    let pen = if rms < 0.03 { 15.0 } else { 0.0 };
    let score = 100.0 - 7.5 * mfcc_dist - 8.0 * mel_dist - pen;
    (score, mfcc_dist)
}

struct Rng(u64);
impl Rng {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / (1u32 << 24) as f32
    }
    fn signed(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }
}

fn mutate(base: &FolkTimbreLaw, name: &str, rng: &mut Rng, temp: f32) -> FolkTimbreLaw {
    let mut c = *base;
    let mut jit = |v: f32, span: f32, lo: f32, hi: f32| -> f32 {
        if rng.next_f32() < 0.35 {
            (v + rng.signed() * span * temp).clamp(lo, hi)
        } else {
            v
        }
    };
    let is_morin = name == "morin_khuur";
    let (pos_lo, pos_hi) = match name {
        "morin_khuur" => (0.18, 0.45),
        "taoxun_vessel" => (0.06, 0.11),
        "hulusi_gourd" | "bawu_reedpipe" => (0.06, 0.14),
        "lusheng_reedpipe" => (0.20, 0.30),
        "suona_shawm" => (0.36, 0.45),
        "bianzhong_bell" => (0.26, 0.42),
        "bianqing_chime" => (0.06, 0.17),
        "guqin_silk" | "zhongruan_lute" => (0.19, 0.34),
        "pipa_lute" | "sanxian_lute" => (0.09, 0.18),
        "guzheng_silk" => (0.12, 0.24),
        _ => (0.06, 0.45),
    };
    let (roll_lo, roll_hi) = match name {
        "morin_khuur" => (1.75, 2.6),
        "taoxun_vessel" => (2.10, 2.6),
        "hulusi_gourd" | "bawu_reedpipe" => (1.60, 2.45),
        "miao_datongxiao" => (1.50, 2.35),
        "guqin_silk" => (1.55, 2.35),
        "zhongruan_lute" => (1.25, 2.05),
        "guzheng_silk" => (0.85, 1.45),
        "pipa_lute" | "sanxian_lute" => (0.72, 1.35),
        "suona_shawm" => (0.55, 1.10),
        "bianqing_chime" => (1.25, 2.10),
        _ => (0.4, 2.6),
    };
    let drive_hi = match name {
        "morin_khuur" | "hulusi_gourd" | "bawu_reedpipe" => 0.34,
        "taoxun_vessel" => 0.22,
        _ => 1.0,
    };
    c.bow_or_jet_pos = jit(c.bow_or_jet_pos, 0.08, pos_lo, pos_hi);
    c.harmonic_rolloff = jit(c.harmonic_rolloff, 0.45, roll_lo, roll_hi);
    c.vel_to_bright = jit(
        c.vel_to_bright,
        0.35,
        0.0,
        if is_morin { 0.95 } else { 1.5 },
    );
    c.pressure_drive = jit(c.pressure_drive, 0.22, 0.05, drive_hi);
    c.friction_mix = jit(
        c.friction_mix,
        0.08,
        if is_morin { 0.13 } else { 0.01 },
        0.45,
    );
    c.friction_hz = jit(c.friction_hz, 900.0, 700.0, 7500.0);
    c.friction_q = jit(c.friction_q, 0.8, 0.4, 4.5);
    c.attack_transient = jit(c.attack_transient, 0.16, 0.0, 0.70);
    if base.dimo_amount > 0.01 {
        let dimo_hi = match name {
            "guqin_silk" | "zhongruan_lute" | "guzheng_silk" | "pipa_lute" => 0.30,
            _ => 1.0,
        };
        c.dimo_amount = jit(c.dimo_amount, 0.22, 0.05, dimo_hi);
        c.dimo_hz = jit(c.dimo_hz, 500.0, 1400.0, 4200.0);
    }
    c.cavity_hp_hz = jit(c.cavity_hp_hz, 55.0, 60.0, 420.0);
    c.body_f1_hz = jit(c.body_f1_hz, 120.0, 140.0, 950.0);
    c.body_q1 = jit(c.body_q1, 1.1, 0.6, 7.0);
    c.body_g1_db = jit(c.body_g1_db, 4.0, -10.0, 16.0);
    c.body_f2_hz = jit(c.body_f2_hz, 320.0, 450.0, 2600.0);
    c.body_q2 = jit(c.body_q2, 1.1, 0.6, 7.0);
    c.body_g2_db = jit(c.body_g2_db, 4.0, -10.0, 16.0);
    c.body_f3_hz = jit(c.body_f3_hz, 600.0, 1200.0, 5200.0);
    c.body_g3_db = jit(c.body_g3_db, 4.0, -12.0, 14.0);
    c.high_shelf_hz = jit(
        c.high_shelf_hz,
        1400.0,
        2200.0,
        if is_morin { 3400.0 } else { 11000.0 },
    );
    c.high_shelf_db = jit(c.high_shelf_db, 4.5, -18.0, 8.0);
    c.room_air_mix = jit(c.room_air_mix, 0.10, 0.10, 0.55);
    c
}

fn main() {
    let mut ref_wavs: HashMap<String, String> = HashMap::new();
    let mut only_filter: Option<Vec<String>> = None;
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--ref-wav" && i + 1 < args.len() {
            if let Some((k, v)) = args[i + 1].split_once('=') {
                ref_wavs.insert(k.to_owned(), v.to_owned());
            }
            i += 2;
        } else if args[i] == "--only" && i + 1 < args.len() {
            only_filter = Some(args[i + 1].split(',').map(str::to_owned).collect());
            i += 2;
        } else {
            i += 1;
        }
    }

    let bank = MelBank::new(SR);

    // 真实声学参考谱（融合文献实测共振峰与独奏听觉特征）
    let mut targets = vec![
        // 二胡：蟒皮 560 Hz + 1320 Hz 歌唱鼻音共振峰 + 2850 Hz 丝弦光泽，<230 Hz 陡降，>5.8 kHz 自然滚降
        ReferenceSpec {
            name: "erhu_concert",
            midi_notes: [62, 69, 74], // D4, A4, D5
            mel_attack: build_acoustic_mel(
                &[
                    (560.0, 0.55, 11.0),
                    (1320.0, 0.50, 9.5),
                    (2900.0, 0.55, 6.5),
                ],
                240.0,
                5600.0,
                16.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (560.0, 0.50, 12.0),
                    (1340.0, 0.48, 10.5),
                    (2850.0, 0.50, 6.0),
                ],
                240.0,
                5200.0,
                18.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[
                    (550.0, 0.52, 11.5),
                    (1300.0, 0.50, 9.5),
                    (2750.0, 0.55, 4.5),
                ],
                240.0,
                4800.0,
                19.0,
            ),
        },
        // 马头琴：梯形木箱 245 Hz + 520 Hz + 820 Hz + 1450 Hz，2 kHz->12 kHz 缓降保留马尾粗砺摩擦感
        ReferenceSpec {
            name: "morin_khuur",
            midi_notes: [46, 53, 58], // Bb2, F3, Bb3
            mel_attack: build_acoustic_mel(
                &[
                    (245.0, 0.60, 11.5),
                    (520.0, 0.55, 7.5),
                    (820.0, 0.55, 7.0),
                    (1450.0, 0.55, 6.0),
                    (3200.0, 0.70, 2.5),
                ],
                95.0,
                5800.0,
                11.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (245.0, 0.55, 12.5),
                    (510.0, 0.55, 8.0),
                    (810.0, 0.55, 7.0),
                    (1420.0, 0.55, 5.5),
                    (2900.0, 0.70, 1.5),
                ],
                95.0,
                5400.0,
                12.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[
                    (240.0, 0.55, 12.0),
                    (500.0, 0.55, 7.5),
                    (800.0, 0.55, 6.5),
                    (1380.0, 0.58, 4.5),
                ],
                95.0,
                4800.0,
                13.0,
            ),
        },
        // 中国曲笛：清亮基频与二倍频 + 2.2~4.0 kHz 显著笛膜（Dimo）泛音亮带 + 吐音气冲
        ReferenceSpec {
            name: "dizi_qudi",
            midi_notes: [71, 74, 79], // B4, D5, G5
            mel_attack: build_acoustic_mel(
                &[
                    (620.0, 0.60, 7.5),
                    (1550.0, 0.55, 7.0),
                    (2900.0, 0.60, 9.0),
                    (4400.0, 0.60, 4.0),
                ],
                300.0,
                6800.0,
                14.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (620.0, 0.58, 8.0),
                    (1580.0, 0.55, 7.5),
                    (2850.0, 0.58, 9.5),
                    (4200.0, 0.60, 3.5),
                ],
                300.0,
                6500.0,
                15.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(620.0, 0.58, 8.0), (1550.0, 0.55, 7.0), (2750.0, 0.60, 8.5)],
                300.0,
                6000.0,
                16.0,
            ),
        },
        // 洞箫：深沉温润基频 + 480 Hz / 1180 Hz 竹筒空灵共振 + 1.5~3.0 kHz 柔和边棱气声，>4.2 kHz 陡降
        ReferenceSpec {
            name: "xiao_bamboo",
            midi_notes: [60, 64, 67], // C4, E4, G4
            mel_attack: build_acoustic_mel(
                &[
                    (460.0, 0.65, 11.5),
                    (1180.0, 0.65, 5.5),
                    (2100.0, 0.70, 2.5),
                ],
                175.0,
                3800.0,
                20.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (460.0, 0.60, 12.5),
                    (1160.0, 0.60, 5.0),
                    (1950.0, 0.70, 1.5),
                ],
                175.0,
                3500.0,
                22.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[
                    (450.0, 0.60, 12.5),
                    (1140.0, 0.60, 4.5),
                    (1850.0, 0.70, 1.0),
                ],
                175.0,
                3200.0,
                23.0,
            ),
        },
        // 陶埙：亥姆霍兹闭口陶腔，纯润基频 + 430 Hz 陶腹峰，高频陡降
        ReferenceSpec {
            name: "taoxun_vessel",
            midi_notes: [60, 62, 67], // C4, D4, G4
            mel_attack: build_acoustic_mel(
                &[(430.0, 0.60, 13.5), (900.0, 0.65, 3.5), (1650.0, 0.75, 0.5)],
                180.0,
                2800.0,
                24.0,
            ),
            mel_body: build_acoustic_mel(
                &[(430.0, 0.58, 14.0), (880.0, 0.62, 3.0)],
                180.0,
                2600.0,
                26.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(420.0, 0.58, 14.0), (860.0, 0.62, 2.5)],
                180.0,
                2400.0,
                27.0,
            ),
        },
        // 古琴（参考自得琴社）：深沉温润古木槽腹 195/520/1380 Hz，衰减自然柔和
        ReferenceSpec {
            name: "guqin_silk",
            midi_notes: [43, 50, 57], // G2, D3, A3
            mel_attack: build_acoustic_mel(
                &[(195.0, 0.62, 12.0), (520.0, 0.58, 8.5), (1380.0, 0.62, 4.5)],
                80.0,
                4200.0,
                16.0,
            ),
            mel_body: build_acoustic_mel(
                &[(195.0, 0.58, 13.0), (510.0, 0.58, 8.0), (1300.0, 0.65, 2.5)],
                80.0,
                3600.0,
                18.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(190.0, 0.58, 13.5), (490.0, 0.60, 7.0)],
                80.0,
                3000.0,
                20.0,
            ),
        },
        // 琵琶（参考自得琴社《虚籁》）：清脆指甲靠码弹拨 + 360/1280/2850 Hz 梨木明朗共鸣
        ReferenceSpec {
            name: "pipa_lute",
            midi_notes: [57, 62, 69], // A3, D4, A4
            mel_attack: build_acoustic_mel(
                &[
                    (360.0, 0.58, 8.0),
                    (1280.0, 0.52, 10.5),
                    (2850.0, 0.55, 8.5),
                    (4600.0, 0.65, 3.5),
                ],
                160.0,
                6800.0,
                12.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (360.0, 0.58, 9.0),
                    (1260.0, 0.55, 10.0),
                    (2700.0, 0.58, 6.5),
                ],
                160.0,
                5600.0,
                14.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(350.0, 0.60, 9.5), (1220.0, 0.58, 8.5), (2500.0, 0.62, 4.0)],
                160.0,
                4600.0,
                16.0,
            ),
        },
        // 唢呐（参考《百鸟朝凤》）：高亢双簧铜碗 940/2150/3650 Hz 穿透鼻音共振峰
        ReferenceSpec {
            name: "suona_shawm",
            midi_notes: [67, 74, 79], // G4, D5, G5
            mel_attack: build_acoustic_mel(
                &[
                    (940.0, 0.52, 11.5),
                    (2150.0, 0.48, 12.0),
                    (3650.0, 0.52, 8.5),
                ],
                320.0,
                6600.0,
                12.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (940.0, 0.50, 12.0),
                    (2150.0, 0.48, 12.5),
                    (3600.0, 0.52, 8.0),
                ],
                320.0,
                6400.0,
                12.5,
            ),
            mel_sustain: build_acoustic_mel(
                &[
                    (920.0, 0.52, 11.5),
                    (2100.0, 0.50, 11.5),
                    (3500.0, 0.55, 7.0),
                ],
                320.0,
                6000.0,
                13.5,
            ),
        },
        // 中阮（参考自得琴社《游泰山》）：丰润圆满木腔 245/720/1850 Hz
        ReferenceSpec {
            name: "zhongruan_lute",
            midi_notes: [50, 55, 62], // D3, G3, D4
            mel_attack: build_acoustic_mel(
                &[(245.0, 0.58, 11.5), (720.0, 0.55, 9.0), (1850.0, 0.60, 5.0)],
                100.0,
                4800.0,
                15.0,
            ),
            mel_body: build_acoustic_mel(
                &[(245.0, 0.56, 12.5), (710.0, 0.56, 8.5), (1780.0, 0.62, 3.5)],
                100.0,
                4200.0,
                16.5,
            ),
            mel_sustain: build_acoustic_mel(
                &[(240.0, 0.58, 12.5), (690.0, 0.58, 7.5), (1650.0, 0.65, 2.0)],
                100.0,
                3600.0,
                18.0,
            ),
        },
        // 三弦：干脆蟒皮鼓箱 540/1420/2850 Hz 弹性震音与鼻腔颗粒感
        ReferenceSpec {
            name: "sanxian_lute",
            midi_notes: [50, 57, 62], // D3, A3, D4
            mel_attack: build_acoustic_mel(
                &[
                    (540.0, 0.55, 10.5),
                    (1420.0, 0.50, 11.0),
                    (2850.0, 0.55, 6.5),
                ],
                130.0,
                5800.0,
                13.5,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (540.0, 0.54, 11.0),
                    (1400.0, 0.52, 10.5),
                    (2750.0, 0.58, 5.0),
                ],
                130.0,
                5200.0,
                15.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[
                    (520.0, 0.56, 10.5),
                    (1360.0, 0.55, 9.0),
                    (2600.0, 0.60, 3.5),
                ],
                130.0,
                4400.0,
                16.5,
            ),
        },
        // 苗族大筒箫：粗径巨竹筒深沉低中频 270/840 Hz + 浓郁山野气声湍流
        ReferenceSpec {
            name: "miao_datongxiao",
            midi_notes: [55, 60, 62], // G3, C4, D4
            mel_attack: build_acoustic_mel(
                &[(270.0, 0.62, 12.0), (840.0, 0.60, 7.0), (1650.0, 0.68, 3.0)],
                120.0,
                3800.0,
                17.5,
            ),
            mel_body: build_acoustic_mel(
                &[(270.0, 0.58, 13.0), (820.0, 0.58, 6.5), (1580.0, 0.68, 2.0)],
                120.0,
                3500.0,
                19.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(265.0, 0.58, 13.0), (800.0, 0.60, 6.0), (1500.0, 0.70, 1.5)],
                120.0,
                3200.0,
                20.0,
            ),
        },
        // 芦笙：苗族清亮自由簧 + 五度/八度协鸣管 620/1580/3100 Hz
        ReferenceSpec {
            name: "lusheng_reedpipe",
            midi_notes: [62, 67, 69], // D4, G4, A4
            mel_attack: build_acoustic_mel(
                &[
                    (620.0, 0.55, 10.0),
                    (1580.0, 0.52, 9.5),
                    (3100.0, 0.55, 5.5),
                ],
                200.0,
                5800.0,
                14.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (620.0, 0.54, 10.5),
                    (1560.0, 0.52, 9.5),
                    (3050.0, 0.56, 5.0),
                ],
                200.0,
                5600.0,
                14.5,
            ),
            mel_sustain: build_acoustic_mel(
                &[
                    (610.0, 0.55, 10.5),
                    (1540.0, 0.54, 9.0),
                    (2950.0, 0.58, 4.5),
                ],
                200.0,
                5200.0,
                15.0,
            ),
        },
        // 葫芦丝：云南甜美温润奇次自由簧 540/1180 Hz，高频丝滑滚降
        ReferenceSpec {
            name: "hulusi_gourd",
            midi_notes: [62, 67, 69], // D4, G4, A4
            mel_attack: build_acoustic_mel(
                &[
                    (540.0, 0.58, 12.5),
                    (1180.0, 0.58, 7.5),
                    (2200.0, 0.65, 1.5),
                ],
                200.0,
                3800.0,
                19.5,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (540.0, 0.56, 13.0),
                    (1160.0, 0.56, 7.0),
                    (2100.0, 0.65, 1.0),
                ],
                200.0,
                3600.0,
                21.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(535.0, 0.56, 13.0), (1140.0, 0.58, 6.5)],
                200.0,
                3400.0,
                22.0,
            ),
        },
        // 巴乌（参考哏德全独奏）：比葫芦丝更深沉醇厚木质自由簧 380/960 Hz
        ReferenceSpec {
            name: "bawu_reedpipe",
            midi_notes: [55, 60, 62], // G3, C4, D4
            mel_attack: build_acoustic_mel(
                &[(380.0, 0.58, 13.0), (960.0, 0.58, 7.0), (1950.0, 0.65, 1.0)],
                150.0,
                3500.0,
                20.0,
            ),
            mel_body: build_acoustic_mel(
                &[(380.0, 0.56, 13.5), (940.0, 0.56, 6.5)],
                150.0,
                3300.0,
                21.5,
            ),
            mel_sustain: build_acoustic_mel(
                &[(375.0, 0.56, 13.5), (920.0, 0.58, 6.0)],
                150.0,
                3100.0,
                22.5,
            ),
        },
        // 编钟（参考曾侯乙编钟）：庄严青铜非谐振泛音 320/1180/2950 Hz
        ReferenceSpec {
            name: "bianzhong_bell",
            midi_notes: [55, 60, 64], // G3, C4, E4
            mel_attack: build_acoustic_mel(
                &[
                    (320.0, 0.58, 10.5),
                    (1180.0, 0.55, 9.5),
                    (2950.0, 0.58, 7.0),
                ],
                100.0,
                6800.0,
                13.0,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (320.0, 0.56, 11.5),
                    (1150.0, 0.56, 8.5),
                    (2800.0, 0.60, 5.0),
                ],
                100.0,
                5600.0,
                15.0,
            ),
            mel_sustain: build_acoustic_mel(
                &[(315.0, 0.56, 12.5), (1120.0, 0.58, 6.5)],
                100.0,
                4200.0,
                17.5,
            ),
        },
        // 编磬（参考石磬独奏）：澄澈晶莹石质基频 + 高 Q 清越泛音 520/1650/3800 Hz
        ReferenceSpec {
            name: "bianqing_chime",
            midi_notes: [67, 72, 76], // G4, C5, E5
            mel_attack: build_acoustic_mel(
                &[
                    (520.0, 0.58, 10.0),
                    (1650.0, 0.55, 9.5),
                    (3800.0, 0.58, 7.5),
                ],
                220.0,
                7800.0,
                13.5,
            ),
            mel_body: build_acoustic_mel(
                &[
                    (520.0, 0.56, 11.0),
                    (1620.0, 0.56, 8.5),
                    (3650.0, 0.60, 5.5),
                ],
                220.0,
                6600.0,
                15.5,
            ),
            mel_sustain: build_acoustic_mel(
                &[(520.0, 0.56, 12.0), (1580.0, 0.58, 6.5)],
                220.0,
                5200.0,
                18.0,
            ),
        },
        // 古筝（参考自得琴社古筝篇）：桐木共鸣箱 260/820/2350 Hz + 明亮义甲起音 + 温润歌唱余韵
        ReferenceSpec {
            name: "guzheng_silk",
            midi_notes: [57, 62, 69], // A3, D4, A4
            mel_attack: build_acoustic_mel(
                &[(260.0, 0.58, 10.5), (820.0, 0.56, 9.5), (2350.0, 0.58, 7.5)],
                95.0,
                6400.0,
                13.5,
            ),
            mel_body: build_acoustic_mel(
                &[(260.0, 0.56, 11.5), (800.0, 0.56, 8.5), (2200.0, 0.60, 5.5)],
                95.0,
                5200.0,
                15.5,
            ),
            mel_sustain: build_acoustic_mel(
                &[(255.0, 0.56, 12.5), (780.0, 0.58, 6.5)],
                95.0,
                3900.0,
                18.0,
            ),
        },
    ];

    for t in &mut targets {
        if let Some(wav_path) = ref_wavs.get(t.name)
            && let Some(pcm) = load_wav_mono(Path::new(wav_path))
            && pcm.len() > N_FFT * 2
        {
            let a = (pcm.len() / 10).min(pcm.len() - N_FFT);
            let b = (pcm.len() * 4 / 10).min(pcm.len() - N_FFT);
            let c = (pcm.len() * 7 / 10).min(pcm.len() - N_FFT);
            t.mel_attack = bank.log_mel_frame(&pcm, a);
            t.mel_body = bank.log_mel_frame(&pcm, b);
            t.mel_sustain = bank.log_mel_frame(&pcm, c);
            eprintln!("[ref-wav] loaded {} from {}", t.name, wav_path);
        }
    }

    let seeds = [
        default_erhu_law(),
        default_morin_khuur_law(),
        default_dizi_law(),
        default_xiao_law(),
        default_taoxun_law(),
        default_guqin_law(),
        default_pipa_law(),
        default_suona_law(),
        default_zhongruan_law(),
        default_sanxian_law(),
        default_miao_datongxiao_law(),
        default_lusheng_law(),
        default_hulusi_law(),
        default_bawu_law(),
        default_bianzhong_law(),
        default_bianqing_law(),
        default_guzheng_law(),
    ];

    let mut rng = Rng(0x2026_1230_F01C_CAFE);
    for (idx, target) in targets.iter().enumerate() {
        if let Some(ref only) = only_filter
            && !only.iter().any(|n| n == target.name)
        {
            continue;
        }
        let mut best = seeds[idx];
        let (init_score, init_mfcc) = evaluate(&bank, &best, target);
        let mut best_score = init_score;
        let mut best_mfcc = init_mfcc;

        for round in 0..10 {
            let temp = 1.0 * 0.78_f32.powi(round);
            let mut round_best = best;
            let mut round_score = best_score;
            let mut round_mfcc = best_mfcc;
            for _ in 0..24 {
                let cand = mutate(&best, target.name, &mut rng, temp);
                let (sc, mf) = evaluate(&bank, &cand, target);
                if sc > round_score {
                    round_score = sc;
                    round_mfcc = mf;
                    round_best = cand;
                }
            }
            best = round_best;
            best_score = round_score;
            best_mfcc = round_mfcc;
        }
        let code = best.encode_string();
        println!(
            "{:14} | Score {:5.1} -> {:5.1} | MFCC {:5.2} -> {:5.2} | {}",
            target.name,
            init_score.max(0.0),
            best_score.max(0.0),
            init_mfcc,
            best_mfcc,
            code
        );
    }
}
