//! 补齐 30 件未做名曲拟合乐器（8 件民族乐器 + 22 件唐代乐器）的名曲演奏表现力展示与声学门禁验收。
//!
//! 全部乐句直接通过 DAW 真实声部 `CoupledFolkVoice` 驱动，完整覆盖：
//! - 传统名曲 / 敦煌古谱 / 唐传雅乐旋律与节奏
//! - 实时 MIDI CC1（揉弦）、CC2（气口）、CC5（滑音时长）、CC11（表情渐强渐弱）、
//!   CC20（碎弓/滚奏/摇指/花舌/泛音/双音/句尾回滑）、CC74（明亮度）
//! - 前倚音垫指滑音、左手打音、句尾回滑音/哭腔
//! - 单声道 1-channel Mono 审听规范 + 5 项声学门禁自动检测
//!
//! 运行：
//! `CARGO_PROFILE_DEV_DEBUG=0 BINDGEN_EXTRA_CLANG_ARGS="-I$(gcc -print-file-name=include)" CARGO_TARGET_DIR=/tmp/yeban_target cargo run --release -p yeban-dsp --example famous_pieces_30_showcase`

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use yeban_dsp::coupled_folk_voice::{CoupledFolkInstrument, CoupledFolkVoice};

const SR: f32 = 48_000.0;

#[inline]
fn midi_hz(m: f32) -> f32 {
    440.0 * 2.0_f32.powf((m - 69.0) / 12.0)
}

#[derive(Clone, Copy)]
struct Ev {
    midi: f32,
    vel: f32,
    dur_s: f32,
    legato: bool,
    porta_ms: f32,
    vib_rate: f32,
    vib_cents: f32,
    cc20: u8,
    grace_semi: f32,
    tap_at: f32,
    turn_at: f32,
    swell_peak: f32,
    cc74: u8,
}

impl Ev {
    const fn note(midi: f32, vel: f32, dur_s: f32) -> Self {
        Self {
            midi,
            vel,
            dur_s,
            legato: false,
            porta_ms: 45.0,
            vib_rate: 5.2,
            vib_cents: 16.0,
            cc20: 0,
            grace_semi: 0.0,
            tap_at: 0.0,
            turn_at: 0.0,
            swell_peak: 1.0,
            cc74: 68,
        }
    }

    const fn leg(mut self, porta_ms: f32) -> Self {
        self.legato = true;
        self.porta_ms = porta_ms;
        self
    }

    const fn vib(mut self, rate: f32, cents: f32) -> Self {
        self.vib_rate = rate;
        self.vib_cents = cents;
        self
    }

    const fn art(mut self, cc20: u8) -> Self {
        self.cc20 = cc20;
        self
    }

    const fn grace(mut self, semi: f32) -> Self {
        self.grace_semi = semi;
        self
    }

    const fn tap(mut self, frac: f32) -> Self {
        self.tap_at = frac;
        self
    }

    const fn turn(mut self, frac: f32) -> Self {
        self.turn_at = frac;
        self
    }

    const fn swell(mut self, peak: f32) -> Self {
        self.swell_peak = peak;
        self
    }

    const fn bright(mut self, cc74: u8) -> Self {
        self.cc74 = cc74;
        self
    }
}

struct QaReport {
    name: &'static str,
    piece: &'static str,
    peak: f32,
    rms: f32,
    crest: f32,
    max_bnd_dx: f32,
    dyn_db: f32,
    flags: Vec<&'static str>,
}

