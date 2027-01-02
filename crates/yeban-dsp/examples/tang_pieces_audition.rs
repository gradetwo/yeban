//! 两首原创唐风曲目（立体声声场排布，48 kHz 16-bit Stereo WAV）：
//!
//! 1. `qin_se_heming_master.wav` — 《琴瑟和鸣》（约 38.5 秒）
//!    古琴 (`CoupledGuqinEngine`) × 唐代二十五弦古瑟 (`CoupledTangSeEngine`)
//!    - 0:00–0:09.6  散起：古瑟深沉八度合弹与丝弦琶音引出古琴散音、走手滑音
//!    - 0:09.6–0:24.8 合韵主题：琴主旋律（按音、走手音、散音交替）与瑟低音八度撮音、中声部应答
//!    - 0:24.8–0:38.5 泛音清韵与归寂：古琴澄澈泛音与古瑟丝韵对话，余韵收束
//!
//! 2. `changan_jiusi_tang_master.wav` — 《长安酒肆曲》（约 46.5 秒）
//!    全九件唐代乐器齐奏（拍板、歌板、四弦曲项琵琶、五弦直项琵琶、古瑟、竖箜篌、唐横笛、觱篥、双管羌笛）
//!    - 0:00–0:05.6  开肆迎客：歌板花点 + 拍板正击 + 曲项琵琶扫拂 + 箜篌流水琶音
//!    - 0:05.6–0:20.0 A段·举杯欢歌（118 BPM）：唐横笛明朗主奏 + 五弦直项琵琶灵巧应答 + 曲项琵琶/古瑟/拍板歌板酒肆律动
//!    - 0:20.0–0:33.0 B段·胡旋对吹（120 BPM）：觱篥大唇压滑音微醺领奏与双管羌笛西域拍音对答 + 箜篌/五弦琶音
//!    - 0:33.0–0:46.5 破段·满堂齐奏（128 BPM 催拍）：先对答竞奏、后满堂合奏高潮，干脆酒肆收煞

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::channel_strip::{ChannelStrip, ChannelStripParams, FilterParams, HpfParams};
use yeban_dsp::compressor::{Compressor, CompressorParams};
use yeban_dsp::coupled_strings::{
    CoupledGuqinEngine, CoupledTangKonghouEngine, CoupledTangQuxiangPipaEngine,
    CoupledTangSeEngine, CoupledTangWuxianPipaEngine, TANG_QUXIANG_OPEN_FREQS,
};
use yeban_dsp::coupled_winds::{
    CoupledTangBiliEngine, CoupledTangHengdiEngine, CoupledTangQiangdiEngine, JetWindControl,
    SuonaControl,
};
use yeban_dsp::delay::{Delay, DelayParams};
use yeban_dsp::exciter::{Exciter, ExciterParams};
use yeban_dsp::limiter::{Limiter, LimiterParams};
use yeban_dsp::reverb::{Reverb, ReverbKind, ReverbParams};
use yeban_dsp::shaping::EqParams;
use yeban_dsp::tang_percussion::{TangGebanEngine, TangPaibanEngine};
use yeban_dsp::tape::{TapeParams, TapeSaturation};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn midi_to_hz(m: f32) -> f32 {
    440.0 * 2.0_f32.powf((m - 69.0) / 12.0)
}

fn write_stereo_wav(path: &Path, left: &[f32], right: &[f32]) {
    assert_eq!(left.len(), right.len());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create output dir");
    }
    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let num_frames = left.len();
    let data_bytes = (num_frames * 4) as u32;
    let riff_size = 36 + data_bytes;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    w.write_all(&2u16.to_le_bytes()).unwrap(); // 2 channels (Stereo)
    w.write_all(&(FS as u32).to_le_bytes()).unwrap();
    w.write_all(&((FS * 4) as u32).to_le_bytes()).unwrap(); // byte rate
    w.write_all(&4u16.to_le_bytes()).unwrap(); // block align
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for (&l, &r) in left.iter().zip(right.iter()) {
        let ql = (l.clamp(-0.98, 0.98) * 32767.0).round() as i16;
        let qr = (r.clamp(-0.98, 0.98) * 32767.0).round() as i16;
        w.write_all(&ql.to_le_bytes()).unwrap();
        w.write_all(&qr.to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

/// 等功率声相排布（Constant-Power Pan + 微量自然双耳时间差 ITD <= 0.29ms + 多总线独立发送）
/// pan: -1.0 = 极左, 0.0 = 正中, +1.0 = 极右
#[allow(clippy::too_many_arguments)]
fn route_stem_to_buses(
    dry_l: &mut [f32],
    dry_r: &mut [f32],
    room_send_l: &mut [f32],
    room_send_r: &mut [f32],
    hall_send_l: &mut [f32],
    hall_send_r: &mut [f32],
    delay_send_l: Option<&mut [f32]>,
    delay_send_r: Option<&mut [f32]>,
    stem: &[f32],
    gain: f32,
    pan: f32,
    room_send: f32,
    hall_send: f32,
    delay_send: f32,
) {
    let p = pan.clamp(-1.0, 1.0);
    let theta = (p + 1.0) * std::f32::consts::FRAC_PI_4;
    let gl = theta.cos() * gain;
    let gr = theta.sin() * gain;
    // 微量自然双耳时间差（最大约 0.29 ms = 14 samples，增强方位感且保持良好单声道兼容）
    let itd = (p.abs() * 14.0).round() as usize;
    let delay_l = if p > 0.0 { itd } else { 0 };
    let delay_r = if p < 0.0 { itd } else { 0 };

    let n = stem.len().min(dry_l.len());
    let mut dl_opt = delay_send_l;
    let mut dr_opt = delay_send_r;
    for i in 0..n {
        let sl = if i >= delay_l { stem[i - delay_l] } else { 0.0 };
        let sr = if i >= delay_r { stem[i - delay_r] } else { 0.0 };
        let vl = gl * sl;
        let vr = gr * sr;
        dry_l[i] += vl;
        dry_r[i] += vr;
        room_send_l[i] += vl * room_send;
        room_send_r[i] += vr * room_send;
        hall_send_l[i] += vl * hall_send;
        hall_send_r[i] += vr * hall_send;
        if delay_send > 0.0
            && let (Some(dl), Some(dr)) = (dl_opt.as_deref_mut(), dr_opt.as_deref_mut())
        {
            dl[i] += vl * delay_send;
            dr[i] += vr * delay_send;
        }
    }
}

/// 单轨通道条处理（HPF 低切 + 6 段参量 EQ + 柔膝动态压缩，使用 Yeban 原生 `ChannelStrip`）
fn apply_track_strip(buf: &mut [f32], params: ChannelStripParams) {
    let mut strip = ChannelStrip::new(params, FS_F);
    for chunk in buf.chunks_mut(1024) {
        strip.process_mono(chunk);
    }
}

/// 构造通道条 EQ/HPF/压缩预设辅助函数
#[allow(clippy::too_many_arguments)]
fn make_track_strip(
    hpf_hz: f32,
    low: (f32, f32),
    mid3: (f32, f32, f32),
    mid: (f32, f32, f32),
    mid2: (f32, f32, f32),
    mid4: (f32, f32, f32),
    high: (f32, f32),
    comp: Option<(f32, f32, f32, f32, f32)>, // (thresh_db, ratio, attack_s, release_s, mix)
) -> ChannelStripParams {
    let mut p = ChannelStripParams::DEFAULT;
    p.hpf = HpfParams { freq_hz: hpf_hz };
    p.eq_enabled = true;
    p.eq = EqParams {
        low_gain: low.0,
        low_freq: low.1,
        mid3_gain: mid3.0,
        mid3_freq: mid3.1,
        mid3_q: mid3.2,
        mid_gain: mid.0,
        mid_freq: mid.1,
        mid_q: mid.2,
        mid2_gain: mid2.0,
        mid2_freq: mid2.1,
        mid2_q: mid2.2,
        mid4_gain: mid4.0,
        mid4_freq: mid4.1,
        mid4_q: mid4.2,
        high_gain: high.0,
        high_freq: high.1,
        ..ChannelStripParams::DEFAULT.eq
    };
    p.filter_enabled = false;
    if let Some((th, ratio, atk, rel, mix)) = comp {
        p.compressor_enabled = true;
        p.compressor = CompressorParams {
            threshold_db: th,
            ratio,
            knee_db: 7.0,
            detector_s: 0.008,
            attack_s: atk,
            release_s: rel,
            makeup_db: 0.0,
            mix,
            sidechain_hpf_hz: hpf_hz.clamp(40.0, 220.0),
            hold_s: 0.0,
            auto_makeup: false,
            lookahead_ms: 0.0,
        };
    } else {
        p.compressor_enabled = false;
    }
    p
}

/// 混响/延迟返送总线清洁通道条（低切除浊 + 12 dB/oct 柔和低通防齿音）
fn clean_fx_return(left: &mut [f32], right: &mut [f32], hpf_hz: f32, lpf_hz: f32) {
    let mut p = ChannelStripParams::DEFAULT;
    p.hpf = HpfParams { freq_hz: hpf_hz };
    p.eq_enabled = false;
    p.compressor_enabled = false;
    p.filter_enabled = true;
    p.filter = FilterParams {
        cutoff_hz: lpf_hz,
        resonance: 0.0,
        drive: 0.0,
        slope_db_oct: FilterParams::SLOPE_12,
    };
    let mut strip = ChannelStrip::new(p, FS_F);
    let n = left.len().min(right.len());
    let mut i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        strip.process_stereo(&mut left[i..end], &mut right[i..end]);
        i = end;
    }
}

/// 使用 Yeban 原生 `Reverb`（Room / 8×8 FDN）处理立体声发送总线（100% 湿声返送）
fn process_reverb_send(
    send_l: &[f32],
    send_r: &[f32],
    params: ReverbParams,
    ret_hpf_hz: f32,
    ret_lpf_hz: f32,
) -> (Vec<f32>, Vec<f32>) {
    let mut rev = Reverb::new();
    rev.set_sample_rate(FS_F);
    rev.set_params(params);
    let mut l = send_l.to_vec();
    let mut r = send_r.to_vec();
    let n = l.len().min(r.len());
    let mut i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        rev.process(&mut l[i..end], &mut r[i..end]);
        i = end;
    }
    clean_fx_return(&mut l, &mut r, ret_hpf_hz, ret_lpf_hz);
    (l, r)
}

