//! 12 件新增民族乐器 72 字节参数律独奏试听演示渲染器：
//! 陶埙、古琴、琵琶、唢呐、中阮、三弦、苗族大筒箫、芦笙、葫芦丝、巴乌、编钟、编磬。

use std::fs::File;
use std::io::Write;
use std::path::Path;

use yeban_dsp::folk_law::{FolkKind, FolkTimbreLaw, FolkVoice, lookup_folk_law};

const SR: f32 = 48_000.0;

#[derive(Clone, Copy)]
struct NoteStep {
    midi: u8,
    vel: u8,
    dur_s: f32,
    legato: bool,
    hold_ratio: f32,
}

fn render_phrase(law: &FolkTimbreLaw, notes: &[NoteStep], tail_s: f32) -> Vec<(f32, f32)> {
    let polyphonic = matches!(law.kind, FolkKind::Plucked | FolkKind::Metallophone);
    let mut out = Vec::new();
    if !polyphonic {
        let mut voice = FolkVoice::new();
        for (idx, step) in notes.iter().enumerate() {
            let total_n = (step.dur_s * SR) as usize;
            let hold_n = ((total_n as f32) * step.hold_ratio).clamp(64.0, total_n as f32) as usize;
            voice.note_on(SR, law, step.midi, step.vel, step.legato && idx > 0);
            for i in 0..total_n {
                if i == hold_n && !step.legato {
                    voice.note_off();
                }
                out.push(voice.process_stereo());
            }
        }
        voice.note_off();
        let tail_n = (tail_s * SR) as usize;
        for _ in 0..tail_n {
            out.push(voice.process_stereo());
        }
    } else {
        // 弹拨与金石乐器使用 4 声部自然余韵叠响（古筝琶音、古琴散音、编钟/编磬自然交融，连奏滑音仍复用当前声部）
        let mut voices = [
            FolkVoice::new(),
            FolkVoice::new(),
            FolkVoice::new(),
            FolkVoice::new(),
        ];
        let mut cur_v = 0usize;
        for (idx, step) in notes.iter().enumerate() {
            let total_n = (step.dur_s * SR) as usize;
            if idx > 0 && !step.legato {
                cur_v = (cur_v + 1) % voices.len();
            }
            voices[cur_v].note_on(SR, law, step.midi, step.vel, step.legato && idx > 0);
            for _ in 0..total_n {
                let mut l = 0.0_f32;
                let mut r = 0.0_f32;
                for v in &mut voices {
                    let (vl, vr) = v.process_stereo();
                    l += vl;
                    r += vr;
                }
                out.push((l * 0.72, r * 0.72));
            }
        }
        for v in &mut voices {
            v.note_off();
        }
        let tail_n = ((tail_s + 0.35) * SR) as usize;
        for _ in 0..tail_n {
            let mut l = 0.0_f32;
            let mut r = 0.0_f32;
            for v in &mut voices {
                let (vl, vr) = v.process_stereo();
                l += vl;
                r += vr;
            }
            out.push((l * 0.72, r * 0.72));
        }
    }
    normalize_rms(&mut out, 0.145);
    out
}

fn normalize_rms(buf: &mut [(f32, f32)], target_rms: f32) {
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    for &(l, r) in buf.iter() {
        sum_sq += f64::from(l * l + r * r) * 0.5;
        peak = peak.max(l.abs().max(r.abs()));
    }
    let rms = (sum_sq / buf.len().max(1) as f64).sqrt() as f32;
    if rms > 1e-6 {
        let gain = (target_rms / rms).min(0.86 / peak.max(1e-6));
        for (l, r) in buf.iter_mut() {
            *l = (*l * gain).clamp(-0.96, 0.96);
            *r = (*r * gain).clamp(-0.96, 0.96);
        }
    }
}

fn append_silence(dst: &mut Vec<(f32, f32)>, secs: f32) {
    let n = (secs * SR) as usize;
    dst.resize(dst.len() + n, (0.0, 0.0));
}