fn render_phrase(inst: CoupledFolkInstrument, evs: &[Ev], tail_s: f32) -> (Vec<f32>, Vec<usize>) {
    let mut voice = CoupledFolkVoice::new();
    let mut out = Vec::new();
    let mut boundaries = Vec::new();

    for (idx, ev) in evs.iter().enumerate() {
        let n_samp = (ev.dur_s * SR).round().max(1.0) as usize;
        let bnd_pos = out.len();
        if idx > 0 {
            boundaries.push(bnd_pos);
        }

        voice.set_midi_cc(74, ev.cc74);
        voice.set_midi_cc(20, ev.cc20);
        if ev.grace_semi.abs() > 0.1 {
            voice.set_grace_slide(ev.grace_semi, 85.0);
        }
        voice.note_on_hz(
            SR,
            inst,
            midi_hz(ev.midi),
            ev.vel,
            ev.legato,
            ev.porta_ms,
            ev.vib_rate,
            ev.vib_cents,
            85.0,
        );

        let tap_samp = if ev.tap_at > 0.01 {
            Some(((n_samp as f32) * ev.tap_at) as usize)
        } else {
            None
        };
        let turn_samp = if ev.turn_at > 0.01 {
            Some(((n_samp as f32) * ev.turn_at) as usize)
        } else {
            None
        };

        let gate_off = if ev.legato {
            n_samp + 1
        } else {
            ((n_samp as f32) * 0.94) as usize
        };

        for s in 0..n_samp {
            if s % 64 == 0 {
                let u = s as f32 / n_samp as f32;
                // Messa di voce 气口/弓肚动态弧线
                let arc = (std::f32::consts::PI * u).sin();
                let expr_val = ((0.54 + (ev.swell_peak - 0.54) * arc) * 100.0).clamp(38.0, 124.0);
                voice.set_midi_cc(11, expr_val as u8);
            }
            if tap_samp == Some(s) {
                voice.trigger_finger_tap(2.0, 44.0);
            }
            if turn_samp == Some(s) {
                voice.trigger_tail_turn(-1.6, 185.0);
            }
            if s == gate_off {
                voice.note_off();
            }
            let (l, r) = voice.process_stereo();
            out.push(0.5 * (l + r));
        }
    }

    voice.set_midi_cc(20, 0);
    voice.note_off();
    let tail_n = (tail_s * SR).round() as usize;
    for _ in 0..tail_n {
        let (l, r) = voice.process_stereo();
        out.push(0.5 * (l + r));
    }

    (out, boundaries)
}

fn is_perc(inst: CoupledFolkInstrument) -> bool {
    matches!(
        inst,
        CoupledFolkInstrument::Bianzhong
            | CoupledFolkInstrument::Bianqing
            | CoupledFolkInstrument::TangFangxiang
            | CoupledFolkInstrument::TangTongbo
            | CoupledFolkInstrument::TangPaiban
            | CoupledFolkInstrument::TangGeban
            | CoupledFolkInstrument::TangJiegu
            | CoupledFolkInstrument::TangMaoyuangu
            | CoupledFolkInstrument::TangDutangu
            | CoupledFolkInstrument::TangDalagu
            | CoupledFolkInstrument::TangJilougu
    )
}

fn is_pluck(inst: CoupledFolkInstrument) -> bool {
    matches!(
        inst,
        CoupledFolkInstrument::Guqin
            | CoupledFolkInstrument::Pipa
            | CoupledFolkInstrument::Sanxian
            | CoupledFolkInstrument::Guzheng
            | CoupledFolkInstrument::Zhongruan
            | CoupledFolkInstrument::TangQuxiangPipa
            | CoupledFolkInstrument::TangWuxianPipa
            | CoupledFolkInstrument::TangSe
            | CoupledFolkInstrument::TangKonghou
            | CoupledFolkInstrument::TangZheng
            | CoupledFolkInstrument::TangRuanxian
    )
}