/// 使用 Yeban 原生 `Delay`（乒乓立体声延迟）处理旋律管乐/箜篌发送总线
fn process_delay_send(
    send_l: &[f32],
    send_r: &[f32],
    params: DelayParams,
    ret_hpf_hz: f32,
    ret_lpf_hz: f32,
) -> (Vec<f32>, Vec<f32>) {
    let mut dly = Delay::new();
    dly.configure(FS_F);
    let mut l = send_l.to_vec();
    let mut r = send_r.to_vec();
    let n = l.len().min(r.len());
    let mut i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        dly.process(params, &mut l[i..end], &mut r[i..end]);
        i = end;
    }
    // `Delay::process` 返回干+湿叠加，减去原始发送干声得到纯延迟湿返送
    for k in 0..n {
        l[k] -= send_l[k];
        r[k] -= send_r[k];
    }
    clean_fx_return(&mut l, &mut r, ret_hpf_hz, ret_lpf_hz);
    (l, r)
}

/// 活跃段 RMS 归一化（仅统计有声部分，避免留白拉高噪声）
fn normalize_active_rms(buf: &mut [f32], target_rms_db: f32, max_peak: f32) {
    let mut sum = 0.0_f64;
    let mut cnt = 0usize;
    for &x in buf.iter() {
        if x.abs() > 0.0015 {
            sum += f64::from(x) * f64::from(x);
            cnt += 1;
        }
    }
    if cnt < 64 {
        return;
    }
    let rms = (sum / cnt as f64).sqrt() as f32;
    let target = 10.0_f32.powf(target_rms_db / 20.0);
    let mut g = (target / rms.max(1e-6)).clamp(0.05, 8.0);
    let pk = buf.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
    if pk * g > max_peak {
        g = max_peak / pk;
    }
    for x in buf.iter_mut() {
        *x *= g;
    }
}

/// 立体声总线母带效果链（全部基于 Yeban 原生 DSP）：
/// Bus Glue Compressor → Master ChannelStrip (M/S 宽度 + 低频归中 + 空气棚架) →
/// TapeSaturation (微暖偶次谐波) → Exciter (高频丝韵空气感) →
/// 响度校准 → True-Peak Lookahead Limiter
#[allow(clippy::too_many_arguments)]
fn apply_yeban_master_chain(
    left: &mut [f32],
    right: &mut [f32],
    glue_comp: CompressorParams,
    master_strip: ChannelStripParams,
    tape_params: TapeParams,
    exciter_params: ExciterParams,
    target_rms_db: f32,
    limiter_params: LimiterParams,
) {
    let n = left.len().min(right.len());

    // 1. 立体声总线黏合压缩器
    let mut comp = Compressor::new(glue_comp, FS_F);
    let mut i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        comp.process_stereo(&mut left[i..end], &mut right[i..end]);
        i = end;
    }

    // 2. 母带通道条（M/S 声场微展宽 + 低频 mono-maker + 柔和音色修饰）
    let mut strip = ChannelStrip::new(master_strip, FS_F);
    i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        strip.process_stereo(&mut left[i..end], &mut right[i..end]);
        i = end;
    }

    // 3. 模拟磁带饱和（温润偶次谐波与柔和瞬态凝聚）
    let mut tape = TapeSaturation::default();
    tape.configure(FS_F);
    tape.set_params(tape_params);
    let mut upsampled = vec![0.0_f32; 2048];
    let mut scratch = vec![0.0_f32; 2240];
    i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        tape.process(
            &mut left[i..end],
            &mut right[i..end],
            &mut upsampled,
            &mut scratch,
        );
        i = end;
    }

    // 4. 高频带通谐波激励器（丝弦泛音与空气通透度）
    let mut exc = Exciter::new(FS_F);
    exc.set_params(exciter_params);
    i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        exc.process_stereo(&mut left[i..end], &mut right[i..end]);
        i = end;
    }

    // 5. 联合立体声响度校准（在真峰值限幅前对齐目标 RMS，保留声像平衡）
    let mut sum = 0.0_f64;
    let mut cnt = 0usize;
    for k in 0..n {
        let m = left[k].abs().max(right[k].abs());
        if m > 0.0015 {
            sum += 0.5
                * (f64::from(left[k]) * f64::from(left[k])
                    + f64::from(right[k]) * f64::from(right[k]));
            cnt += 1;
        }
    }
    if cnt >= 64 {
        let rms = (sum / cnt as f64).sqrt() as f32;
        let target = 10.0_f32.powf(target_rms_db / 20.0);
        let g = (target / rms.max(1e-6)).clamp(0.15, 4.5);
        for k in 0..n {
            left[k] *= g;
            right[k] *= g;
        }
    }

    // 6. 真峰值前瞻母带限幅器（4x 真峰值检测，零削波）
    let mut lim: Limiter = Limiter::with_config(limiter_params.config(FS_F));
    i = 0;
    while i < n {
        let end = (i + 1024).min(n);
        lim.process_stereo(&mut left[i..end], &mut right[i..end]);
        i = end;
    }

    // 7. 极短首尾防爆音淡入淡出
    let fade_in = (0.015 * FS_F) as usize;
    let fade_out = (0.25 * FS_F) as usize;
    for k in 0..fade_in.min(n) {
        let w = k as f32 / fade_in as f32;
        left[k] *= w;
        right[k] *= w;
    }
    for k in 0..fade_out.min(n) {
        let w = k as f32 / fade_out as f32;
        left[n - 1 - k] *= w;
        right[n - 1 - k] *= w;
    }
}

fn spectral_report_stereo(label: &str, left: &[f32], right: &[f32]) {
    let n = left.len();
    let e_l: f64 = left.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    let e_r: f64 = right.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    let rms_l_db = 20.0 * (e_l / n as f64).sqrt().max(1e-12).log10();
    let rms_r_db = 20.0 * (e_r / n as f64).sqrt().max(1e-12).log10();
    let pk_l = left.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
    let pk_r = right.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
    let dot: f64 = left
        .iter()
        .zip(right.iter())
        .map(|(&l, &r)| f64::from(l) * f64::from(r))
        .sum();
    let corr = dot / (e_l * e_r).sqrt().max(1e-12);

    let mut lp450 = 0.0_f32;
    let mut lp2200 = 0.0_f32;
    let a1 = 1.0 - (-2.0 * std::f32::consts::PI * 450.0 / FS_F).exp();
    let a2 = 1.0 - (-2.0 * std::f32::consts::PI * 2200.0 / FS_F).exp();
    let (mut e_tot, mut e_lo, mut e_mid, mut e_hi) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    for (&l, &r) in left.iter().zip(right.iter()) {
        let v = 0.5 * (l + r);
        lp450 += a1 * (v - lp450);
        lp2200 += a2 * (v - lp2200);
        let mid = lp2200 - lp450;
        let hi = v - lp2200;
        e_tot += f64::from(v * v);
        e_lo += f64::from(lp450 * lp450);
        e_mid += f64::from(mid * mid);
        e_hi += f64::from(hi * hi);
    }
    println!(
        "{label:32} | L/R={rms_l_db:5.1}/{rms_r_db:5.1} dBFS | Pk={:.3}/{:.3} | Corr={corr:+.2} | Lo={:4.1}% Mid={:4.1}% Hi={:4.1}%",
        pk_l,
        pk_r,
        100.0 * e_lo / e_tot.max(1e-12),
        100.0 * e_mid / e_tot.max(1e-12),
        100.0 * e_hi / e_tot.max(1e-12),
    );
}

// ============================================================================
// 曲目一：《琴瑟和鸣》 — 古琴 × 唐代二十五弦古瑟（约 38.5 秒）
// 调式：D 宫/徵雅正五声（D - E - G - A - B）
// ============================================================================

#[derive(Clone, Copy)]
enum GuqinEv {
    Open(f32, f32),     // midi, vel (散音)
    Pressed(f32, f32),  // midi, vel (按音)
    Slide(f32, f32),    // target_midi, glide_s (走手音/绰注)
    Harmonic(f32, f32), // midi, vel (泛音)
}

#[derive(Clone, Copy)]
enum SeEv {
    Single(f32, f32),  // midi, vel
    OctPair(f32, f32), // bass_midi, vel (双手八度撮音)
}