fn write_wav_stereo_16(path: &Path, samples: &[(f32, f32)]) {
    let num_samples = samples.len() as u32;
    let data_bytes = num_samples * 4;
    let mut f = File::create(path).expect("create wav");
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    f.write_all(b"WAVE").unwrap();
    f.write_all(b"fmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&(SR as u32).to_le_bytes()).unwrap();
    f.write_all(&((SR as u32) * 4).to_le_bytes()).unwrap();
    f.write_all(&4u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &(l, r) in samples {
        let il = (l.clamp(-1.0, 1.0) * 32767.0) as i16;
        let ir = (r.clamp(-1.0, 1.0) * 32767.0) as i16;
        f.write_all(&il.to_le_bytes()).unwrap();
        f.write_all(&ir.to_le_bytes()).unwrap();
    }
}

fn main() {
    let out_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/tmp/yeban_folk_12_instruments_showcase.wav".to_owned());

    let phrases: [(&str, &[NoteStep], f32); 15] = [
        // 1. 陶埙（楚歌苍茫意境，连奏慢吹）
        (
            "taoxun_vessel",
            &[
                NoteStep {
                    midi: 60,
                    vel: 96,
                    dur_s: 0.95,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 62,
                    vel: 100,
                    dur_s: 0.70,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 67,
                    vel: 106,
                    dur_s: 1.05,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 64,
                    vel: 98,
                    dur_s: 0.65,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 60,
                    vel: 90,
                    dur_s: 1.15,
                    legato: true,
                    hold_ratio: 0.85,
                },
            ],
            0.45,
        ),
        // 2. 古琴（散音 + 走手滑音，古朴深沉）
        (
            "guqin_silk",
            &[
                NoteStep {
                    midi: 43,
                    vel: 104,
                    dur_s: 1.05,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 50,
                    vel: 108,
                    dur_s: 0.80,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 52,
                    vel: 100,
                    dur_s: 0.75,
                    legato: true,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 55,
                    vel: 106,
                    dur_s: 0.90,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 50,
                    vel: 96,
                    dur_s: 1.10,
                    legato: false,
                    hold_ratio: 0.92,
                },
            ],
            0.55,
        ),
        // 3. 琵琶（颗粒感弹挑 + 推音）
        (
            "pipa_lute",
            &[
                NoteStep {
                    midi: 62,
                    vel: 114,
                    dur_s: 0.34,
                    legato: false,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 64,
                    vel: 108,
                    dur_s: 0.30,
                    legato: false,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 67,
                    vel: 116,
                    dur_s: 0.38,
                    legato: false,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 69,
                    vel: 118,
                    dur_s: 0.52,
                    legato: false,
                    hold_ratio: 0.88,
                },
                NoteStep {
                    midi: 74,
                    vel: 116,
                    dur_s: 0.42,
                    legato: false,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 72,
                    vel: 110,
                    dur_s: 0.34,
                    legato: false,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 69,
                    vel: 114,
                    dur_s: 0.55,
                    legato: false,
                    hold_ratio: 0.88,
                },
                NoteStep {
                    midi: 62,
                    vel: 110,
                    dur_s: 0.95,
                    legato: false,
                    hold_ratio: 0.90,
                },
            ],
            0.40,
        ),
        // 4. 唢呐（高亢欢快戏曲滑音）
        (
            "suona_shawm",
            &[
                NoteStep {
                    midi: 67,
                    vel: 112,
                    dur_s: 0.45,
                    legato: false,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 74,
                    vel: 118,
                    dur_s: 0.65,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 76,
                    vel: 114,
                    dur_s: 0.38,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 79,
                    vel: 120,
                    dur_s: 0.85,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 76,
                    vel: 110,
                    dur_s: 0.42,
                    legato: true,
                    hold_ratio: 0.88,
                },
                NoteStep {
                    midi: 74,
                    vel: 112,
                    dur_s: 1.00,
                    legato: true,
                    hold_ratio: 0.85,
                },
            ],
            0.35,
        ),
        // 5. 中阮（温润圆满叙事独奏）
        (
            "zhongruan_lute",
            &[
                NoteStep {
                    midi: 50,
                    vel: 108,
                    dur_s: 0.55,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 55,
                    vel: 106,
                    dur_s: 0.52,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 57,
                    vel: 110,
                    dur_s: 0.58,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 62,
                    vel: 114,
                    dur_s: 0.85,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 59,
                    vel: 106,
                    dur_s: 0.50,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 55,
                    vel: 104,
                    dur_s: 1.00,
                    legato: false,
                    hold_ratio: 0.92,
                },
            ],
            0.45,
        ),
        // 6. 三弦（干脆弹性蟒皮韵味 + 无品滑音）
        (
            "sanxian_lute",
            &[
                NoteStep {
                    midi: 50,
                    vel: 114,
                    dur_s: 0.36,
                    legato: false,
                    hold_ratio: 0.82,
                },
                NoteStep {
                    midi: 57,
                    vel: 116,
                    dur_s: 0.36,
                    legato: false,
                    hold_ratio: 0.82,
                },
                NoteStep {
                    midi: 60,
                    vel: 112,
                    dur_s: 0.42,
                    legato: true,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 62,
                    vel: 118,
                    dur_s: 0.50,
                    legato: false,
                    hold_ratio: 0.85,
                },
                NoteStep {
                    midi: 57,
                    vel: 110,
                    dur_s: 0.38,
                    legato: false,
                    hold_ratio: 0.82,
                },
                NoteStep {
                    midi: 55,
                    vel: 108,
                    dur_s: 0.38,
                    legato: false,
                    hold_ratio: 0.82,
                },
                NoteStep {
                    midi: 50,
                    vel: 114,
                    dur_s: 0.95,
                    legato: false,
                    hold_ratio: 0.88,
                },
            ],
            0.35,
        ),
        // 7. 苗族大筒箫（深沉低音竹筒与浓郁气声）
        (
            "miao_datongxiao",
            &[
                NoteStep {
                    midi: 55,
                    vel: 102,
                    dur_s: 0.95,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 57,
                    vel: 104,
                    dur_s: 0.65,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 60,
                    vel: 108,
                    dur_s: 0.95,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 62,
                    vel: 106,
                    dur_s: 0.65,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 55,
                    vel: 96,
                    dur_s: 1.15,
                    legato: true,
                    hold_ratio: 0.85,
                },
            ],
            0.45,
        ),
        // 8. 芦笙（苗族欢快和声竹管簧音）
        (
            "lusheng_reedpipe",
            &[
                NoteStep {
                    midi: 62,
                    vel: 112,
                    dur_s: 0.36,
                    legato: false,
                    hold_ratio: 0.84,
                },
                NoteStep {
                    midi: 67,
                    vel: 114,
                    dur_s: 0.36,
                    legato: false,
                    hold_ratio: 0.84,
                },
                NoteStep {
                    midi: 69,
                    vel: 116,
                    dur_s: 0.50,
                    legato: false,
                    hold_ratio: 0.86,
                },
                NoteStep {
                    midi: 74,
                    vel: 116,
                    dur_s: 0.42,
                    legato: false,
                    hold_ratio: 0.84,
                },
                NoteStep {
                    midi: 69,
                    vel: 112,
                    dur_s: 0.36,
                    legato: false,
                    hold_ratio: 0.84,
                },
                NoteStep {
                    midi: 67,
                    vel: 110,
                    dur_s: 0.42,
                    legato: false,
                    hold_ratio: 0.84,
                },
                NoteStep {
                    midi: 62,
                    vel: 112,
                    dur_s: 0.95,
                    legato: false,
                    hold_ratio: 0.88,
                },
            ],
            0.35,
        ),
        // 9. 葫芦丝（云南月光下的凤尾竹风格）
        (
            "hulusi_gourd",
            &[
                NoteStep {
                    midi: 62,
                    vel: 102,
                    dur_s: 0.72,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 64,
                    vel: 104,
                    dur_s: 0.48,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 67,
                    vel: 108,
                    dur_s: 0.90,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 69,
                    vel: 106,
                    dur_s: 0.62,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 67,
                    vel: 102,
                    dur_s: 0.52,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 62,
                    vel: 96,
                    dur_s: 1.05,
                    legato: true,
                    hold_ratio: 0.86,
                },
            ],
            0.40,
        ),
        // 10. 巴乌（深沉醇厚抒情独奏）
        (
            "bawu_reedpipe",
            &[
                NoteStep {
                    midi: 55,
                    vel: 104,
                    dur_s: 0.78,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 57,
                    vel: 106,
                    dur_s: 0.52,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 60,
                    vel: 110,
                    dur_s: 0.92,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 62,
                    vel: 108,
                    dur_s: 0.62,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 57,
                    vel: 102,
                    dur_s: 0.52,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 55,
                    vel: 96,
                    dur_s: 1.05,
                    legato: true,
                    hold_ratio: 0.86,
                },
            ],
            0.40,
        ),
        // 11. 编钟（庄严青铜礼乐五声）
        (
            "bianzhong_bell",
            &[
                NoteStep {
                    midi: 55,
                    vel: 114,
                    dur_s: 0.90,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 60,
                    vel: 116,
                    dur_s: 0.90,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 64,
                    vel: 114,
                    dur_s: 0.90,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 67,
                    vel: 118,
                    dur_s: 1.35,
                    legato: false,
                    hold_ratio: 0.95,
                },
            ],
            0.80,
        ),
        // 12. 编磬（澄澈清越玉石雅乐）
        (
            "bianqing_chime",
            &[
                NoteStep {
                    midi: 67,
                    vel: 110,
                    dur_s: 0.78,
                    legato: false,
                    hold_ratio: 0.94,
                },
                NoteStep {
                    midi: 72,
                    vel: 114,
                    dur_s: 0.78,
                    legato: false,
                    hold_ratio: 0.94,
                },
                NoteStep {
                    midi: 74,
                    vel: 112,
                    dur_s: 0.78,
                    legato: false,
                    hold_ratio: 0.94,
                },
                NoteStep {
                    midi: 76,
                    vel: 116,
                    dur_s: 1.25,
                    legato: false,
                    hold_ratio: 0.94,
                },
            ],
            0.70,
        ),
        // 13. 中国竹笛（自得琴社升级版：清亮空气感与丝滑笛膜辉光）
        (
            "dizi_qudi",
            &[
                NoteStep {
                    midi: 74,
                    vel: 96,
                    dur_s: 0.42,
                    legato: false,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 76,
                    vel: 102,
                    dur_s: 0.36,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 79,
                    vel: 110,
                    dur_s: 0.62,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 81,
                    vel: 114,
                    dur_s: 0.48,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 79,
                    vel: 104,
                    dur_s: 0.42,
                    legato: true,
                    hold_ratio: 0.90,
                },
                NoteStep {
                    midi: 74,
                    vel: 98,
                    dur_s: 0.95,
                    legato: true,
                    hold_ratio: 0.88,
                },
            ],
            0.45,
        ),
        // 14. 洞箫（自得琴社《良宵引》升级版：温润竹腔与细腻边棱气晕）
        (
            "xiao_bamboo",
            &[
                NoteStep {
                    midi: 62,
                    vel: 88,
                    dur_s: 0.72,
                    legato: false,
                    hold_ratio: 0.94,
                },
                NoteStep {
                    midi: 64,
                    vel: 94,
                    dur_s: 0.54,
                    legato: true,
                    hold_ratio: 0.94,
                },
                NoteStep {
                    midi: 67,
                    vel: 100,
                    dur_s: 0.85,
                    legato: true,
                    hold_ratio: 0.94,
                },
                NoteStep {
                    midi: 69,
                    vel: 102,
                    dur_s: 0.64,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 64,
                    vel: 92,
                    dur_s: 0.58,
                    legato: true,
                    hold_ratio: 0.92,
                },
                NoteStep {
                    midi: 62,
                    vel: 86,
                    dur_s: 1.10,
                    legato: true,
                    hold_ratio: 0.88,
                },
            ],
            0.55,
        ),
        // 15. 古筝（自得琴社升级版：清亮义甲拨弦 + 桐木共鸣箱 + 按音颤音）
        (
            "guzheng_silk",
            &[
                NoteStep {
                    midi: 57,
                    vel: 102,
                    dur_s: 0.22,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 60,
                    vel: 104,
                    dur_s: 0.22,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 62,
                    vel: 108,
                    dur_s: 0.24,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 64,
                    vel: 110,
                    dur_s: 0.26,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 67,
                    vel: 114,
                    dur_s: 0.52,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 69,
                    vel: 116,
                    dur_s: 0.82,
                    legato: false,
                    hold_ratio: 0.95,
                },
                NoteStep {
                    midi: 62,
                    vel: 106,
                    dur_s: 1.15,
                    legato: false,
                    hold_ratio: 0.95,
                },
            ],
            0.75,
        ),
    ];

    let mut mix: Vec<(f32, f32)> = Vec::new();
    let mut timecodes = Vec::new();
    for (name, notes, tail_s) in phrases {
        let start_s = mix.len() as f32 / SR;
        timecodes.push(format!("{name}={start_s:.2}s"));
        let law = lookup_folk_law(name).expect("folk preset");
        let seg = render_phrase(&law, notes, tail_s);
        mix.extend_from_slice(&seg);
        append_silence(&mut mix, 0.35);
    }

    write_wav_stereo_16(Path::new(&out_path), &mix);
    let dur_s = mix.len() as f32 / SR;
    let peak = mix
        .iter()
        .fold(0.0_f32, |m, &(l, r)| m.max(l.abs().max(r.abs())));
    let rms = (mix
        .iter()
        .map(|&(l, r)| f64::from(l * l + r * r) * 0.5)
        .sum::<f64>()
        / mix.len().max(1) as f64)
        .sqrt() as f32;
    println!(
        "Rendered {out_path} ({dur_s:.2}s) | Peak {:.1} dBFS | RMS {:.1} dBFS",
        20.0 * peak.max(1e-6).log10(),
        20.0 * rms.max(1e-6).log10()
    );
    println!("Timecodes: {}", timecodes.join(" | "));
}