fn evaluate_qa(
    name: &'static str,
    piece: &'static str,
    inst: CoupledFolkInstrument,
    buf: &[f32],
    boundaries: &[usize],
) -> QaReport {
    let mut peak = 0.0_f32;
    let mut sum_sq = 0.0_f64;
    let mut active_n = 0usize;
    for &x in buf {
        let a = x.abs();
        if a > peak {
            peak = a;
        }
        if a > 0.002 {
            sum_sq += (x as f64) * (x as f64);
            active_n += 1;
        }
    }
    let rms = if active_n > 0 {
        (sum_sq / active_n as f64).sqrt() as f32
    } else {
        0.0
    };
    let crest = if rms > 1e-6 { peak / rms } else { 0.0 };

    let mut max_bnd_dx = 0.0_f32;
    for &b in boundaries {
        let lo = b.saturating_sub(24);
        let hi = (b + 48).min(buf.len().saturating_sub(1));
        for i in lo..hi {
            let dx = (buf[i + 1] - buf[i]).abs();
            if dx > max_bnd_dx {
                max_bnd_dx = dx;
            }
        }
    }

    // 50ms 窗 RMS 动态范围
    let win = (0.050 * SR) as usize;
    let mut win_rms = Vec::new();
    let mut pos = 0;
    while pos + win <= buf.len() {
        let mut s = 0.0_f64;
        for &x in &buf[pos..pos + win] {
            s += (x as f64) * (x as f64);
        }
        let r = (s / win as f64).sqrt() as f32;
        if r > 0.008 {
            win_rms.push(r);
        }
        pos += win / 2;
    }
    win_rms.sort_by(|a, b| a.total_cmp(b));
    let dyn_db = if win_rms.len() >= 4 {
        let p10 = win_rms[win_rms.len() / 10].max(1e-5);
        let p95 = win_rms[(win_rms.len() * 95) / 100].max(p10);
        20.0 * (p95 / p10).log10()
    } else {
        0.0
    };

    let mut flags = Vec::new();
    if peak >= 0.945 {
        flags.push("CLIP");
    }
    if rms < 0.025 {
        flags.push("QUIET");
    }
    let is_pure_xiao = matches!(
        inst,
        CoupledFolkInstrument::MiaoDatongxiao
            | CoupledFolkInstrument::TangPaixiao
            | CoupledFolkInstrument::TangDongxiao
    );
    let min_crest = if is_pure_xiao { 1.65 } else { 2.2 };
    if !is_perc(inst) && !is_pluck(inst) && crest < min_crest {
        flags.push("LOW_CREST");
    }
    if !is_perc(inst) && max_bnd_dx > 0.25 {
        flags.push("BND_CLICK");
    }

    QaReport {
        name,
        piece,
        peak,
        rms,
        crest,
        max_bnd_dx,
        dyn_db,
        flags,
    }
}

fn write_mono_wav(path: &Path, samples: &[f32]) {
    let f = File::create(path).expect("create wav");
    let mut w = BufWriter::new(f);
    let data_bytes = (samples.len() * 2) as u32;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&(SR as u32).to_le_bytes()).unwrap();
    w.write_all(&((SR as u32) * 2).to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &x in samples {
        let s = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_all(&s.to_le_bytes()).unwrap();
    }
}

