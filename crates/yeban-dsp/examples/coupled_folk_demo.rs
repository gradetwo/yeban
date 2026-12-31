//! 渲染五种零延迟双向声固耦合民族弦乐/弹拨乐 48 kHz 立体声演示与合奏对比 WAV。

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use yeban_dsp::coupled_strings::{
    CoupledErhuEngine, CoupledGuqinEngine, CoupledGuzhengEngine, CoupledPipaEngine,
    CoupledSanxianEngine,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn write_stereo_wav(path: &Path, samples: &[(f32, f32)]) {
    // 温和峰值归一化至 -1.5 dBFS（保留完整动态，防止削波）
    let mut peak = 1e-6_f32;
    for &(l, r) in samples {
        peak = peak.max(l.abs()).max(r.abs());
    }
    let scale = if peak > 0.01 { 0.84 / peak } else { 1.0 };

    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let num_samples = samples.len() as u32;
    let data_bytes = num_samples * 4;
    let riff_size = 36 + data_bytes;

    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    w.write_all(&2u16.to_le_bytes()).unwrap(); // stereo
    w.write_all(&(FS as u32).to_le_bytes()).unwrap();
    w.write_all(&((FS * 4) as u32).to_le_bytes()).unwrap();
    w.write_all(&4u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();

    for &(l, r) in samples {
        let il = ((l * scale).clamp(-1.0, 1.0) * 32767.0) as i16;
        let ir = ((r * scale).clamp(-1.0, 1.0) * 32767.0) as i16;
        w.write_all(&il.to_le_bytes()).unwrap();
        w.write_all(&ir.to_le_bytes()).unwrap();
    }
    println!(
        "Wrote {} ({:.2}s, raw_peak={:.4})",
        path.display(),
        samples.len() as f32 / FS_F,
        peak
    );
}

fn render_guqin() -> Vec<(f32, f32)> {
    let mut gq = CoupledGuqinEngine::new(FS_F);
    let total = FS * 10;
    let mut out = Vec::with_capacity(total);
    // 传统五声古曲乐句：散音低沉铺底 + 按音走手吟猱 + 撮音交感余韵
    type GuqinEvent = (usize, f32, f32, bool, Option<(f32, f32)>);
    let events: &[GuqinEvent] = &[
        (0, 73.42, 1.05, false, None),             // 散音 D2 (二弦)
        (FS * 12 / 10, 110.00, 0.92, false, None), // 散音 A2 (五弦)
        (FS * 22 / 10, 146.83, 1.00, true, Some((164.81, 0.28))), // 按音 D3 走手上滑 E3
        (FS * 36 / 10, 196.00, 0.95, true, Some((164.81, 0.32))), // 按音 G3 走手下滑 E3
        (FS * 50 / 10, 146.83, 0.88, false, None), // 散音 D3 (七弦)
        (FS * 58 / 10, 98.00, 1.10, false, None),  // 散音 G2 (四弦)
        (FS * 68 / 10, 130.81, 0.90, true, Some((146.83, 0.22))), // 按音 C3 滑 D3
        (FS * 78 / 10, 73.42, 1.15, false, None),  // 撮音低音 D2
        (FS * 78 / 10 + 1200, 146.83, 0.95, false, None), // 撮音八度 D3
    ];
    let mut ev_idx = 0;
    for n in 0..total {
        while ev_idx < events.len() && events[ev_idx].0 == n {
            let (_, f, v, pressed, slide) = events[ev_idx];
            gq.pluck(f, v, pressed);
            if let Some((tf, gt)) = slide {
                gq.slide_to(tf, gt);
            }
            ev_idx += 1;
        }
        out.push(gq.process_sample());
    }
    out
}

fn render_erhu() -> Vec<(f32, f32)> {
    let mut erhu = CoupledErhuEngine::new(FS_F);
    let total = FS * 9;
    let mut out = Vec::with_capacity(total);
    // D 调抒情旋律（拉/推弓交替 + 滑音 + 揉弦）
    let segs: &[(usize, f32, f32, f32, f32, f32)] = &[
        (0, 293.66, 0.26, 0.22, 0.02, 0.10),             // D4 内空弦 拉弓
        (FS * 12 / 10, 329.63, -0.27, 0.23, 0.06, 0.18), // E4 推弓+揉弦
        (FS * 24 / 10, 392.00, 0.29, 0.24, 0.08, 0.20),  // G4 拉弓
        (FS * 36 / 10, 440.00, -0.30, 0.23, 0.04, 0.14), // A4 外空弦 推弓
        (FS * 48 / 10, 587.33, 0.31, 0.25, 0.10, 0.22),  // D5 高把位拉弓+滑音
        (FS * 60 / 10, 493.88, -0.28, 0.23, 0.08, 0.18), // B4 推弓
        (FS * 70 / 10, 440.00, 0.24, 0.21, 0.06, 0.16),  // A4 渐弱收尾
        (FS * 80 / 10, 440.00, 0.00, 0.00, 0.05, 0.00),  // 离弓自然余韵
    ];
    let mut idx = 0;
    for n in 0..total {
        while idx < segs.len() && segs[idx].0 == n {
            let (_, f, bv, bf, gt, vib) = segs[idx];
            erhu.set_bow_state(f, bv, bf, gt, vib);
            idx += 1;
        }
        out.push(erhu.process_sample());
    }
    out
}

fn render_pipa() -> Vec<(f32, f32)> {
    let mut pipa = CoupledPipaEngine::new(FS_F);
    let total = FS * 7;
    let mut out = Vec::with_capacity(total);
    let notes = [
        (0, 220.00, 0.85),
        (FS * 4 / 10, 293.66, 0.95),
        (FS * 8 / 10, 329.63, 1.15),
        (FS * 12 / 10, 440.00, 1.35), // 重拨触发品柱“煞音”
        (FS * 20 / 10, 392.00, 0.90),
        (FS * 24 / 10, 329.63, 1.00),
        (FS * 28 / 10, 293.66, 1.25),
        (FS * 36 / 10, 220.00, 1.40), // 扫拂重音
        (FS * 36 / 10 + 900, 293.66, 1.20),
        (FS * 36 / 10 + 1800, 329.63, 1.15),
        (FS * 36 / 10 + 2700, 440.00, 1.30),
    ];
    let mut idx = 0;
    for n in 0..total {
        while idx < notes.len() && notes[idx].0 == n {
            pipa.pluck(notes[idx].1, notes[idx].2);
            idx += 1;
        }
        out.push(pipa.process_sample());
    }
    out
}

fn render_sanxian() -> Vec<(f32, f32)> {
    let mut sx = CoupledSanxianEngine::new(FS_F);
    let total = FS * 6;
    let mut out = Vec::with_capacity(total);
    let notes = [
        (0, 146.83, 1.05),
        (FS * 5 / 10, 164.81, 0.95),
        (FS * 10 / 10, 220.00, 1.10),
        (FS * 16 / 10, 246.94, 1.00),
        (FS * 22 / 10, 293.66, 1.15),
        (FS * 30 / 10, 220.00, 1.05),
        (FS * 36 / 10, 146.83, 1.20),
    ];
    let mut idx = 0;
    for n in 0..total {
        while idx < notes.len() && notes[idx].0 == n {
            sx.pluck(notes[idx].1, notes[idx].2);
            idx += 1;
        }
        out.push(sx.process_sample());
    }
    out
}

fn render_guzheng() -> Vec<(f32, f32)> {
    let mut gz = CoupledGuzhengEngine::new(FS_F);
    let total = FS * 8;
    let mut out = Vec::with_capacity(total);
    // 经典五声刮奏 + 琶音展示 6 弦 MIMO 交感余韵
    let arp = [
        146.83, 164.81, 185.00, 220.00, 246.94, 293.66, 329.63, 369.99, 440.00, 587.33,
    ];
    let mut events = Vec::new();
    for (i, &f) in arp.iter().enumerate() {
        events.push((i * (FS / 6), f, 0.85 + 0.03 * (i as f32)));
    }
    events.push((FS * 3, 293.66, 1.05));
    events.push((FS * 3 + FS / 2, 440.00, 0.95));
    events.push((FS * 4, 220.00, 1.00));
    events.push((FS * 4 + FS / 2, 146.83, 1.15));

    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            gz.pluck(events[idx].1, events[idx].2);
            idx += 1;
        }
        out.push(gz.process_sample());
    }
    out
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    std::fs::create_dir_all(out_dir).expect("mkdir output");

    let gq = render_guqin();
    let eh = render_erhu();
    let pp = render_pipa();
    let sx = render_sanxian();
    let gz = render_guzheng();

    write_stereo_wav(&out_dir.join("coupled_guqin_demo.wav"), &gq);
    write_stereo_wav(&out_dir.join("coupled_erhu_demo.wav"), &eh);
    write_stereo_wav(&out_dir.join("coupled_pipa_demo.wav"), &pp);
    write_stereo_wav(&out_dir.join("coupled_sanxian_demo.wav"), &sx);
    write_stereo_wav(&out_dir.join("coupled_guzheng_demo.wav"), &gz);

    // 简易自得琴社风格三重奏（古琴居中偏左 + 二胡居中偏右 + 古筝宽声场伴奏），测试合奏分离度
    let len = gq.len().min(eh.len()).min(gz.len());
    let mut trio = Vec::with_capacity(len);
    for i in 0..len {
        let l = 0.55 * gq[i].0 + 0.35 * eh[i].0 + 0.38 * gz[i].0;
        let r = 0.42 * gq[i].1 + 0.48 * eh[i].1 + 0.42 * gz[i].1;
        trio.push((l, r));
    }
    write_stereo_wav(&out_dir.join("coupled_zide_trio_demo.wav"), &trio);
}