fn render_qin_se_heming() -> (Vec<f32>, Vec<f32>) {
    let dur_s = 38.5_f32;
    let total = (dur_s * FS_F) as usize;

    let mut qin_events: Vec<(f32, GuqinEv)> = Vec::new();
    // ---------- 第一段：散起（0:00 - 0:09.6）----------
    let mut se_events: Vec<(f32, SeEv)> = vec![
        (0.20, SeEv::OctPair(38.0, 0.90)), // D2 + D3
        (1.15, SeEv::Single(45.0, 0.72)),  // A2
        (1.65, SeEv::Single(50.0, 0.76)),  // D3
        (2.15, SeEv::Single(52.0, 0.74)),  // E3
        (2.65, SeEv::Single(57.0, 0.78)),  // A3
    ];

    qin_events.push((3.10, GuqinEv::Open(50.0, 0.88))); // D3 散音
    qin_events.push((4.20, GuqinEv::Pressed(52.0, 0.82))); // E3 按音
    qin_events.push((4.60, GuqinEv::Slide(55.0, 0.32))); // -> G3 走手音
    qin_events.push((5.45, GuqinEv::Pressed(57.0, 0.86))); // A3
    qin_events.push((6.05, GuqinEv::Slide(55.0, 0.28))); // -> G3 微落

    se_events.push((4.25, SeEv::OctPair(43.0, 0.78))); // G2 + G3
    se_events.push((6.45, SeEv::OctPair(45.0, 0.82))); // A2 + A3
    se_events.push((7.35, SeEv::Single(52.0, 0.72))); // E3
    se_events.push((7.85, SeEv::Single(50.0, 0.76))); // D3

    qin_events.push((7.10, GuqinEv::Pressed(52.0, 0.80))); // E3
    qin_events.push((7.65, GuqinEv::Slide(50.0, 0.26))); // -> D3
    qin_events.push((8.45, GuqinEv::Open(45.0, 0.86))); // A2 散音

    // ---------- 第二段：合韵主题（0:09.6 - 0:24.8，约 68 BPM，拍长 0.88s）----------
    let b = 0.88_f32;
    let t0 = 9.60_f32;

    // 乐句 1
    se_events.push((t0, SeEv::OctPair(38.0, 0.86))); // D2+D3
    se_events.push((t0 + 1.0 * b, SeEv::Single(57.0, 0.66))); // A3
    se_events.push((t0 + 2.0 * b, SeEv::OctPair(43.0, 0.80))); // G2+G3
    se_events.push((t0 + 3.0 * b, SeEv::Single(59.0, 0.68))); // B3

    qin_events.push((t0 + 0.05, GuqinEv::Open(62.0, 0.90))); // D4
    qin_events.push((t0 + 1.00 * b, GuqinEv::Pressed(64.0, 0.88))); // E4
    qin_events.push((t0 + 1.50 * b, GuqinEv::Slide(67.0, 0.24))); // -> G4
    qin_events.push((t0 + 2.10 * b, GuqinEv::Pressed(69.0, 0.92))); // A4
    qin_events.push((t0 + 3.25 * b, GuqinEv::Pressed(67.0, 0.82))); // G4

    // 乐句 2
    let t1 = t0 + 4.0 * b;
    se_events.push((t1, SeEv::OctPair(45.0, 0.82))); // A2+A3
    se_events.push((t1 + 1.0 * b, SeEv::Single(52.0, 0.68))); // E3
    se_events.push((t1 + 1.5 * b, SeEv::Single(57.0, 0.70))); // A3
    se_events.push((t1 + 2.0 * b, SeEv::OctPair(38.0, 0.84))); // D2+D3
    se_events.push((t1 + 3.0 * b, SeEv::Single(50.0, 0.70))); // D3
    se_events.push((t1 + 3.5 * b, SeEv::Single(55.0, 0.68))); // G3

    qin_events.push((t1 + 0.02, GuqinEv::Pressed(64.0, 0.88))); // E4
    qin_events.push((t1 + 0.75 * b, GuqinEv::Slide(62.0, 0.22))); // -> D4
    qin_events.push((t1 + 1.65 * b, GuqinEv::Pressed(59.0, 0.86))); // B3
    qin_events.push((t1 + 2.20 * b, GuqinEv::Open(57.0, 0.90))); // A3 散音

    // 乐句 3
    let t2 = t1 + 4.0 * b;
    se_events.push((t2, SeEv::OctPair(43.0, 0.84))); // G2+G3
    se_events.push((t2 + 0.5 * b, SeEv::Single(55.0, 0.68))); // G3
    se_events.push((t2 + 1.0 * b, SeEv::Single(59.0, 0.72))); // B3
    se_events.push((t2 + 2.0 * b, SeEv::OctPair(45.0, 0.84))); // A2+A3
    se_events.push((t2 + 2.5 * b, SeEv::Single(57.0, 0.70))); // A3
    se_events.push((t2 + 3.0 * b, SeEv::Single(62.0, 0.72))); // D4

    qin_events.push((t2 + 0.04, GuqinEv::Pressed(67.0, 0.90))); // G4
    qin_events.push((t2 + 0.90 * b, GuqinEv::Pressed(69.0, 0.92))); // A4
    qin_events.push((t2 + 1.45 * b, GuqinEv::Slide(71.0, 0.22))); // -> B4
    qin_events.push((t2 + 2.15 * b, GuqinEv::Pressed(69.0, 0.90))); // A4
    qin_events.push((t2 + 3.05 * b, GuqinEv::Pressed(67.0, 0.86))); // G4
    qin_events.push((t2 + 3.55 * b, GuqinEv::Slide(64.0, 0.24))); // -> E4

    // 乐句 4
    let t3 = t2 + 4.0 * b;
    se_events.push((t3, SeEv::OctPair(47.0, 0.78))); // B2+B3
    se_events.push((t3 + 1.0 * b, SeEv::Single(57.0, 0.70))); // A3
    se_events.push((t3 + 2.0 * b, SeEv::OctPair(45.0, 0.82))); // A2+A3
    se_events.push((t3 + 3.0 * b, SeEv::OctPair(38.0, 0.88))); // D2+D3

    qin_events.push((t3 + 0.04, GuqinEv::Pressed(62.0, 0.90))); // D4
    qin_events.push((t3 + 1.05 * b, GuqinEv::Pressed(59.0, 0.84))); // B3
    qin_events.push((t3 + 1.65 * b, GuqinEv::Slide(57.0, 0.25))); // -> A3
    qin_events.push((t3 + 2.65 * b, GuqinEv::Open(50.0, 0.90))); // D3 散音

    // ---------- 第三段：泛音清韵与归寂（0:24.8 - 0:38.5）----------
    let t4 = 24.80_f32;
    qin_events.push((t4 + 0.00, GuqinEv::Harmonic(74.0, 0.90))); // D5 泛音
    qin_events.push((t4 + 0.78, GuqinEv::Harmonic(69.0, 0.86))); // A4 泛音
    qin_events.push((t4 + 1.56, GuqinEv::Harmonic(67.0, 0.84))); // G4 泛音
    qin_events.push((t4 + 2.34, GuqinEv::Harmonic(64.0, 0.86))); // E4 泛音
    qin_events.push((t4 + 3.20, GuqinEv::Harmonic(62.0, 0.92))); // D4 泛音

    se_events.push((t4 + 1.50, SeEv::Single(50.0, 0.66))); // D3
    se_events.push((t4 + 2.05, SeEv::Single(57.0, 0.68))); // A3
    se_events.push((t4 + 2.60, SeEv::Single(59.0, 0.68))); // B3
    se_events.push((t4 + 3.18, SeEv::OctPair(38.0, 0.78))); // D2+D3

    let t5 = t4 + 4.40;
    qin_events.push((t5 + 0.00, GuqinEv::Harmonic(69.0, 0.86))); // A4
    qin_events.push((t5 + 0.72, GuqinEv::Harmonic(71.0, 0.84))); // B4
    qin_events.push((t5 + 1.48, GuqinEv::Harmonic(74.0, 0.92))); // D5
    qin_events.push((t5 + 2.45, GuqinEv::Harmonic(69.0, 0.86))); // A4

    se_events.push((t5 + 0.45, SeEv::OctPair(43.0, 0.76))); // G2+G3
    se_events.push((t5 + 1.85, SeEv::OctPair(45.0, 0.80))); // A2+A3
    se_events.push((t5 + 2.85, SeEv::Single(52.0, 0.68))); // E3

    let t6 = 32.50_f32;
    qin_events.push((t6 + 0.00, GuqinEv::Pressed(52.0, 0.80))); // E3 按音
    qin_events.push((t6 + 0.45, GuqinEv::Slide(50.0, 0.35))); // -> D3 缓滑归宫
    se_events.push((t6 + 1.15, SeEv::OctPair(38.0, 0.88))); // D2+D3 庄重收尾
    qin_events.push((t6 + 1.35, GuqinEv::Harmonic(62.0, 0.88))); // D4 泛音清响
    se_events.push((t6 + 1.95, SeEv::Single(57.0, 0.60))); // A3 轻泛余音
    qin_events.push((t6 + 2.45, GuqinEv::Harmonic(74.0, 0.78))); // D5 高八度余韵

    qin_events.sort_by(|a, b| a.0.total_cmp(&b.0));
    se_events.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut qin_eng = CoupledGuqinEngine::new(FS_F);
    let mut se_eng = CoupledTangSeEngine::new(FS_F);
    let mut qin_buf = vec![0.0_f32; total];
    let mut se_buf = vec![0.0_f32; total];

    let mut qi = 0usize;
    let mut si = 0usize;
    for i in 0..total {
        let t = i as f32 / FS_F;
        while qi < qin_events.len() && t >= qin_events[qi].0 {
            match qin_events[qi].1 {
                GuqinEv::Open(m, v) => qin_eng.pluck(midi_to_hz(m), v, false),
                GuqinEv::Pressed(m, v) => qin_eng.pluck(midi_to_hz(m), v, true),
                GuqinEv::Slide(m, g) => qin_eng.slide_to(midi_to_hz(m), g),
                GuqinEv::Harmonic(m, v) => qin_eng.pluck_harmonic(midi_to_hz(m), v),
            }
            qi += 1;
        }
        while si < se_events.len() && t >= se_events[si].0 {
            match se_events[si].1 {
                SeEv::Single(m, v) => se_eng.pluck(midi_to_hz(m), v),
                SeEv::OctPair(m, v) => se_eng.pluck_octave_pair(midi_to_hz(m), v),
            }
            si += 1;
        }
        let (ql, qr) = qin_eng.process_sample();
        let (sl, sr) = se_eng.process_sample();
        qin_buf[i] = 0.5 * (ql + qr);
        se_buf[i] = 0.5 * (sl + sr);
    }

    // 古琴偏左前（-0.36）凸显清雅主唱，古瑟偏右稍后（+0.36）浑厚丝韵呼应
    normalize_active_rms(&mut qin_buf, -17.5, 0.85);
    normalize_active_rms(&mut se_buf, -19.5, 0.85);

    // 1. 分轨通道条（HPF + 6段参量 EQ + 柔膝轻压缩）
    apply_track_strip(
        &mut qin_buf,
        make_track_strip(
            55.0,
            (1.2, 120.0),
            (-1.5, 360.0, 1.3),
            (1.4, 1350.0, 0.9),
            (0.6, 2800.0, 1.0),
            (0.0, 5000.0, 1.2),
            (1.6, 5200.0),
            Some((-18.0, 1.8, 0.024, 0.160, 0.45)),
        ),
    );
    apply_track_strip(
        &mut se_buf,
        make_track_strip(
            65.0,
            (0.8, 150.0),
            (-2.0, 420.0, 1.2),
            (-0.6, 1100.0, 1.0),
            (1.6, 2600.0, 1.1),
            (0.5, 4800.0, 1.2),
            (1.8, 6500.0),
            Some((-19.0, 2.0, 0.018, 0.140, 0.45)),
        ),
    );

    // 预留 1.5 秒让 FDN 雅室余韵自然散尽
    let out_len = total + (1.5 * FS_F) as usize;
    let mut dry_l = vec![0.0_f32; out_len];
    let mut dry_r = vec![0.0_f32; out_len];
    let mut room_send_l = vec![0.0_f32; out_len];
    let mut room_send_r = vec![0.0_f32; out_len];
    let mut hall_send_l = vec![0.0_f32; out_len];
    let mut hall_send_r = vec![0.0_f32; out_len];

    // 2. 声相排布与双混响发送（古琴左前、古瑟右稍后）
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        None,
        None,
        &qin_buf,
        0.88,
        -0.38,
        0.78,
        0.62,
        0.0,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        None,
        None,
        &se_buf,
        0.74,
        0.38,
        0.92,
        0.85,
        0.0,
    );

    // 3. 双混响并联：近场木质雅室 Room + 高密度 8×8 FDN 丝滑厅堂（带轻微自闪避）
    let (room_l, room_r) = process_reverb_send(
        &room_send_l,
        &room_send_r,
        ReverbParams {
            kind: ReverbKind::Room,
            size: 0.42,
            decay_s: 0.72,
            damp: 0.48,
            mix: 1.0,
            width: 0.88,
            predelay: 0.012,
            duck: 0.0,
            gate_s: 0.0,
            shimmer: 0.0,
        },
        150.0,
        7800.0,
    );
    let (hall_l, hall_r) = process_reverb_send(
        &hall_send_l,
        &hall_send_r,
        ReverbParams {
            kind: ReverbKind::Fdn,
            size: 0.62,
            decay_s: 1.95,
            damp: 0.44,
            mix: 1.0,
            width: 0.96,
            predelay: 0.028,
            duck: 0.14,
            gate_s: 0.0,
            shimmer: 0.0,
        },
        170.0,
        7200.0,
    );

    let mut mix_l = vec![0.0_f32; out_len];
    let mut mix_r = vec![0.0_f32; out_len];
    for k in 0..out_len {
        mix_l[k] = dry_l[k] + 0.16 * room_l[k] + 0.20 * hall_l[k];
        mix_r[k] = dry_r[k] + 0.16 * room_r[k] + 0.20 * hall_r[k];
    }

    // 4. Yeban 母带效果链（总线黏合压缩 → M/S通道条 → 温润磁带 → 丝韵激励 → 真峰值限幅）
    let glue = CompressorParams {
        threshold_db: -17.0,
        ratio: 1.8,
        knee_db: 8.0,
        detector_s: 0.010,
        attack_s: 0.028,
        release_s: 0.180,
        makeup_db: 0.0,
        mix: 0.55,
        sidechain_hpf_hz: 90.0,
        hold_s: 0.0,
        auto_makeup: false,
        lookahead_ms: 1.0,
    };
    let mut master_strip = ChannelStripParams::DEFAULT;
    master_strip.hpf = HpfParams { freq_hz: 32.0 };
    master_strip.eq_enabled = true;
    master_strip.eq.high_gain = 0.8;
    master_strip.eq.high_freq = 8500.0;
    master_strip.filter_enabled = false;
    master_strip.compressor_enabled = false;
    master_strip.width = 1.06;
    master_strip.mono_below_hz = 115.0;

    let tape = TapeParams {
        drive: 0.14,
        mix: 0.28,
        trim_db: 0.0,
        hf_hz: 16500.0,
        asym: 0.08,
        ..TapeParams::DEFAULT
    };
    let exciter = ExciterParams {
        lo_hz: 3800.0,
        hi_hz: 13000.0,
        drive_db: 4.5,
        asym: 0.18,
        oversample: 1,
        out_lo_hz: 4200.0,
        out_hi_hz: 15000.0,
        mix: 0.10,
        trim_db: 0.0,
        r_delay_ms: 0.0,
        ceiling_db: -0.5,
    };
    let limiter = LimiterParams {
        threshold_db: -1.2,
        ceiling_db: -0.6,
        release_ms: 90.0,
        lookahead: 48.0,
        true_peak: 1.0,
    };

    apply_yeban_master_chain(
        &mut mix_l,
        &mut mix_r,
        glue,
        master_strip,
        tape,
        exciter,
        -16.0,
        limiter,
    );
    (mix_l, mix_r)
}