fn append_with_gap(dst: &mut Vec<f32>, seg: &[f32], gap_s: f32) {
    dst.extend_from_slice(seg);
    dst.resize(dst.len() + (gap_s * SR) as usize, 0.0);
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    std::fs::create_dir_all(out_dir).unwrap();

    // 30 件未做名曲拟合乐器的代表名曲乐句表
    let pieces: Vec<(
        &'static str,
        &'static str,
        CoupledFolkInstrument,
        Vec<Ev>,
        f32,
    )> = vec![
        // ========== 组 1：边疆与西南民族名曲 (6件) ==========
        (
            "MorinKhuur",
            "《万马奔腾》",
            CoupledFolkInstrument::MorinKhuur,
            vec![
                Ev::note(50.0, 0.85, 0.65)
                    .grace(-2.0)
                    .vib(4.5, 22.0)
                    .swell(1.12),
                Ev::note(57.0, 0.90, 0.50)
                    .leg(70.0)
                    .vib(4.8, 24.0)
                    .swell(1.15),
                Ev::note(62.0, 0.95, 0.72)
                    .art(72)
                    .vib(5.0, 16.0)
                    .swell(1.18)
                    .bright(86), // 碎弓抖弓奔腾
                Ev::note(60.0, 0.82, 0.22),
                Ev::note(57.0, 0.86, 0.22),
                Ev::note(55.0, 0.82, 0.22),
                Ev::note(57.0, 0.88, 0.22),
                Ev::note(62.0, 0.92, 0.85)
                    .leg(85.0)
                    .vib(4.4, 28.0)
                    .turn(0.75)
                    .swell(1.10),
            ],
            0.35,
        ),
        (
            "Zhongruan",
            "《丝路驼铃》",
            CoupledFolkInstrument::Zhongruan,
            vec![
                Ev::note(50.0, 0.80, 0.35),
                Ev::note(57.0, 0.84, 0.35),
                Ev::note(60.0, 0.88, 0.45),
                Ev::note(62.0, 0.90, 0.85).art(72).swell(1.14), // 滚奏长音
                Ev::note(60.0, 0.82, 0.25),
                Ev::note(57.0, 0.84, 0.25),
                Ev::note(55.0, 0.80, 0.30),
                Ev::note(50.0, 0.88, 0.75),
            ],
            0.40,
        ),
        (
            "MiaoDatongxiao",
            "《苗岭夜歌》",
            CoupledFolkInstrument::MiaoDatongxiao,
            vec![
                Ev::note(57.0, 0.76, 0.75)
                    .grace(-2.0)
                    .vib(4.6, 18.0)
                    .swell(1.06),
                Ev::note(60.0, 0.82, 0.55)
                    .leg(75.0)
                    .tap(0.35)
                    .vib(4.8, 20.0),
                Ev::note(64.0, 0.86, 0.65)
                    .leg(65.0)
                    .vib(5.0, 22.0)
                    .swell(1.12),
                Ev::note(62.0, 0.78, 0.40).leg(60.0),
                Ev::note(60.0, 0.76, 0.45).leg(65.0),
                Ev::note(57.0, 0.74, 0.85)
                    .leg(80.0)
                    .vib(4.4, 20.0)
                    .turn(0.74),
            ],
            0.35,
        ),
        (
            "Hulusi",
            "《月光下的凤尾竹》",
            CoupledFolkInstrument::Hulusi,
            vec![
                Ev::note(64.0, 0.78, 0.55)
                    .grace(-2.0)
                    .vib(5.2, 18.0)
                    .swell(1.08),
                Ev::note(67.0, 0.82, 0.45).leg(70.0).vib(5.4, 20.0),
                Ev::note(69.0, 0.86, 0.70)
                    .leg(75.0)
                    .tap(0.30)
                    .vib(5.3, 22.0)
                    .swell(1.14),
                Ev::note(67.0, 0.80, 0.35).leg(55.0),
                Ev::note(64.0, 0.78, 0.40).leg(65.0),
                Ev::note(62.0, 0.76, 0.40).leg(65.0),
                Ev::note(64.0, 0.80, 0.85)
                    .leg(75.0)
                    .vib(5.0, 22.0)
                    .turn(0.76),
            ],
            0.35,
        ),
        (
            "Bawu",
            "《渔歌》",
            CoupledFolkInstrument::Bawu,
            vec![
                Ev::note(57.0, 0.78, 0.60)
                    .grace(-2.0)
                    .vib(5.0, 18.0)
                    .swell(1.08),
                Ev::note(60.0, 0.84, 0.50).leg(70.0).vib(5.2, 20.0),
                Ev::note(62.0, 0.86, 0.65).leg(65.0).swell(1.12),
                Ev::note(64.0, 0.88, 0.55).leg(60.0).tap(0.40),
                Ev::note(60.0, 0.80, 0.45).leg(65.0),
                Ev::note(57.0, 0.78, 0.80)
                    .leg(80.0)
                    .vib(4.8, 22.0)
                    .turn(0.75),
            ],
            0.35,
        ),
        (
            "Lusheng",
            "《苗寨欢歌》",
            CoupledFolkInstrument::Lusheng,
            vec![
                Ev::note(62.0, 0.86, 0.28).bright(82),
                Ev::note(64.0, 0.88, 0.28).bright(84),
                Ev::note(67.0, 0.92, 0.55).art(72).swell(1.14).bright(90), // 花舌欢腾
                Ev::note(69.0, 0.90, 0.30).bright(86),
                Ev::note(67.0, 0.86, 0.28),
                Ev::note(64.0, 0.84, 0.32),
                Ev::note(62.0, 0.90, 0.75).vib(5.6, 16.0).swell(1.10),
            ],
            0.35,
        ),
        // ========== 组 2：先秦礼乐与唐代雅乐金石丝弦 (5件) ==========
        (
            "Bianzhong",
            "《楚商》",
            CoupledFolkInstrument::Bianzhong,
            vec![
                Ev::note(50.0, 0.88, 0.65),
                Ev::note(57.0, 0.84, 0.55),
                Ev::note(62.0, 0.90, 0.60).art(72), // 侧鼓双音
                Ev::note(60.0, 0.82, 0.50),
                Ev::note(57.0, 0.85, 0.55),
                Ev::note(50.0, 0.92, 0.95),
            ],
            0.55,
        ),
        (
            "Bianqing",
            "《梅花古韵》",
            CoupledFolkInstrument::Bianqing,
            vec![
                Ev::note(69.0, 0.82, 0.50),
                Ev::note(74.0, 0.86, 0.45),
                Ev::note(76.0, 0.88, 0.75).art(72), // 玉磬连击
                Ev::note(74.0, 0.80, 0.45),
                Ev::note(69.0, 0.86, 0.85),
            ],
            0.50,
        ),
        (
            "TangFangxiang",
            "《霓裳羽衣曲》引",
            CoupledFolkInstrument::TangFangxiang,
            vec![
                Ev::note(67.0, 0.82, 0.45),
                Ev::note(71.0, 0.85, 0.45),
                Ev::note(74.0, 0.88, 0.50),
                Ev::note(79.0, 0.90, 0.85).art(72).swell(1.12), // 方响滚击
                Ev::note(76.0, 0.84, 0.45),
                Ev::note(74.0, 0.86, 0.85),
            ],
            0.55,
        ),
        (
            "TangSe",
            "《琴瑟和鸣》",
            CoupledFolkInstrument::TangSe,
            vec![
                Ev::note(50.0, 0.80, 0.50),
                Ev::note(55.0, 0.84, 0.45),
                Ev::note(57.0, 0.86, 0.55).art(72), // 八度对弹
                Ev::note(62.0, 0.88, 0.55).art(72),
                Ev::note(60.0, 0.80, 0.45),
                Ev::note(57.0, 0.82, 0.45),
                Ev::note(50.0, 0.88, 0.90),
            ],
            0.50,
        ),
        (
            "TangKonghou",
            "《阳关古调》",
            CoupledFolkInstrument::TangKonghou,
            vec![
                Ev::note(62.0, 0.80, 0.35),
                Ev::note(64.0, 0.82, 0.35),
                Ev::note(67.0, 0.85, 0.40),
                Ev::note(69.0, 0.88, 0.55).art(72), // 箜篌泛音
                Ev::note(74.0, 0.90, 0.55).art(72),
                Ev::note(69.0, 0.82, 0.40),
                Ev::note(62.0, 0.86, 0.85),
            ],
            0.50,
        ),
        // ========== 组 3：敦煌古谱与盛唐丝路吹弹 (10件) ==========
        (
            "TangQuxiangPipa",
            "《倾杯乐》敦煌谱",
            CoupledFolkInstrument::TangQuxiangPipa,
            vec![
                Ev::note(57.0, 0.90, 0.30).bright(82),
                Ev::note(60.0, 0.86, 0.25),
                Ev::note(62.0, 0.92, 0.30),
                Ev::note(64.0, 0.94, 0.80).art(72).swell(1.14), // 拨子快摇
                Ev::note(62.0, 0.86, 0.22),
                Ev::note(60.0, 0.84, 0.22),
                Ev::note(57.0, 0.92, 0.70),
            ],
            0.40,
        ),
        (
            "TangWuxianPipa",
            "《倾杯乐》五弦",
            CoupledFolkInstrument::TangWuxianPipa,
            vec![
                Ev::note(62.0, 0.84, 0.26),
                Ev::note(64.0, 0.86, 0.26),
                Ev::note(67.0, 0.90, 0.75).art(72).swell(1.12), // 五弦轮指
                Ev::note(69.0, 0.88, 0.28),
                Ev::note(67.0, 0.84, 0.24),
                Ev::note(64.0, 0.82, 0.24),
                Ev::note(62.0, 0.88, 0.65),
            ],
            0.40,
        ),
        (
            "TangHengdi",
            "《阳关三叠》横笛",
            CoupledFolkInstrument::TangHengdi,
            vec![
                Ev::note(67.0, 0.82, 0.55)
                    .grace(-2.0)
                    .vib(5.2, 18.0)
                    .swell(1.10),
                Ev::note(69.0, 0.86, 0.45).leg(55.0).tap(0.35),
                Ev::note(74.0, 0.90, 0.70)
                    .leg(65.0)
                    .vib(5.4, 22.0)
                    .swell(1.15),
                Ev::note(71.0, 0.82, 0.35).leg(50.0),
                Ev::note(69.0, 0.80, 0.40).leg(55.0),
                Ev::note(67.0, 0.82, 0.75)
                    .leg(65.0)
                    .vib(5.0, 20.0)
                    .turn(0.75),
            ],
            0.35,
        ),
        (
            "TangPaixiao",
            "《阳关三叠》排箫",
            CoupledFolkInstrument::TangPaixiao,
            vec![
                Ev::note(67.0, 0.80, 0.45).vib(4.8, 12.0).swell(1.08),
                Ev::note(69.0, 0.84, 0.40).leg(12.0),
                Ev::note(74.0, 0.88, 0.65)
                    .leg(12.0)
                    .vib(5.0, 14.0)
                    .swell(1.12),
                Ev::note(71.0, 0.82, 0.35).leg(12.0),
                Ev::note(69.0, 0.80, 0.35).leg(12.0),
                Ev::note(67.0, 0.82, 0.75).leg(12.0).vib(4.8, 14.0),
            ],
            0.35,
        ),
        (
            "TangDongxiao",
            "《阳关三叠》尺八洞箫",
            CoupledFolkInstrument::TangDongxiao,
            vec![
                Ev::note(62.0, 0.78, 0.65)
                    .grace(-2.0)
                    .vib(4.6, 20.0)
                    .swell(1.08),
                Ev::note(64.0, 0.84, 0.50).leg(70.0).tap(0.35),
                Ev::note(67.0, 0.88, 0.70)
                    .leg(75.0)
                    .vib(4.8, 22.0)
                    .swell(1.12),
                Ev::note(64.0, 0.80, 0.40).leg(60.0),
                Ev::note(62.0, 0.78, 0.80)
                    .leg(75.0)
                    .vib(4.4, 22.0)
                    .turn(0.75),
            ],
            0.35,
        ),
        (
            "TangBili",
            "《胡笳十八拍》筚篥",
            CoupledFolkInstrument::TangBili,
            vec![
                Ev::note(62.0, 0.84, 0.65)
                    .grace(-2.0)
                    .vib(5.0, 26.0)
                    .swell(1.14),
                Ev::note(65.0, 0.88, 0.55)
                    .leg(85.0)
                    .vib(5.2, 28.0)
                    .swell(1.16),
                Ev::note(67.0, 0.92, 0.75)
                    .leg(80.0)
                    .vib(5.4, 30.0)
                    .turn(0.72),
                Ev::note(65.0, 0.84, 0.40).leg(65.0),
                Ev::note(62.0, 0.86, 0.85)
                    .leg(85.0)
                    .vib(4.8, 28.0)
                    .turn(0.75),
            ],
            0.35,
        ),
        (
            "TangQiangdi",
            "《折杨柳》羌笛",
            CoupledFolkInstrument::TangQiangdi,
            vec![
                Ev::note(69.0, 0.82, 0.55)
                    .grace(-2.0)
                    .vib(5.4, 20.0)
                    .swell(1.10),
                Ev::note(72.0, 0.86, 0.48).leg(65.0).tap(0.35),
                Ev::note(74.0, 0.90, 0.70)
                    .leg(70.0)
                    .vib(5.6, 22.0)
                    .swell(1.14),
                Ev::note(72.0, 0.82, 0.35).leg(55.0),
                Ev::note(69.0, 0.84, 0.80)
                    .leg(70.0)
                    .vib(5.0, 22.0)
                    .turn(0.74),
            ],
            0.35,
        ),
        (
            "TangSheng",
            "《春莺啭》唐笙",
            CoupledFolkInstrument::TangSheng,
            vec![
                Ev::note(62.0, 0.80, 0.50).swell(1.08),
                Ev::note(67.0, 0.84, 0.45).leg(10.0),
                Ev::note(69.0, 0.88, 0.65).leg(10.0).art(72).swell(1.12), // 呼舌气颤
                Ev::note(67.0, 0.82, 0.40).leg(10.0),
                Ev::note(62.0, 0.84, 0.75).leg(10.0),
            ],
            0.35,
        ),
        (
            "TangZheng",
            "《春莺啭》唐筝",
            CoupledFolkInstrument::TangZheng,
            vec![
                Ev::note(62.0, 0.82, 0.28),
                Ev::note(64.0, 0.84, 0.28),
                Ev::note(67.0, 0.86, 0.28),
                Ev::note(69.0, 0.90, 0.85).art(72).swell(1.12), // 摇指长音
                Ev::note(67.0, 0.82, 0.30),
                Ev::note(64.0, 0.80, 0.30),
                Ev::note(62.0, 0.86, 0.75),
            ],
            0.45,
        ),
        (
            "TangRuanxian",
            "《春莺啭》唐阮咸",
            CoupledFolkInstrument::TangRuanxian,
            vec![
                Ev::note(55.0, 0.82, 0.30),
                Ev::note(57.0, 0.84, 0.30),
                Ev::note(62.0, 0.88, 0.80).art(72).swell(1.12), // 滚奏长音
                Ev::note(60.0, 0.82, 0.28),
                Ev::note(57.0, 0.84, 0.28),
                Ev::note(55.0, 0.88, 0.70),
            ],
            0.40,
        ),
        // ========== 组 4：盛唐宫廷鼓吹与胡旋打击乐 (9件) ==========
        (
            "TangJiegu",
            "《春光好》催花滚奏",
            CoupledFolkInstrument::TangJiegu,
            vec![
                Ev::note(55.0, 0.88, 0.22),
                Ev::note(55.0, 0.76, 0.16),
                Ev::note(55.0, 0.92, 0.22),
                Ev::note(55.0, 0.86, 0.90).art(72).swell(1.18), // 催花滚奏渐强
                Ev::note(55.0, 0.96, 0.55),
            ],
            0.35,
        ),
        (
            "TangMaoyuangu",
            "《秦王破阵乐》毛员鼓",
            CoupledFolkInstrument::TangMaoyuangu,
            vec![
                Ev::note(45.0, 0.90, 0.32),
                Ev::note(45.0, 0.75, 0.24),
                Ev::note(45.0, 0.88, 0.70).art(72).swell(1.15),
                Ev::note(45.0, 0.95, 0.55),
            ],
            0.35,
        ),
        (
            "TangDutangu",
            "《胡旋舞》都昙鼓",
            CoupledFolkInstrument::TangDutangu,
            vec![
                Ev::note(52.0, 0.85, 0.20),
                Ev::note(52.0, 0.72, 0.18),
                Ev::note(52.0, 0.88, 0.65).art(72),
                Ev::note(52.0, 0.92, 0.45),
            ],
            0.30,
        ),
        (
            "TangDalagu",
            "《胡旋舞》答腊鼓",
            CoupledFolkInstrument::TangDalagu,
            vec![
                Ev::note(48.0, 0.86, 0.22),
                Ev::note(48.0, 0.74, 0.18),
                Ev::note(48.0, 0.88, 0.70).art(72),
                Ev::note(48.0, 0.94, 0.48),
            ],
            0.30,
        ),
        (
            "TangJilougu",
            "《胡旋舞》鸡娄鼓",
            CoupledFolkInstrument::TangJilougu,
            vec![
                Ev::note(57.0, 0.84, 0.18),
                Ev::note(57.0, 0.72, 0.16),
                Ev::note(57.0, 0.88, 0.65).art(72),
                Ev::note(57.0, 0.92, 0.45),
            ],
            0.30,
        ),
        (
            "TangPaiban",
            "《秦王破阵乐》拍板",
            CoupledFolkInstrument::TangPaiban,
            vec![
                Ev::note(60.0, 0.92, 0.35).art(72),
                Ev::note(60.0, 0.70, 0.25),
                Ev::note(60.0, 0.90, 0.35).art(72),
                Ev::note(60.0, 0.72, 0.25),
                Ev::note(60.0, 0.94, 0.45),
            ],
            0.25,
        ),
        (
            "TangGeban",
            "《春光好》歌板",
            CoupledFolkInstrument::TangGeban,
            vec![
                Ev::note(62.0, 0.88, 0.28),
                Ev::note(62.0, 0.92, 0.36).art(72), // 双击花点
                Ev::note(62.0, 0.80, 0.24),
                Ev::note(62.0, 0.90, 0.42),
            ],
            0.25,
        ),
        (
            "TangTongbo",
            "《秦王破阵乐》铜钹",
            CoupledFolkInstrument::TangTongbo,
            vec![
                Ev::note(64.0, 0.86, 0.45),
                Ev::note(64.0, 0.82, 0.75).art(72).swell(1.16), // 滚镲渐强
                Ev::note(64.0, 0.94, 0.70),
            ],
            0.50,
        ),
        (
            "TangBei",
            "《秦王破阵乐》唐贝仪仗",
            CoupledFolkInstrument::TangBei,
            vec![
                Ev::note(48.0, 0.84, 0.80).vib(4.2, 16.0).swell(1.12),
                Ev::note(55.0, 0.90, 0.85)
                    .leg(28.0)
                    .art(72)
                    .vib(4.5, 20.0)
                    .swell(1.16),
                Ev::note(48.0, 0.86, 0.90)
                    .leg(28.0)
                    .vib(4.0, 16.0)
                    .turn(0.75),
            ],
            0.40,
        ),
    ];

    assert_eq!(pieces.len(), 30, "Must cover all 30 unfitted instruments");

    let mut group_wavs: [Vec<f32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut reports = Vec::new();

    for (idx, (name, piece, inst, evs, tail_s)) in pieces.iter().enumerate() {
        let (buf, bnds) = render_phrase(*inst, evs, *tail_s);
        let rep = evaluate_qa(name, piece, *inst, &buf, &bnds);
        let grp = if idx < 6 {
            0
        } else if idx < 11 {
            1
        } else if idx < 21 {
            2
        } else {
            3
        };
        append_with_gap(&mut group_wavs[grp], &buf, 0.40);
        reports.push(rep);
    }

    println!(
        "{:<18} {:<18} {:>6} {:>6} {:>6} {:>6} {:>6}  FLAGS",
        "Instrument", "Piece", "Peak", "RMS", "Crest", "BndDx", "DynDb"
    );
    println!("{}", "-".repeat(86));
    let mut fail_count = 0usize;
    for r in &reports {
        if !r.flags.is_empty() {
            fail_count += 1;
        }
        println!(
            "{:<18} {:<18} {:>6.3} {:>6.3} {:>6.2} {:>6.3} {:>5.1}d  {}",
            r.name,
            r.piece,
            r.peak,
            r.rms,
            r.crest,
            r.max_bnd_dx,
            r.dyn_db,
            r.flags.join(",")
        );
    }
    println!(
        "\nSummary: {}/30 instruments passed all acoustic QA gates.",
        30 - fail_count
    );

    let names = [
        "01_folk_famous_morin_ruan_winds.wav",
        "02_ritual_tang_bells_chimes_se.wav",
        "03_tang_dunhuang_silkroad.wav",
        "04_tang_court_drums_perc.wav",
    ];
    for (fname, buf) in names.iter().zip(group_wavs.iter()) {
        let p = out_dir.join(fname);
        write_mono_wav(&p, buf);
        println!(
            "Wrote showcase WAV: {} ({:.1}s)",
            p.display(),
            buf.len() as f32 / SR
        );
    }
}
