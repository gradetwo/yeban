//! 全面审听与声学体检：9 件核心民族乐器（名曲） + 7 件西方耦合物理乐器（经典片段）。
//! 输出 1-channel Mono 48 kHz WAV + 全量声学指标表，用于发现听感、人味与过渡缺口。

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use yeban_dsp::coupled_folk_voice::{CoupledFolkInstrument, CoupledFolkVoice};
use yeban_dsp::coupled_western::{
    CoupledBronzeBellEngine, CoupledChamberCelloEngine, CoupledConcertGrandEngine,
    CoupledConcertTimpaniEngine, CoupledNylonGuitarEngine, CoupledRhodesTineEngine,
    CoupledRosewoodMarimbaEngine,
};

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

fn render_folk(inst: CoupledFolkInstrument, evs: &[Ev], tail_s: f32) -> (Vec<f32>, Vec<usize>) {
    let mut voice = CoupledFolkVoice::new();
    let mut out = Vec::new();
    let mut boundaries = Vec::new();
    for (idx, ev) in evs.iter().enumerate() {
        let n_samp = (ev.dur_s * SR).round().max(1.0) as usize;
        if idx > 0 {
            boundaries.push(out.len());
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
        let tap_s = if ev.tap_at > 0.01 {
            Some(((n_samp as f32) * ev.tap_at) as usize)
        } else {
            None
        };
        let turn_s = if ev.turn_at > 0.01 {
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
            if s.is_multiple_of(64) {
                let u = s as f32 / n_samp as f32;
                let arc = (std::f32::consts::PI * u).sin();
                let expr_val = ((0.54 + (ev.swell_peak - 0.54) * arc) * 100.0).clamp(38.0, 124.0);
                voice.set_midi_cc(11, expr_val as u8);
            }
            if tap_s == Some(s) {
                voice.trigger_finger_tap(2.0, 44.0);
            }
            if turn_s == Some(s) {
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
    for _ in 0..(tail_s * SR) as usize {
        let (l, r) = voice.process_stereo();
        out.push(0.5 * (l + r));
    }
    (out, boundaries)
}

fn qa_stats(name: &str, piece: &str, buf: &[f32], boundaries: &[usize], is_sustained: bool) {
    let mut peak = 0.0_f32;
    let mut sum_sq = 0.0_f64;
    let mut sum = 0.0_f64;
    let mut active_n = 0usize;
    for &x in buf {
        let a = x.abs();
        if a > peak {
            peak = a;
        }
        sum += x as f64;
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
    let dc = (sum / buf.len().max(1) as f64).abs() as f32;
    let crest = if rms > 1e-6 { peak / rms } else { 0.0 };
    let mut max_bnd_dx = 0.0_f32;
    for &b in boundaries {
        let lo = b.saturating_sub(24);
        let hi = (b + 48).min(buf.len().saturating_sub(1));
        for i in lo..hi {
            max_bnd_dx = max_bnd_dx.max((buf[i + 1] - buf[i]).abs());
        }
    }
    let mut flags = Vec::new();
    if peak >= 0.945 {
        flags.push("CLIP");
    }
    if rms < 0.025 {
        flags.push("QUIET");
    }
    if dc > 0.01 {
        flags.push("DC");
    }
    if is_sustained && crest < 1.8 {
        flags.push("LOW_CREST");
    }
    if is_sustained && max_bnd_dx > 0.25 {
        flags.push("BND_CLICK");
    }
    println!(
        "{:<18} {:<18} {:>5.3}  {:>5.3}  {:>5.2}  {:>5.3}  {:>6.4}  {}",
        name,
        piece,
        peak,
        rms,
        crest,
        max_bnd_dx,
        dc,
        flags.join(",")
    );
}

fn write_wav_mono(path: &Path, samples: &[f32]) {
    let f = File::create(path).expect("create wav");
    let mut w = BufWriter::new(f);
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&(SR as u32).to_le_bytes()).unwrap();
    w.write_all(&(SR as u32 * 2).to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &x in samples {
        let s = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_all(&s.to_le_bytes()).unwrap();
    }
}

fn push_gap(dst: &mut Vec<f32>, sec: f32) {
    dst.resize(dst.len() + (sec * SR) as usize, 0.0);
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    println!(
        "{:<18} {:<18} {:>5}  {:>5}  {:>5}  {:>5}  {:>6}  FLAGS",
        "Instrument", "Piece", "Peak", "RMS", "Crest", "BndDx", "DC"
    );
    println!("{}", "-".repeat(82));

    // === Part 1: 9 Core Folk Instruments ===
    let mut wav_core9 = Vec::new();
    let core9: Vec<(&str, &str, CoupledFolkInstrument, Vec<Ev>, bool)> = vec![
        (
            "Erhu",
            "《二泉映月》",
            CoupledFolkInstrument::Erhu,
            vec![
                Ev::note(62.0, 0.72, 0.65)
                    .grace(-2.0)
                    .vib(5.0, 22.0)
                    .swell(1.05),
                Ev::note(64.0, 0.78, 0.55)
                    .leg(80.0)
                    .vib(5.4, 24.0)
                    .swell(1.12),
                Ev::note(69.0, 0.85, 0.85)
                    .leg(95.0)
                    .vib(5.6, 26.0)
                    .swell(1.18)
                    .turn(0.75),
                Ev::note(67.0, 0.74, 0.45).leg(65.0).tap(0.35),
                Ev::note(64.0, 0.70, 0.55).leg(70.0).vib(4.8, 18.0),
                Ev::note(62.0, 0.65, 0.90)
                    .leg(80.0)
                    .vib(4.5, 16.0)
                    .swell(0.95)
                    .turn(0.78),
            ],
            true,
        ),
        (
            "Dizi",
            "《姑苏行》",
            CoupledFolkInstrument::Dizi,
            vec![
                Ev::note(74.0, 0.76, 0.45).vib(5.5, 16.0).swell(1.02),
                Ev::note(76.0, 0.82, 0.35).leg(35.0).tap(0.40),
                Ev::note(79.0, 0.86, 0.55)
                    .leg(40.0)
                    .vib(5.8, 18.0)
                    .swell(1.12),
                Ev::note(81.0, 0.88, 0.55).art(38).swell(1.15), // 花舌
                Ev::note(79.0, 0.78, 0.40).leg(35.0),
                Ev::note(74.0, 0.72, 0.80)
                    .leg(45.0)
                    .vib(5.0, 14.0)
                    .swell(0.95),
            ],
            true,
        ),
        (
            "Dongxiao",
            "《平沙落雁》",
            CoupledFolkInstrument::Dongxiao,
            vec![
                Ev::note(62.0, 0.68, 0.75).vib(4.2, 14.0).swell(0.98),
                Ev::note(67.0, 0.74, 0.65)
                    .leg(70.0)
                    .vib(4.4, 16.0)
                    .swell(1.06),
                Ev::note(69.0, 0.76, 0.80)
                    .leg(75.0)
                    .vib(4.6, 18.0)
                    .swell(1.08)
                    .turn(0.78),
                Ev::note(64.0, 0.66, 0.60).leg(60.0),
                Ev::note(62.0, 0.62, 0.90)
                    .leg(70.0)
                    .vib(4.0, 12.0)
                    .swell(0.92),
            ],
            true,
        ),
        (
            "Xun",
            "《楚歌》",
            CoupledFolkInstrument::Xun,
            vec![
                Ev::note(57.0, 0.70, 0.75).vib(4.0, 12.0).swell(0.96),
                Ev::note(60.0, 0.76, 0.65)
                    .leg(65.0)
                    .vib(4.3, 15.0)
                    .swell(1.05),
                Ev::note(64.0, 0.80, 0.80)
                    .leg(75.0)
                    .vib(4.5, 16.0)
                    .swell(1.08)
                    .turn(0.75),
                Ev::note(60.0, 0.70, 0.55).leg(55.0),
                Ev::note(57.0, 0.64, 0.85)
                    .leg(65.0)
                    .vib(3.8, 10.0)
                    .swell(0.90),
            ],
            true,
        ),
        (
            "Suona",
            "《百鸟朝凤》",
            CoupledFolkInstrument::Suona,
            vec![
                Ev::note(74.0, 0.86, 0.28).bright(86),
                Ev::note(76.0, 0.88, 0.24).leg(28.0).bright(90),
                Ev::note(79.0, 0.92, 0.55)
                    .grace(-2.0)
                    .vib(6.2, 26.0)
                    .swell(1.16)
                    .bright(94),
                Ev::note(81.0, 0.90, 0.50).art(38).swell(1.18).bright(96), // 花舌
                Ev::note(79.0, 0.84, 0.30).leg(32.0),
                Ev::note(74.0, 0.82, 0.70)
                    .leg(45.0)
                    .vib(5.8, 22.0)
                    .turn(0.72),
            ],
            true,
        ),
        (
            "Guqin",
            "《流水》",
            CoupledFolkInstrument::Guqin,
            vec![
                Ev::note(50.0, 0.78, 0.65).bright(66),
                Ev::note(55.0, 0.80, 0.70).leg(120.0).vib(4.5, 16.0), // 走手滑音
                Ev::note(57.0, 0.76, 0.60).art(64).bright(82),        // 泛音
                Ev::note(62.0, 0.82, 0.65).art(64).bright(84),        // 泛音
                Ev::note(55.0, 0.78, 0.55).leg(90.0),
                Ev::note(50.0, 0.74, 0.95),
            ],
            false,
        ),
        (
            "Pipa",
            "《十面埋伏》",
            CoupledFolkInstrument::Pipa,
            vec![
                Ev::note(62.0, 0.88, 0.22).bright(84),
                Ev::note(64.0, 0.86, 0.22).bright(84),
                Ev::note(67.0, 0.92, 0.95).art(38).swell(1.16).bright(88), // 轮指
                Ev::note(69.0, 0.90, 0.24).bright(90),
                Ev::note(67.0, 0.86, 0.24).bright(86),
                Ev::note(62.0, 0.90, 0.85).art(38).swell(1.05).bright(82), // 轮指
            ],
            false,
        ),
        (
            "Sanxian",
            "《大浪淘沙》",
            CoupledFolkInstrument::Sanxian,
            vec![
                Ev::note(55.0, 0.84, 0.30).bright(78),
                Ev::note(57.0, 0.86, 0.35).leg(65.0),
                Ev::note(60.0, 0.88, 0.85).art(38).swell(1.12).bright(84), // 滚奏
                Ev::note(62.0, 0.84, 0.30).leg(55.0),
                Ev::note(55.0, 0.82, 0.75),
            ],
            false,
        ),
        (
            "Guzheng",
            "《渔舟唱晚》",
            CoupledFolkInstrument::Guzheng,
            vec![
                Ev::note(62.0, 0.76, 0.26).bright(76),
                Ev::note(64.0, 0.78, 0.26).bright(78),
                Ev::note(67.0, 0.82, 0.28).bright(80),
                Ev::note(69.0, 0.86, 0.95).art(38).swell(1.15).bright(86), // 密摇指
                Ev::note(67.0, 0.78, 0.35).vib(5.2, 18.0),
                Ev::note(62.0, 0.74, 0.85),
            ],
            false,
        ),
    ];

    for (name, piece, inst, evs, sus) in &core9 {
        let (buf, bnds) = render_folk(*inst, evs, 0.55);
        qa_stats(name, piece, &buf, &bnds, *sus);
        wav_core9.extend_from_slice(&buf);
        push_gap(&mut wav_core9, 0.45);
    }
    let p1 = out_dir.join("audit_01_core9_folk.wav");
    write_wav_mono(&p1, &wav_core9);

    // === Part 2: 7 Western Coupled Instruments ===
    let mut wav_west7 = Vec::new();

    // 1. ConcertGrand (Chopin-like arpeggio + chord)
    {
        let mut eng = CoupledConcertGrandEngine::new(SR);
        let mut buf = Vec::new();
        let notes: &[(f32, f32, f32)] = &[
            (48.0, 0.68, 0.28),
            (55.0, 0.62, 0.28),
            (64.0, 0.74, 0.32),
            (67.0, 0.80, 0.36),
            (72.0, 0.86, 0.60),
            (71.0, 0.74, 0.40),
            (67.0, 0.70, 0.95),
        ];
        for &(m, v, dur) in notes {
            eng.note_on(midi_hz(m), v);
            for _ in 0..(dur * SR) as usize {
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
        }
        eng.note_off_all();
        for _ in 0..(0.6 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        qa_stats("ConcertGrand", "Nocturne Arp", &buf, &[], false);
        wav_west7.extend_from_slice(&buf);
        push_gap(&mut wav_west7, 0.45);
    }

    // 2. NylonGuitar (Spanish Romance arpeggio)
    {
        let mut eng = CoupledNylonGuitarEngine::new(SR);
        let mut buf = Vec::new();
        let notes: &[(f32, f32, f32)] = &[
            (40.0, 0.78, 0.02),
            (64.0, 0.80, 0.24),
            (59.0, 0.66, 0.24),
            (55.0, 0.64, 0.24),
            (64.0, 0.78, 0.24),
            (59.0, 0.66, 0.24),
            (55.0, 0.64, 0.24),
            (64.0, 0.82, 0.24),
            (62.0, 0.76, 0.24),
            (60.0, 0.74, 0.75),
        ];
        for &(m, v, dur) in notes {
            eng.pluck(midi_hz(m), v);
            for _ in 0..(dur * SR) as usize {
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
        }
        for _ in 0..(0.6 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        qa_stats("NylonGuitar", "Romance Arp", &buf, &[], false);
        wav_west7.extend_from_slice(&buf);
        push_gap(&mut wav_west7, 0.45);
    }

    // 3. RosewoodMarimba
    {
        let mut eng = CoupledRosewoodMarimbaEngine::new(SR);
        let mut buf = Vec::new();
        let notes: &[(f32, f32, f32)] = &[
            (55.0, 0.76, 0.20),
            (62.0, 0.78, 0.20),
            (67.0, 0.82, 0.20),
            (71.0, 0.84, 0.20),
            (74.0, 0.86, 0.24),
            (71.0, 0.76, 0.20),
            (67.0, 0.80, 0.65),
        ];
        for &(m, v, dur) in notes {
            eng.strike(midi_hz(m), v);
            for _ in 0..(dur * SR) as usize {
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
        }
        for _ in 0..(0.5 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        qa_stats("RosewoodMarimba", "Bach Marimba", &buf, &[], false);
        wav_west7.extend_from_slice(&buf);
        push_gap(&mut wav_west7, 0.45);
    }

    // 4. RhodesTine (Warm chord -> bark chord)
    {
        let mut eng = CoupledRhodesTineEngine::new(SR);
        let mut buf = Vec::new();
        // Soft chord
        for &m in &[53.0_f32, 60.0, 64.0, 69.0] {
            eng.note_on(midi_hz(m), 0.52);
        }
        for _ in 0..(1.0 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        eng.note_off_all();
        for _ in 0..(0.12 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        // Bark chord (high velocity)
        for &m in &[55.0_f32, 62.0, 65.0, 71.0] {
            eng.note_on(midi_hz(m), 0.94);
        }
        for _ in 0..(1.1 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        eng.note_off_all();
        for _ in 0..(0.5 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        qa_stats("RhodesTine", "Neo-Soul Bark", &buf, &[], false);
        wav_west7.extend_from_slice(&buf);
        push_gap(&mut wav_west7, 0.45);
    }

    // 5. ChamberCello (Bach Suite No. 1 opening)
    {
        let mut eng = CoupledChamberCelloEngine::new(SR);
        let mut buf = Vec::new();
        let mut bnds = Vec::new();
        eng.set_vibrato(5.0, 0.16, 0.18);
        let notes: &[(f32, f32, f32, f32)] = &[
            (43.0, 0.24, 0.34, 0.52),
            (50.0, 0.26, 0.36, 0.46),
            (59.0, 0.28, 0.38, 0.60),
            (57.0, 0.25, 0.34, 0.42),
            (59.0, 0.27, 0.36, 0.55),
            (50.0, 0.24, 0.32, 0.42),
            (59.0, 0.26, 0.36, 0.85),
        ];
        let mut dir = 1.0_f32;
        for (i, &(m, bv, bf, dur)) in notes.iter().enumerate() {
            if i > 0 {
                bnds.push(buf.len());
            }
            eng.set_target_note(midi_hz(m), if i == 0 { 0.0 } else { 0.045 });
            let n = (dur * SR) as usize;
            for s in 0..n {
                let u = s as f32 / n as f32;
                let env = (std::f32::consts::PI * u).sin().powf(0.35);
                eng.set_bow(dir * bv * (0.65 + 0.45 * env), bf * (0.75 + 0.30 * env));
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
            dir = -dir;
        }
        eng.set_bow(0.0, 0.0);
        for _ in 0..(0.5 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        qa_stats("ChamberCello", "Bach Suite #1", &buf, &bnds, true);
        wav_west7.extend_from_slice(&buf);
        push_gap(&mut wav_west7, 0.45);
    }

    // 6. BronzeBell
    {
        let mut eng = CoupledBronzeBellEngine::new(SR);
        let mut buf = Vec::new();
        for &(m, v, dur) in &[
            (60.0_f32, 0.85, 0.75),
            (64.0, 0.80, 0.75),
            (55.0, 0.90, 1.35),
        ] {
            eng.strike(midi_hz(m), v);
            for _ in 0..(dur * SR) as usize {
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
        }
        qa_stats("BronzeBell", "Cathedral Peal", &buf, &[], false);
        wav_west7.extend_from_slice(&buf);
        push_gap(&mut wav_west7, 0.45);
    }

    // 7. ConcertTimpani (Crescendo roll + cadence)
    {
        let mut eng = CoupledConcertTimpaniEngine::new(SR);
        let mut buf = Vec::new();
        // 16-hit crescendo roll on G2 (43)
        for i in 0..16 {
            let u = i as f32 / 15.0;
            let vel = 0.32 + 0.62 * u;
            eng.strike(midi_hz(43.0), vel);
            let step = (0.075 * SR) as usize;
            for _ in 0..step {
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
        }
        // Final C3 (48) boom
        eng.strike(midi_hz(48.0), 0.95);
        for _ in 0..(1.1 * SR) as usize {
            let (l, r) = eng.process_sample();
            buf.push(0.5 * (l + r));
        }
        qa_stats("ConcertTimpani", "Crescendo Roll", &buf, &[], false);
        wav_west7.extend_from_slice(&buf);
    }

    let p2 = out_dir.join("audit_02_western7_coupled.wav");
    write_wav_mono(&p2, &wav_west7);
    println!("Wrote {:?} ({:.1}s)", p1, wav_core9.len() as f32 / SR);
    println!("Wrote {:?} ({:.1}s)", p2, wav_west7.len() as f32 / SR);
}