// ============================================================================
// 曲目二：《长安酒肆曲》 — 全九件唐代乐器酒肆胡旋风（约 46.5 秒）
// 调式：D 燕乐清商 / 西域胡旋调（D - E - F - G - A - C - D）
// ============================================================================

#[derive(Clone, Copy)]
enum QuxiangEv {
    Bachi(f32, f32, bool),      // midi, vel, downstroke
    Str(usize, f32, f32, bool), // str_idx, hz, vel, downstroke
}

#[derive(Clone, Copy)]
enum WuxianEv {
    Finger(f32, f32, usize), // midi, vel, finger_idx
}

#[derive(Clone, Copy)]
enum KonghouEv {
    Pluck(f32, f32),
    Harmonic(f32, f32),
}

#[derive(Clone, Copy)]
struct WindNote {
    start: f32,
    dur: f32,
    midi: f32,
    pressure: f32,
    entry_bend: f32,
    tail_bend: f32,
}

fn push_quxiang_chord(ev: &mut Vec<(f32, QuxiangEv)>, t: f32, vel: f32, downstroke: bool) {
    let step = 0.014_f32;
    for (idx, &hz) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
        let s = if downstroke { idx } else { 3 - idx };
        ev.push((
            t + idx as f32 * step,
            QuxiangEv::Str(s, hz, vel, downstroke),
        ));
    }
}

fn render_changan_jiusi() -> (Vec<f32>, Vec<f32>) {
    let dur_s = 46.5_f32;
    let total = (dur_s * FS_F) as usize;

    let mut paiban_ev: Vec<(f32, f32, bool)> = Vec::new();
    let mut geban_ev: Vec<(f32, f32, bool)> = Vec::new();
    let mut quxiang_ev: Vec<(f32, QuxiangEv)> = Vec::new();
    let mut wuxian_ev: Vec<(f32, WuxianEv)> = Vec::new();
    let mut se_ev: Vec<(f32, SeEv)> = Vec::new();
    let mut konghou_ev: Vec<(f32, KonghouEv)> = Vec::new();
    let mut hengdi_notes: Vec<WindNote> = Vec::new();
    let mut bili_notes: Vec<WindNote> = Vec::new();
    let mut qiangdi_notes: Vec<WindNote> = Vec::new();

    // ========================================================================
    // 0:00 - 0:05.6 开肆迎客
    // ========================================================================
    geban_ev.push((0.20, 0.90, true));
    paiban_ev.push((0.68, 0.95, true));
    push_quxiang_chord(&mut quxiang_ev, 0.70, 0.98, true);
    se_ev.push((0.72, SeEv::OctPair(38.0, 0.90)));

    let intro_arp = [57.0, 60.0, 62.0, 64.0, 67.0, 69.0, 72.0, 74.0];
    for (k, &m) in intro_arp.iter().enumerate() {
        konghou_ev.push((
            1.15 + k as f32 * 0.14,
            KonghouEv::Pluck(m, 0.76 + 0.02 * k as f32),
        ));
    }
    konghou_ev.push((2.42, KonghouEv::Harmonic(74.0, 0.86)));

    quxiang_ev.push((2.80, QuxiangEv::Bachi(62.0, 0.90, true)));
    quxiang_ev.push((3.06, QuxiangEv::Bachi(64.0, 0.82, false)));
    quxiang_ev.push((3.32, QuxiangEv::Bachi(67.0, 0.88, true)));
    quxiang_ev.push((3.58, QuxiangEv::Bachi(69.0, 0.92, true)));

    wuxian_ev.push((3.88, WuxianEv::Finger(74.0, 0.82, 0)));
    wuxian_ev.push((4.10, WuxianEv::Finger(72.0, 0.78, 1)));
    wuxian_ev.push((4.32, WuxianEv::Finger(69.0, 0.82, 2)));
    wuxian_ev.push((4.54, WuxianEv::Finger(67.0, 0.80, 3)));

    paiban_ev.push((4.80, 0.86, true));
    geban_ev.push((5.05, 0.85, false));
    geban_ev.push((5.30, 0.94, true));

    // ========================================================================
    // 0:05.60 - 0:19.84  A段·举杯欢歌（118 BPM, 7 小节 × 4 拍）
    // ========================================================================
    let ba = 60.0 / 118.0;
    let ta = 5.60_f32;
    let bar_bass_a = [38.0_f32, 43.0, 45.0, 38.0, 48.0, 43.0, 45.0];
    for (bar, &bass) in bar_bass_a.iter().enumerate() {
        let bt = ta + (bar * 4) as f32 * ba;
        paiban_ev.push((bt, 0.94, true));
        paiban_ev.push((bt + 2.0 * ba, 0.80, false));
        geban_ev.push((bt + 1.0 * ba, 0.80, false));
        geban_ev.push((bt + 2.5 * ba, 0.72, false));
        geban_ev.push((bt + 3.0 * ba, 0.86, bar % 2 == 1));
        se_ev.push((bt, SeEv::OctPair(bass, 0.84)));
        se_ev.push((bt + 2.0 * ba, SeEv::Single(bass + 12.0, 0.74)));

        if bar % 2 == 0 {
            push_quxiang_chord(&mut quxiang_ev, bt, 0.88, true);
        } else {
            quxiang_ev.push((bt, QuxiangEv::Bachi(bass + 12.0, 0.88, true)));
        }
        quxiang_ev.push((bt + 1.5 * ba, QuxiangEv::Bachi(bass + 19.0, 0.78, false)));
        quxiang_ev.push((bt + 2.0 * ba, QuxiangEv::Bachi(bass + 12.0, 0.82, true)));
        quxiang_ev.push((bt + 3.0 * ba, QuxiangEv::Bachi(bass + 19.0, 0.84, false)));

        let fill_notes = if bar % 2 == 0 {
            [62.0, 67.0, 69.0, 74.0]
        } else {
            [72.0, 69.0, 67.0, 64.0]
        };
        for (k, &note) in fill_notes.iter().enumerate() {
            wuxian_ev.push((
                bt + (2.0 + 0.5 * k as f32) * ba,
                WuxianEv::Finger(note, 0.74, k),
            ));
        }

        if bar % 2 == 1 {
            konghou_ev.push((bt + 0.0 * ba, KonghouEv::Pluck(62.0, 0.72)));
            konghou_ev.push((bt + 0.5 * ba, KonghouEv::Pluck(67.0, 0.74)));
            konghou_ev.push((bt + 1.0 * ba, KonghouEv::Pluck(69.0, 0.78)));
            konghou_ev.push((bt + 1.5 * ba, KonghouEv::Pluck(74.0, 0.80)));
        }
    }

    let hd_melody_a: &[(f32, f32, f32, f32)] = &[
        (0.0, 1.0, 74.0, 0.60),
        (1.0, 0.5, 76.0, 0.58),
        (1.5, 0.5, 79.0, 0.62),
        (2.0, 1.5, 81.0, 0.65),
        (3.5, 0.5, 79.0, 0.58),
        (4.0, 1.0, 76.0, 0.58),
        (5.0, 1.0, 74.0, 0.58),
        (6.0, 1.6, 72.0, 0.56),
        (8.0, 1.0, 74.0, 0.60),
        (9.0, 0.5, 76.0, 0.58),
        (9.5, 0.5, 79.0, 0.62),
        (10.0, 1.0, 76.0, 0.60),
        (11.0, 1.0, 74.0, 0.58),
        (12.0, 1.0, 72.0, 0.58),
        (13.0, 2.2, 69.0, 0.56),
        (16.0, 1.0, 72.0, 0.60),
        (17.0, 0.5, 74.0, 0.62),
        (17.5, 0.5, 76.0, 0.62),
        (18.0, 1.0, 79.0, 0.65),
        (19.0, 1.0, 81.0, 0.66),
        (20.0, 1.0, 79.0, 0.62),
        (21.0, 0.5, 76.0, 0.60),
        (21.5, 0.5, 74.0, 0.60),
        (22.0, 1.5, 76.0, 0.60),
        (24.0, 1.0, 74.0, 0.62),
        (25.0, 0.5, 72.0, 0.58),
        (25.5, 0.5, 69.0, 0.58),
        (26.0, 1.7, 74.0, 0.62),
    ];
    for &(bo, db, m, p) in hd_melody_a {
        hengdi_notes.push(WindNote {
            start: ta + bo * ba,
            dur: db * ba * 0.94,
            midi: m,
            pressure: p,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }

    // ========================================================================
    // 0:20.00 - 0:33.00  B段·胡旋对吹（120 BPM, 26 拍）
    // ========================================================================
    let bb = 0.50_f32;
    let tb = 20.00_f32;
    let bar_bass_b = [38.0_f32, 41.0, 43.0, 45.0, 38.0, 45.0];
    for (bar, &bass) in bar_bass_b.iter().enumerate() {
        let bt = tb + (bar * 4) as f32 * bb;
        paiban_ev.push((bt, 0.92, true));
        paiban_ev.push((bt + 1.5 * bb, 0.74, false));
        paiban_ev.push((bt + 2.5 * bb, 0.80, false));
        geban_ev.push((bt + 1.0 * bb, 0.78, false));
        geban_ev.push((bt + 3.0 * bb, 0.86, bar % 2 == 1));
        se_ev.push((bt, SeEv::OctPair(bass, 0.80)));

        quxiang_ev.push((bt, QuxiangEv::Bachi(bass + 12.0, 0.78, true)));
        quxiang_ev.push((bt + 2.0 * bb, QuxiangEv::Bachi(bass + 19.0, 0.72, false)));

        let arp = [62.0, 65.0, 69.0, 72.0, 74.0, 72.0, 69.0, 65.0];
        for (k, &note) in arp.iter().enumerate() {
            let kt = bt + k as f32 * 0.5 * bb;
            if k % 2 == 0 {
                konghou_ev.push((kt, KonghouEv::Pluck(note, 0.72)));
            } else {
                wuxian_ev.push((kt, WuxianEv::Finger(note, 0.70, k % 5)));
            }
        }
    }
    let t_b_fill = tb + 24.0 * bb;
    paiban_ev.push((t_b_fill, 0.92, true));
    geban_ev.push((t_b_fill + 0.5 * bb, 0.88, true));
    paiban_ev.push((t_b_fill + 1.0 * bb, 0.96, true));
    geban_ev.push((t_b_fill + 1.5 * bb, 0.96, true));
    push_quxiang_chord(&mut quxiang_ev, t_b_fill + 1.0 * bb, 0.94, true);

    let bili_p1: &[(f32, f32, f32, f32, f32)] = &[
        (0.0, 1.4, 62.0, -0.65, 0.0),
        (1.5, 0.9, 65.0, -0.35, 0.0),
        (2.5, 1.3, 69.0, -0.50, -0.25),
    ];
    for &(bo, db, m, eb, tbend) in bili_p1 {
        bili_notes.push(WindNote {
            start: tb + bo * bb,
            dur: db * bb,
            midi: m,
            pressure: 0.76,
            entry_bend: eb,
            tail_bend: tbend,
        });
    }

    let qd_p1: &[(f32, f32, f32)] = &[
        (4.0, 1.0, 69.0),
        (5.0, 0.5, 72.0),
        (5.5, 1.2, 74.0),
        (6.8, 1.0, 72.0),
    ];
    for &(bo, db, m) in qd_p1 {
        qiangdi_notes.push(WindNote {
            start: tb + bo * bb,
            dur: db * bb,
            midi: m,
            pressure: 0.74,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }

    let bili_p2: &[(f32, f32, f32, f32, f32)] = &[
        (8.0, 1.1, 67.0, -0.45, 0.0),
        (9.2, 0.9, 65.0, -0.25, 0.0),
        (10.2, 0.8, 64.0, 0.0, -0.20),
        (11.0, 1.0, 62.0, -0.45, -0.35),
    ];
    for &(bo, db, m, eb, tbend) in bili_p2 {
        bili_notes.push(WindNote {
            start: tb + bo * bb,
            dur: db * bb,
            midi: m,
            pressure: 0.76,
            entry_bend: eb,
            tail_bend: tbend,
        });
    }

    let qd_p2: &[(f32, f32, f32)] = &[
        (12.0, 0.9, 72.0),
        (13.0, 0.8, 69.0),
        (13.9, 0.8, 67.0),
        (14.8, 1.1, 69.0),
    ];
    for &(bo, db, m) in qd_p2 {
        qiangdi_notes.push(WindNote {
            start: tb + bo * bb,
            dur: db * bb,
            midi: m,
            pressure: 0.74,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }

    let bili_p3: &[(f32, f32, f32, f32, f32)] = &[
        (16.0, 1.2, 69.0, -0.55, 0.0),
        (17.3, 0.9, 67.0, 0.0, -0.20),
        (20.0, 1.0, 65.0, -0.40, 0.0),
        (21.1, 1.0, 67.0, -0.30, 0.0),
        (22.2, 1.6, 69.0, -0.50, 0.0),
    ];
    for &(bo, db, m, eb, tbend) in bili_p3 {
        bili_notes.push(WindNote {
            start: tb + bo * bb,
            dur: db * bb,
            midi: m,
            pressure: 0.78,
            entry_bend: eb,
            tail_bend: tbend,
        });
    }
    let qd_p3: &[(f32, f32, f32)] = &[(18.2, 0.8, 72.0), (19.0, 1.0, 74.0), (22.2, 1.7, 74.0)];
    for &(bo, db, m) in qd_p3 {
        qiangdi_notes.push(WindNote {
            start: tb + bo * bb,
            dur: db * bb,
            midi: m,
            pressure: 0.76,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }

    // ========================================================================
    // 0:33.00 - 0:46.50  破段·满堂齐奏（128 BPM 催拍, 6 小节 + 尾音）
    // 层次分明：先 2 小节横笛清亮催拍，接 2 小节觱篥+羌笛热烈呼应，最后 2 小节满堂合奏高潮
    // ========================================================================
    let bc = 60.0 / 128.0;
    let tc = 33.00_f32;
    let bar_bass_c = [38.0_f32, 43.0, 48.0, 45.0, 38.0, 45.0];
    for (bar, &bass) in bar_bass_c.iter().enumerate() {
        let bt = tc + (bar * 4) as f32 * bc;
        paiban_ev.push((bt, 0.98, true));
        paiban_ev.push((bt + 2.0 * bc, 0.90, true));
        geban_ev.push((bt + 1.0 * bc, 0.86, false));
        geban_ev.push((bt + 1.5 * bc, 0.78, false));
        geban_ev.push((bt + 3.0 * bc, 0.92, true));
        se_ev.push((bt, SeEv::OctPair(bass, 0.90)));
        se_ev.push((bt + 2.0 * bc, SeEv::OctPair(bass, 0.80)));

        push_quxiang_chord(&mut quxiang_ev, bt, 0.94, true);
        push_quxiang_chord(&mut quxiang_ev, bt + 2.0 * bc, 0.86, false);
        quxiang_ev.push((bt + 3.0 * bc, QuxiangEv::Bachi(bass + 19.0, 0.88, true)));

        // 五弦琵琶保持四拍灵巧切分，留出中高频呼吸空间
        let run = [62.0, 67.0, 69.0, 74.0];
        for (k, &note) in run.iter().enumerate() {
            wuxian_ev.push((bt + (0.5 + k as f32) * bc, WuxianEv::Finger(note, 0.76, k)));
        }

        // 竖箜篌在每小节第 1 拍轻盈扫起
        let kh = [62.0, 67.0, 69.0, 74.0];
        for (k, &m) in kh.iter().enumerate() {
            konghou_ev.push((bt + k as f32 * 0.25 * bc, KonghouEv::Pluck(m, 0.74)));
        }
    }

    // 破段前 2 小节（拍 0..8）：唐横笛清亮急奏领跑
    let hd_c1: &[(f32, f32, f32)] = &[
        (0.0, 1.0, 74.0),
        (1.0, 0.5, 76.0),
        (1.5, 0.5, 79.0),
        (2.0, 1.0, 81.0),
        (3.0, 1.0, 79.0),
        (4.0, 1.0, 76.0),
        (5.0, 0.5, 74.0),
        (5.5, 0.5, 76.0),
        (6.0, 1.8, 79.0),
    ];
    for &(bo, db, m) in hd_c1 {
        hengdi_notes.push(WindNote {
            start: tc + bo * bc,
            dur: db * bc * 0.92,
            midi: m,
            pressure: 0.64,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }

    // 破段中 2 小节（拍 8..16）：觱篥 + 双管羌笛西域热潮接力（无重叠泥泞）
    let bili_c2: &[(f32, f32, f32)] = &[
        (8.0, 1.0, 65.0),  // F4
        (9.0, 1.0, 67.0),  // G4
        (10.0, 1.8, 69.0), // A4
        (12.0, 1.0, 67.0), // G4
        (13.0, 1.0, 64.0), // E4
        (14.0, 1.8, 62.0), // D4
    ];
    for &(bo, db, m) in bili_c2 {
        bili_notes.push(WindNote {
            start: tc + bo * bc,
            dur: db * bc * 0.92,
            midi: m,
            pressure: 0.74,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }
    let qd_c2: &[(f32, f32, f32)] = &[
        (10.0, 1.8, 74.0), // D5 五度叠应
        (14.0, 1.8, 69.0), // A4
    ];
    for &(bo, db, m) in qd_c2 {
        qiangdi_notes.push(WindNote {
            start: tc + bo * bc,
            dur: db * bc * 0.92,
            midi: m,
            pressure: 0.72,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }

    // 破段末 2 小节（拍 16..24）：全管乐满堂合奏高潮（清晰八度与五度和声，无滑音拖拍）
    let climax_final: &[(f32, f32, f32)] = &[
        (16.0, 0.5, 74.0),
        (16.5, 0.5, 76.0),
        (17.0, 0.5, 79.0),
        (17.5, 0.5, 81.0),
        (18.0, 1.0, 81.0),
        (19.0, 1.0, 79.0),
        (20.0, 1.0, 76.0),
        (21.0, 1.0, 74.0),
        (22.0, 1.8, 74.0),
    ];
    for &(bo, db, m) in climax_final {
        hengdi_notes.push(WindNote {
            start: tc + bo * bc,
            dur: db * bc * 0.92,
            midi: m,
            pressure: 0.66,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }
    // 觱篥在末 2 小节以稳健四分/二分音符八度托底（避免快音拥挤）
    let bili_final: &[(f32, f32, f32)] = &[
        (16.0, 1.8, 62.0), // D4
        (18.0, 1.8, 69.0), // A4
        (20.0, 1.8, 64.0), // E4
        (22.0, 1.8, 62.0), // D4
    ];
    for &(bo, db, m) in bili_final {
        bili_notes.push(WindNote {
            start: tc + bo * bc,
            dur: db * bc * 0.92,
            midi: m,
            pressure: 0.72,
            entry_bend: 0.0,
            tail_bend: 0.0,
        });
    }
    // 羌笛在最高点与收束点闪亮叠入
    qiangdi_notes.push(WindNote {
        start: tc + 18.0 * bc,
        dur: 1.8 * bc,
        midi: 74.0, // D5
        pressure: 0.72,
        entry_bend: 0.0,
        tail_bend: 0.0,
    });
    qiangdi_notes.push(WindNote {
        start: tc + 22.0 * bc,
        dur: 1.8 * bc,
        midi: 74.0, // D5
        pressure: 0.74,
        entry_bend: 0.0,
        tail_bend: 0.0,
    });

    // 干脆利落的酒肆收煞（Da - da - DA!）
    let t_end = tc + 24.0 * bc;
    paiban_ev.push((t_end, 0.94, true));
    geban_ev.push((t_end + 0.22, 0.92, false));
    paiban_ev.push((t_end + 0.45, 1.06, true));
    geban_ev.push((t_end + 0.45, 1.02, true));

    quxiang_ev.push((t_end, QuxiangEv::Bachi(69.0, 0.92, true)));
    quxiang_ev.push((t_end + 0.22, QuxiangEv::Bachi(64.0, 0.88, false)));
    push_quxiang_chord(&mut quxiang_ev, t_end + 0.45, 1.04, true);

    se_ev.push((t_end + 0.45, SeEv::OctPair(38.0, 0.95)));
    wuxian_ev.push((t_end + 0.45, WuxianEv::Finger(74.0, 0.92, 0)));
    konghou_ev.push((t_end + 0.50, KonghouEv::Pluck(69.0, 0.82)));
    konghou_ev.push((t_end + 0.62, KonghouEv::Pluck(74.0, 0.86)));
    konghou_ev.push((t_end + 0.76, KonghouEv::Harmonic(74.0, 0.92)));

    paiban_ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    geban_ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    quxiang_ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    wuxian_ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    se_ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    konghou_ev.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut pb_buf = vec![0.0_f32; total];
    let mut gb_buf = vec![0.0_f32; total];
    let mut qx_buf = vec![0.0_f32; total];
    let mut wx_buf = vec![0.0_f32; total];
    let mut se_buf = vec![0.0_f32; total];
    let mut kh_buf = vec![0.0_f32; total];
    let mut hd_buf = vec![0.0_f32; total];
    let mut bl_buf = vec![0.0_f32; total];
    let mut qd_buf = vec![0.0_f32; total];

    let mut pb_eng = TangPaibanEngine::new(FS_F);
    let mut gb_eng = TangGebanEngine::new(FS_F);
    let mut qx_eng = CoupledTangQuxiangPipaEngine::new(FS_F);
    let mut wx_eng = CoupledTangWuxianPipaEngine::new(FS_F);
    let mut se_eng = CoupledTangSeEngine::new(FS_F);
    let mut kh_eng = CoupledTangKonghouEngine::new(FS_F);
    let mut hd_eng = CoupledTangHengdiEngine::new(FS_F);
    let mut bl_eng = CoupledTangBiliEngine::new(FS_F);
    let mut qd_eng = CoupledTangQiangdiEngine::new(FS_F);

    let (mut ipb, mut igb, mut iqx, mut iwx, mut ise, mut ikh) = (0, 0, 0, 0, 0, 0);

    for i in 0..total {
        let t = i as f32 / FS_F;

        while ipb < paiban_ev.len() && t >= paiban_ev[ipb].0 {
            pb_eng.strike_accent(paiban_ev[ipb].1, paiban_ev[ipb].2);
            ipb += 1;
        }
        while igb < geban_ev.len() && t >= geban_ev[igb].0 {
            if geban_ev[igb].2 {
                gb_eng.strike_double(geban_ev[igb].1);
            } else {
                gb_eng.strike(geban_ev[igb].1);
            }
            igb += 1;
        }
        while iqx < quxiang_ev.len() && t >= quxiang_ev[iqx].0 {
            match quxiang_ev[iqx].1 {
                QuxiangEv::Bachi(m, v, d) => qx_eng.pluck_bachi(midi_to_hz(m), v, d),
                QuxiangEv::Str(s, hz, v, d) => qx_eng.pluck_string(s, hz, v, d),
            }
            iqx += 1;
        }
        while iwx < wuxian_ev.len() && t >= wuxian_ev[iwx].0 {
            let WuxianEv::Finger(m, v, fi) = wuxian_ev[iwx].1;
            wx_eng.pluck_finger(midi_to_hz(m), v, fi);
            iwx += 1;
        }
        while ise < se_ev.len() && t >= se_ev[ise].0 {
            match se_ev[ise].1 {
                SeEv::Single(m, v) => se_eng.pluck(midi_to_hz(m), v),
                SeEv::OctPair(m, v) => se_eng.pluck_octave_pair(midi_to_hz(m), v),
            }
            ise += 1;
        }
        while ikh < konghou_ev.len() && t >= konghou_ev[ikh].0 {
            match konghou_ev[ikh].1 {
                KonghouEv::Pluck(m, v) => kh_eng.pluck(midi_to_hz(m), v),
                KonghouEv::Harmonic(m, v) => kh_eng.pluck_harmonic(midi_to_hz(m), v),
            }
            ikh += 1;
        }

        let mut hd_ctrl = JetWindControl::default();
        for n in &hengdi_notes {
            if t >= n.start && t <= n.start + n.dur {
                let age = t - n.start;
                let rem = n.start + n.dur - t;
                let env = (age / 0.055).min(1.0) * (rem / 0.075).min(1.0);
                let vib = if age > 0.16 {
                    ((age - 0.16) / 0.22).min(1.0) * (2.0 * std::f32::consts::PI * 5.4 * age).sin()
                } else {
                    0.0
                };
                hd_ctrl.breath_pressure = n.pressure * env * (1.0 + 0.04 * vib);
                hd_ctrl.target_hz = midi_to_hz(n.midi) * (1.0 + 0.004 * vib);
                hd_ctrl.embouchure_tightness = 0.48;
                hd_ctrl.tongue_valve = if age < 0.014 { 0.62 } else { 0.0 };
                break;
            }
        }

        let mut bl_ctrl = SuonaControl::default();
        for n in &bili_notes {
            if t >= n.start && t < n.start + n.dur {
                let u = (t - n.start) / n.dur;
                let env = (u / 0.12).min(1.0) * ((1.0 - u) / 0.14).min(1.0);
                let vib = ((t - n.start - 0.22) / 0.20).clamp(0.0, 1.0)
                    * (2.0 * std::f32::consts::PI * 5.2 * t).sin();
                let ec = if u < 0.28 {
                    n.entry_bend * (1.0 - u / 0.28).powi(2)
                } else {
                    0.0
                };
                let tc_b = if u > 0.72 {
                    n.tail_bend * ((u - 0.72) / 0.28).powi(2)
                } else {
                    0.0
                };
                bl_ctrl.breath_pressure = n.pressure * env * (1.0 + 0.04 * vib);
                bl_ctrl.fingering_hz = midi_to_hz(n.midi + 0.10 * vib);
                bl_ctrl.lip_bend = ec + tc_b;
                bl_ctrl.vocal_formant_hz = 840.0;
                break;
            }
        }

        let mut qd_ctrl = SuonaControl::default();
        for n in &qiangdi_notes {
            if t >= n.start && t < n.start + n.dur {
                let u = (t - n.start) / n.dur;
                let env = (u / 0.10).min(1.0) * ((1.0 - u) / 0.12).min(1.0);
                let vib = ((t - n.start - 0.20) / 0.20).clamp(0.0, 1.0)
                    * (2.0 * std::f32::consts::PI * 5.6 * t).sin();
                qd_ctrl.breath_pressure = n.pressure * env * (1.0 + 0.035 * vib);
                qd_ctrl.fingering_hz = midi_to_hz(n.midi + 0.08 * vib);
                qd_ctrl.vocal_formant_hz = 980.0;
                break;
            }
        }

        let (l, r) = pb_eng.process_sample();
        pb_buf[i] = 0.5 * (l + r);
        let (l, r) = gb_eng.process_sample();
        gb_buf[i] = 0.5 * (l + r);
        let (l, r) = qx_eng.process_sample();
        qx_buf[i] = 0.5 * (l + r);
        let (l, r) = wx_eng.process_sample();
        wx_buf[i] = 0.5 * (l + r);
        let (l, r) = se_eng.process_sample();
        se_buf[i] = 0.5 * (l + r);
        let (l, r) = kh_eng.process_sample();
        kh_buf[i] = 0.5 * (l + r);
        let (l, r) = hd_eng.tick(&hd_ctrl);
        hd_buf[i] = 0.5 * (l + r);
        let (l, r) = bl_eng.tick(&bl_ctrl);
        bl_buf[i] = 0.5 * (l + r);
        let (l, r) = qd_eng.tick(&qd_ctrl);
        qd_buf[i] = 0.5 * (l + r);
    }

    normalize_active_rms(&mut pb_buf, -18.0, 0.85);
    normalize_active_rms(&mut gb_buf, -19.0, 0.85);
    normalize_active_rms(&mut qx_buf, -18.0, 0.85);
    normalize_active_rms(&mut wx_buf, -19.5, 0.85);
    normalize_active_rms(&mut se_buf, -19.0, 0.85);
    normalize_active_rms(&mut kh_buf, -19.5, 0.85);
    normalize_active_rms(&mut hd_buf, -17.0, 0.85);
    normalize_active_rms(&mut bl_buf, -17.6, 0.85);
    normalize_active_rms(&mut qd_buf, -18.0, 0.85);

    // 1. 全九件乐器独立通道条（精准频段分工 EQ + HPF + 动态控制）
    apply_track_strip(
        &mut pb_buf,
        make_track_strip(
            180.0,
            (0.0, 200.0),
            (-1.5, 600.0, 1.2),
            (0.5, 1400.0, 1.0),
            (2.0, 2800.0, 1.1),
            (0.0, 5000.0, 1.2),
            (0.8, 6500.0),
            Some((-16.0, 2.4, 0.016, 0.085, 0.50)),
        ),
    );
    apply_track_strip(
        &mut gb_buf,
        make_track_strip(
            240.0,
            (0.0, 200.0),
            (-1.0, 650.0, 1.2),
            (0.0, 1400.0, 1.0),
            (1.6, 3600.0, 1.2),
            (0.0, 5200.0, 1.2),
            (1.0, 7000.0),
            Some((-17.0, 2.2, 0.014, 0.080, 0.45)),
        ),
    );
    apply_track_strip(
        &mut se_buf,
        make_track_strip(
            65.0,
            (1.4, 140.0),
            (-2.4, 420.0, 1.1),
            (-1.6, 1200.0, 1.0),
            (0.8, 2800.0, 1.1),
            (0.0, 5000.0, 1.2),
            (1.0, 6500.0),
            Some((-18.0, 2.2, 0.020, 0.130, 0.50)),
        ),
    );
    apply_track_strip(
        &mut qx_buf,
        make_track_strip(
            105.0,
            (0.8, 200.0),
            (-1.8, 480.0, 1.2),
            (0.4, 1100.0, 1.0),
            (2.2, 2400.0, 1.1),
            (-0.6, 4800.0, 1.3),
            (1.0, 7000.0),
            Some((-16.5, 2.2, 0.014, 0.105, 0.55)),
        ),
    );
    apply_track_strip(
        &mut wx_buf,
        make_track_strip(
            140.0,
            (0.0, 200.0),
            (-1.5, 520.0, 1.2),
            (0.0, 1200.0, 1.0),
            (1.8, 3200.0, 1.1),
            (0.0, 5200.0, 1.2),
            (1.4, 6500.0),
            Some((-18.0, 2.0, 0.015, 0.110, 0.45)),
        ),
    );
    apply_track_strip(
        &mut kh_buf,
        make_track_strip(
            130.0,
            (0.0, 200.0),
            (-2.0, 450.0, 1.2),
            (-0.6, 1100.0, 1.0),
            (1.2, 3400.0, 1.1),
            (0.6, 5400.0, 1.2),
            (2.2, 7500.0),
            Some((-18.5, 2.0, 0.016, 0.130, 0.45)),
        ),
    );
    apply_track_strip(
        &mut hd_buf,
        make_track_strip(
            260.0,
            (0.0, 200.0),
            (-1.5, 550.0, 1.2),
            (1.4, 1800.0, 1.0),
            (0.6, 3200.0, 1.1),
            (-0.8, 4800.0, 1.4),
            (1.5, 6200.0),
            Some((-16.0, 2.2, 0.012, 0.110, 0.50)),
        ),
    );
    apply_track_strip(
        &mut bl_buf,
        make_track_strip(
            170.0,
            (0.0, 200.0),
            (-1.4, 450.0, 1.2),
            (1.6, 1150.0, 1.0),
            (0.4, 2400.0, 1.1),
            (-1.5, 4200.0, 1.5),
            (0.6, 7500.0),
            Some((-16.0, 2.6, 0.010, 0.120, 0.55)),
        ),
    );
    apply_track_strip(
        &mut qd_buf,
        make_track_strip(
            240.0,
            (0.0, 200.0),
            (-1.2, 520.0, 1.2),
            (1.2, 1500.0, 1.0),
            (0.4, 2900.0, 1.1),
            (-1.2, 4800.0, 1.4),
            (1.2, 7000.0),
            Some((-16.5, 2.2, 0.012, 0.115, 0.50)),
        ),
    );

    // 预留 1.2 秒收尾余韵
    let out_len = total + (1.2 * FS_F) as usize;
    let mut dry_l = vec![0.0_f32; out_len];
    let mut dry_r = vec![0.0_f32; out_len];
    let mut room_send_l = vec![0.0_f32; out_len];
    let mut room_send_r = vec![0.0_f32; out_len];
    let mut hall_send_l = vec![0.0_f32; out_len];
    let mut hall_send_r = vec![0.0_f32; out_len];
    let mut dly_send_l = vec![0.0_f32; out_len];
    let mut dly_send_r = vec![0.0_f32; out_len];

    // 2. 长安酒肆燕乐乐队立体声舞台排布（左—中—右 + 三路空间发送）
    // 中后排底座与节奏：拍板略偏左、歌板略偏右、古瑟左中偏后（不进延迟，保持节拍紧实）
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &pb_buf,
        0.39,
        -0.12,
        0.72,
        0.42,
        0.0,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &gb_buf,
        0.33,
        0.16,
        0.76,
        0.48,
        0.0,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &se_buf,
        0.44,
        -0.24,
        0.85,
        0.78,
        0.0,
    );

    // 左右拨弦两翼：四弦曲项琵琶左翼 × 五弦直项琵琶右翼问答 + 竖箜篌右外侧稍后（箜篌轻送乒乓延迟）
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &qx_buf,
        0.50,
        -0.60,
        0.82,
        0.62,
        0.0,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &wx_buf,
        0.40,
        0.58,
        0.82,
        0.68,
        0.14,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &kh_buf,
        0.38,
        0.74,
        0.92,
        0.92,
        0.32,
    );

    // 前排管乐三绝：横笛左前 × 觱篥正中核心 × 双管羌笛右前（轻送八分音符乒乓回声）
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &hd_buf,
        0.58,
        -0.40,
        0.78,
        0.75,
        0.24,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &bl_buf,
        0.50,
        0.04,
        0.75,
        0.72,
        0.22,
    );
    route_stem_to_buses(
        &mut dry_l,
        &mut dry_r,
        &mut room_send_l,
        &mut room_send_r,
        &mut hall_send_l,
        &mut hall_send_r,
        Some(&mut dly_send_l),
        Some(&mut dly_send_r),
        &qd_buf,
        0.45,
        0.42,
        0.82,
        0.78,
        0.26,
    );

    // 3. 三路空间效果总线：酒肆木楼 Room + 自闪避 FDN Hall + 旋律乒乓 Delay
    let (room_l, room_r) = process_reverb_send(
        &room_send_l,
        &room_send_r,
        ReverbParams {
            kind: ReverbKind::Room,
            size: 0.44,
            decay_s: 0.78,
            damp: 0.50,
            mix: 1.0,
            width: 0.86,
            predelay: 0.011,
            duck: 0.0,
            gate_s: 0.0,
            shimmer: 0.0,
        },
        180.0,
        7400.0,
    );
    let (hall_l, hall_r) = process_reverb_send(
        &hall_send_l,
        &hall_send_r,
        ReverbParams {
            kind: ReverbKind::Fdn,
            size: 0.56,
            decay_s: 1.48,
            damp: 0.48,
            mix: 1.0,
            width: 0.94,
            predelay: 0.022,
            duck: 0.20,
            gate_s: 0.0,
            shimmer: 0.0,
        },
        200.0,
        6800.0,
    );
    let (dly_l, dly_r) = process_delay_send(
        &dly_send_l,
        &dly_send_r,
        DelayParams {
            time_s: 0.254, // 约 118 BPM 八分音符乒乓回声
            feedback: 0.16,
            mix: 1.0,
            damp: 0.58,
            ping_pong: true,
            output_db: 0.0,
            ceiling_db: -0.5,
        },
        260.0,
        5400.0,
    );

    let mut mix_l = vec![0.0_f32; out_len];
    let mut mix_r = vec![0.0_f32; out_len];
    for k in 0..out_len {
        mix_l[k] = dry_l[k] + 0.14 * room_l[k] + 0.14 * hall_l[k] + 0.085 * dly_l[k];
        mix_r[k] = dry_r[k] + 0.14 * room_r[k] + 0.14 * hall_r[k] + 0.085 * dly_r[k];
    }

    // 4. Yeban 母带效果链（总线黏合压缩 → M/S通道条 → 模拟磁带 → 空气激励 → 真峰值限幅）
    let glue = CompressorParams {
        threshold_db: -15.5,
        ratio: 2.2,
        knee_db: 6.0,
        detector_s: 0.008,
        attack_s: 0.020,
        release_s: 0.130,
        makeup_db: 0.0,
        mix: 0.60,
        sidechain_hpf_hz: 110.0,
        hold_s: 0.0,
        auto_makeup: false,
        lookahead_ms: 1.0,
    };
    let mut master_strip = ChannelStripParams::DEFAULT;
    master_strip.hpf = HpfParams { freq_hz: 36.0 };
    master_strip.eq_enabled = true;
    master_strip.eq.low_gain = 0.8;
    master_strip.eq.low_freq = 120.0;
    master_strip.eq.high_gain = 0.9;
    master_strip.eq.high_freq = 8000.0;
    master_strip.filter_enabled = false;
    master_strip.compressor_enabled = false;
    master_strip.width = 1.08;
    master_strip.mono_below_hz = 125.0;

    let tape = TapeParams {
        drive: 0.20,
        mix: 0.34,
        trim_db: 0.0,
        hf_hz: 15800.0,
        asym: 0.12,
        ..TapeParams::DEFAULT
    };
    let exciter = ExciterParams {
        lo_hz: 3400.0,
        hi_hz: 12500.0,
        drive_db: 5.5,
        asym: 0.22,
        oversample: 1,
        out_lo_hz: 3800.0,
        out_hi_hz: 14800.0,
        mix: 0.12,
        trim_db: 0.0,
        r_delay_ms: 0.0,
        ceiling_db: -0.5,
    };
    let limiter = LimiterParams {
        threshold_db: -1.2,
        ceiling_db: -0.5,
        release_ms: 75.0,
        lookahead: 48.0,
        true_peak: 1.0,
    };

    apply_yeban_master_chain(
        &mut mix_l,
        &mut mix_r,
        glue,
        master_strip,
        tape,
        exciter,
        -15.0,
        limiter,
    );
    (mix_l, mix_r)
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");

    let (qs_l, qs_r) = render_qin_se_heming();
    let qin_se_path = out_dir.join("qin_se_heming_master.wav");
    write_stereo_wav(&qin_se_path, &qs_l, &qs_r);
    spectral_report_stereo("《琴瑟和鸣》 Master FX Stereo (40.0s)", &qs_l, &qs_r);
    println!("Saved: {}", qin_se_path.display());

    let (js_l, js_r) = render_changan_jiusi();
    let jiusi_path = out_dir.join("changan_jiusi_tang_master.wav");
    write_stereo_wav(&jiusi_path, &js_l, &js_r);
    spectral_report_stereo("《长安酒肆曲》 Master FX Stereo (47.7s)", &js_l, &js_r);
    println!("Saved: {}", jiusi_path.display());
}
