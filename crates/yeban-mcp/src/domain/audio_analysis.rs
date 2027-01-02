//! REQ-09 预检分级诊断与 REQ-10 参考音频分析 / 声部匹配 / 母带对照工具。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_decode::{DecodeError, DecodeOptions, PcmBudget, decode_bytes};
use yeban_model::{AssetHash, AutomationTarget, Op, YebanProjectV1};
use yeban_render::loudness::GatedLoudness;
use yeban_render::mastering::{
    CodecQualityTarget, MasterLoudness, TruePeakOversampling, evaluate_all_codec_headrooms,
};

use super::embed_samples;
use super::error::Fault;

/// 默认 6 段频谱边界（Hz）：0–60, 60–250, 250–1k, 1k–4k, 4k–8k, 8k–16k。
pub const DEFAULT_BAND_EDGES_HZ: [f64; 7] = [0.0, 60.0, 250.0, 1_000.0, 4_000.0, 8_000.0, 16_000.0];

/// 诊断音频直达输入（analyze / compare / align）在读前预检的字节上限。
/// 与其它磁盘音频输入入口（导入/OTCP/内嵌样本）保持同一 512 MiB 预算；
/// 仅管读取阶段，FIFO/设备/目录/套接字在 open 前即拒绝。
const MAX_DIAGNOSTIC_AUDIO_BYTES: u64 = 512 * 1024 * 1024;

/// 诊断音频解码后交织 f32 PCM 的字节上限（T-FIX-2020851）。
/// 输入 cap 内的低位深/高压缩文件可数倍放大：512 MiB 8-bit 单声道 WAV
/// 解码为 2 GiB f32，16-bit 立体声再叠加解交织 L/R，compare 两文件并行
/// 分析再翻倍——只有时长预算时小内存机器直接 OOM 杀 MCP 进程。
/// 256 MiB 与 ARA 单会话 PCM 预算同一口径（ara_decode_budget）：
/// 48 kHz 立体声约 11.6 分钟、96 kHz 立体声约 5.8 分钟，超限响亮拒绝，
/// 不静默截断分析结果。
const MAX_DIAGNOSTIC_PCM_BYTES: u64 = 256 * 1024 * 1024;

/// 诊断直达音频的解码选项：输入字节与解码后 PCM 双预算，
/// 声道/采样率/时长闸门保持解码层默认。
fn diagnostic_decode_options() -> DecodeOptions {
    DecodeOptions {
        budget: PcmBudget {
            max_input_bytes: MAX_DIAGNOSTIC_AUDIO_BYTES,
            max_pcm_bytes: MAX_DIAGNOSTIC_PCM_BYTES,
            ..PcmBudget::default()
        },
        ..DecodeOptions::default()
    }
}

/// 立体声共享系数的二阶 Butterworth 低通滤波器（用于 6 段频谱能量分解）。
struct StereoBiquadLp {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
}

impl StereoBiquadLp {
    fn new(cutoff_hz: f64, sample_rate: f64) -> Self {
        let fc = cutoff_hz.clamp(10.0, sample_rate * 0.45);
        let k = (std::f64::consts::PI * fc / sample_rate).tan();
        let k2 = k * k;
        let norm = 1.0 / (1.0 + std::f64::consts::SQRT_2 * k + k2);
        Self {
            b0: k2 * norm,
            b1: 2.0 * k2 * norm,
            b2: k2 * norm,
            a1: 2.0 * (k2 - 1.0) * norm,
            a2: (1.0 - std::f64::consts::SQRT_2 * k + k2) * norm,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    #[inline]
    fn tick_stereo(&mut self, xl: f64, xr: f64) -> (f64, f64) {
        let yl = self.b0 * xl + self.z1_l;
        self.z1_l = self.b1 * xl - self.a1 * yl + self.z2_l;
        self.z2_l = self.b2 * xl - self.a2 * yl;
        let yr = self.b0 * xr + self.z1_r;
        self.z1_r = self.b1 * xr - self.a1 * yr + self.z2_r;
        self.z2_r = self.b2 * xr - self.a2 * yr;
        (yl, yr)
    }
}

/// 单个频段分析读数。
#[derive(Clone, Debug)]
pub struct BandEnergy {
    /// 频段标签（如 `"60-250Hz"`）。
    pub label: String,
    /// 下限频率（Hz）。
    pub lo_hz: f64,
    /// 上限频率（Hz）。
    pub hi_hz: f64,
    /// 占总能量的百分比（0..=100）。
    pub ratio_pct: f64,
    /// 该频段 RMS 电平（dBFS）。
    pub db: f64,
}

/// 单份音频文件的完整分析读数（REQ-10）。
#[derive(Clone, Debug)]
pub struct AudioAnalysis {
    /// 音频时长（秒）。
    pub duration_sec: f64,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: u16,
    /// ITU-R BS.1770-4 综合响度（LUFS）。
    pub lufs: Option<f32>,
    /// 全程 RMS（dBFS）。
    pub rms_db: f64,
    /// 仅 active 段 RMS（窗口 > -45 dBFS，dBFS）。
    pub active_rms_db: Option<f64>,
    /// 样本峰值（dBFS）。
    pub sample_peak_db: f64,
    /// 4x 插值真峰值（dBTP）。
    pub true_peak_db: f64,
    /// 峰值因数 `samplePeakDb - rmsDb`（dB）。
    pub crest_db: f64,
    /// 分频段能量占比与电平。
    pub bands: Vec<BandEnergy>,
    /// 左右声道 DC 偏移 / 相位兼容性实测读数。
    pub dc_metrics: super::render::StereoDcMetrics,
}

impl AudioAnalysis {
    /// 生成 FLAC / AAC 256 / MP3 320 / Opus 160 四格式转码防削波余量报告数组。
    #[must_use]
    pub fn codec_headroom_values(&self) -> Vec<Value> {
        let loudness = MasterLoudness {
            integrated_lufs: self.lufs.unwrap_or(f32::NEG_INFINITY),
            loudness_range_lu: None,
            max_momentary_lufs: f32::NEG_INFINITY,
            max_short_term_lufs: f32::NEG_INFINITY,
            true_peak_dbtp: self.true_peak_db as f32,
            oversampling: TruePeakOversampling::Eight,
        };
        evaluate_all_codec_headrooms(&loudness)
            .into_iter()
            .map(|r| {
                let target_id = match r.target {
                    CodecQualityTarget::LosslessFlac => "lossless_flac",
                    CodecQualityTarget::Aac256 => "aac_256",
                    CodecQualityTarget::Mp3320 => "mp3_320",
                    CodecQualityTarget::Opus160 => "opus_160",
                };
                json!({
                    "target": target_id,
                    "effectiveBandwidthHz": r.target.effective_bandwidth_hz(),
                    "recommendedMaxDbtp": round3(f64::from(r.recommended_max_dbtp)),
                    "headroomMarginDb": round3(f64::from(r.headroom_margin_db)),
                    "clippingRisk": r.clipping_risk,
                    "recommendation": r.recommendation,
                })
            })
            .collect()
    }

    /// 转为 MCP 响应 JSON。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let bands: Vec<Value> = self
            .bands
            .iter()
            .map(|b| {
                json!({
                    "label": b.label,
                    "loHz": b.lo_hz,
                    "hiHz": b.hi_hz,
                    "ratioPct": round3(b.ratio_pct),
                    "db": round3(b.db),
                })
            })
            .collect();
        let dc_abs = self
            .dc_metrics
            .dc_left
            .abs()
            .max(self.dc_metrics.dc_right.abs());
        json!({
            "durationSec": round3(self.duration_sec),
            "sampleRate": self.sample_rate,
            "channels": self.channels,
            "lufs": self.lufs.map(|v| round3(f64::from(v))),
            "rmsDb": round3(self.rms_db),
            "activeRmsDb": self.active_rms_db.map(round3),
            "samplePeakDb": round3(self.sample_peak_db),
            "truePeakDb": round3(self.true_peak_db),
            "crestDb": round3(self.crest_db),
            "bands": bands,
            "dcOffsetLeft": round3(self.dc_metrics.dc_left),
            "dcOffsetRight": round3(self.dc_metrics.dc_right),
            "dcOffsetDb": round3(lin_to_db(dc_abs)),
            "stereoCorrelation": self.dc_metrics.correlation.map(round3),
            "monoSumPeakDb": round3(self.dc_metrics.mono_sum_peak_db),
            "monoSumRmsDb": round3(self.dc_metrics.mono_sum_rms_db),
            "warnings": super::render::dc_phase_warnings(&self.dc_metrics),
            "codecHeadroom": self.codec_headroom_values(),
        })
    }
}

fn round3(v: f64) -> f64 {
    if v.is_finite() {
        (v * 1000.0).round() / 1000.0
    } else {
        -120.0
    }
}

fn lin_to_db(x: f64) -> f64 {
    if x > 1.0e-12 {
        20.0 * x.log10()
    } else {
        -120.0
    }
}

/// 4 点三次 Hermite 过采样（4x）估计单声道真峰值。
///
/// 4 点三次 Hermite 在 `t ∈ {0.25, 0.5, 0.75}` 上的最大基函数 L1 范数为 `1.25`（`t = 0.5`），
/// 因此当窗口 4 样本最大绝对值 `<= peak / 1.25` 时不可能超过当前峰值，可直接剪枝（逐位等价）。
fn estimate_true_peak(samples: &[f32]) -> f64 {
    let mut peak_f32 = 0.0_f32;
    for &s in samples {
        let a = s.abs();
        if a > peak_f32 {
            peak_f32 = a;
        }
    }
    let mut peak = f64::from(peak_f32);
    if samples.len() < 4 || peak == 0.0 {
        return peak;
    }
    // 略小于 1 / 1.25 = 0.8，为浮点舍入留安全余量保证逐位一致
    let mut prune_thresh = (peak * 0.799_999_9) as f32;
    for w in samples.windows(4) {
        let m01 = w[0].abs().max(w[1].abs());
        let m23 = w[2].abs().max(w[3].abs());
        if m01.max(m23) <= prune_thresh {
            continue;
        }
        let y0 = f64::from(w[0]);
        let y1 = f64::from(w[1]);
        let y2 = f64::from(w[2]);
        let y3 = f64::from(w[3]);
        let c0 = y1;
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        for t in [0.25_f64, 0.5_f64, 0.75_f64] {
            let v = (((c3 * t + c2) * t + c1) * t + c0).abs();
            if v > peak {
                peak = v;
                prune_thresh = (peak * 0.799_999_9) as f32;
            }
        }
    }
    peak
}

/// 将交错样本解交织后执行完整音频分析（单声道零拷贝复用同一切片，双声道 `as_chunks::<2>()`）。
fn analyze_interleaved(
    sample_rate: u32,
    channels: u16,
    samples: &[f32],
    custom_edges: Option<&[f64]>,
) -> AudioAnalysis {
    let ch = channels.max(1) as usize;
    if ch == 1 {
        return analyze_stereo_buffers(sample_rate, channels, samples, samples, custom_edges);
    }
    let frames = samples.len() / ch;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    if ch == 2 {
        for &[l, r] in samples.as_chunks::<2>().0 {
            left.push(l);
            right.push(r);
        }
    } else {
        for frame in samples.chunks_exact(ch) {
            left.push(frame[0]);
            right.push(frame[1]);
        }
    }
    analyze_stereo_buffers(sample_rate, channels, &left, &right, custom_edges)
}

/// 读取并分析单个 WAV/FLAC/OGG/AIFF 文件（REQ-10 `analyze`）。
pub fn analyze_audio_file(
    path: &Path,
    custom_edges: Option<&[f64]>,
) -> Result<AudioAnalysis, Fault> {
    let bytes = super::store::read_bounded(path, MAX_DIAGNOSTIC_AUDIO_BYTES, "音频输入")?;
    let decoded = decode_bytes(&bytes, &diagnostic_decode_options()).map_err(|err| match err {
        DecodeError::Budget(violation) => Fault::invalid_param(
            format!(
                "音频文件 {} 超出诊断解码预算 (PcmBudget): {violation}；诊断分析的解码后 PCM 上限 {MAX_DIAGNOSTIC_PCM_BYTES} 字节，请先截取片段或降采样后再分析",
                path.display()
            ),
            json!({
                "reason": "pcmBudgetExceeded",
                "path": path.display().to_string(),
                "maxInputBytes": MAX_DIAGNOSTIC_AUDIO_BYTES,
                "maxPcmBytes": MAX_DIAGNOSTIC_PCM_BYTES,
                "budgetDetail": format!("{violation:?}"),
                "stateChanged": false,
            }),
        ),
        other => {
            Fault::invalid_param_msg(format!("解码音频文件 {} 失败: {other}", path.display()))
        }
    })?;
    // 解码完成即释放输入字节：分析阶段只驻留 PCM + 解交织 L/R，
    // 不与最长 512 MiB 的原始文件字节叠加。
    drop(bytes);
    let sr = decoded.sample_rate().max(1);
    let ch_u16 = decoded.channels();
    // T-FIX-2021028：分析/对照/参考匹配只实现 1–2 声道口径；>2 声道不得静默
    // 截断为前两声道（后置声道有声会被报成 -120 dB 假静音并误导 match 校准）。
    if ch_u16 > 2 {
        return Err(Fault::invalid_param(
            format!(
                "诊断音频分析仅支持 1–2 声道，实际 {ch_u16} 声道（{}）；拒绝静默忽略后置声道，请先下混为单声道/立体声再分析",
                path.display()
            ),
            json!({
                "reason": "unsupportedChannelLayout",
                "path": path.display().to_string(),
                "channels": ch_u16,
                "supported": [1, 2],
                "stateChanged": false,
                "hint": "export_diagnostics 的 analyze/compare/match 及母带对齐只支持 1–2 声道，>2 声道不会被截断为前两声道；请先下混后再调用",
            }),
        ));
    }
    Ok(analyze_interleaved(
        sr,
        ch_u16,
        decoded.samples(),
        custom_edges,
    ))
}

/// 对内存立体声缓冲执行完整音频分析。
#[must_use]
pub fn analyze_stereo_buffers(
    sample_rate: u32,
    channels: u16,
    left: &[f32],
    right: &[f32],
    custom_edges: Option<&[f64]>,
) -> AudioAnalysis {
    let frames = left.len().min(right.len());
    let sr_f = f64::from(sample_rate.max(1));
    let duration_sec = frames as f64 / sr_f;

    // 单遍融合全局 RMS、样本峰值与 50 ms 活跃段 RMS（> -45 dBFS）
    let win = ((sr_f * 0.05).round() as usize).max(1);
    let active_thresh_sq = 10.0_f64.powf(-45.0 / 10.0);
    let mut sum_sq = 0.0_f64;
    let mut sample_peak_f32 = 0.0_f32;
    let mut active_sq = 0.0_f64;
    let mut active_frames = 0usize;
    for (lw, rw) in left[..frames].chunks(win).zip(right[..frames].chunks(win)) {
        let mut w_sq = 0.0_f64;
        for (&ls, &rs) in lw.iter().zip(rw.iter()) {
            let la = ls.abs();
            let ra = rs.abs();
            if la > sample_peak_f32 {
                sample_peak_f32 = la;
            }
            if ra > sample_peak_f32 {
                sample_peak_f32 = ra;
            }
            let l = f64::from(ls);
            let r = f64::from(rs);
            w_sq += l * l + r * r;
        }
        let half_w_sq = 0.5 * w_sq;
        sum_sq += half_w_sq;
        let w_len = lw.len();
        if half_w_sq >= active_thresh_sq * w_len as f64 {
            active_sq += half_w_sq;
            active_frames += w_len;
        }
    }
    let rms = if frames > 0 {
        (sum_sq / frames as f64).sqrt()
    } else {
        0.0
    };
    let rms_db = lin_to_db(rms);
    let sample_peak_db = lin_to_db(f64::from(sample_peak_f32));
    let true_peak = estimate_true_peak(&left[..frames]).max(estimate_true_peak(&right[..frames]));
    let true_peak_db = lin_to_db(true_peak);
    let crest_db = sample_peak_db - rms_db;
    let active_rms_db = if active_frames > 0 {
        Some(lin_to_db((active_sq / active_frames as f64).sqrt()))
    } else {
        None
    };

    let lufs =
        GatedLoudness::integrated_stereo_at(sample_rate as f32, &left[..frames], &right[..frames])
            .filter(|v| v.is_finite());

    // 6-band (or custom) energy decomposition using cascaded Butterworth LP filters
    // 零拷贝切片引用 + 按截止频率切分活跃滤波段与直通段，消除逐样本 Option 分支
    let edges: &[f64] = custom_edges
        .filter(|e| e.len() >= 2)
        .unwrap_or(&DEFAULT_BAND_EDGES_HZ);
    let num_bands = edges.len() - 1;
    let cutoff_limit = sr_f * 0.45;
    let mut active_lps: Vec<StereoBiquadLp> = Vec::with_capacity(num_bands);
    let mut active_indices: Vec<usize> = Vec::with_capacity(num_bands);
    let mut first_passthrough: Option<usize> = None;
    for b in 0..num_bands {
        let hi = edges[b + 1];
        if hi < cutoff_limit {
            active_lps.push(StereoBiquadLp::new(hi, sr_f));
            active_indices.push(b);
        } else if first_passthrough.is_none() {
            first_passthrough = Some(b);
        }
    }
    let mut band_sq = vec![0.0_f64; num_bands];
    let is_prefix_active = active_indices.len() <= num_bands
        && active_indices.iter().enumerate().all(|(i, &b)| i == b);
    if is_prefix_active {
        let active_n = active_lps.len();
        let has_tail = first_passthrough == Some(active_n);
        for (&ls, &rs) in left[..frames].iter().zip(right[..frames].iter()) {
            let l = f64::from(ls);
            let r = f64::from(rs);
            let mut prev_l = 0.0_f64;
            let mut prev_r = 0.0_f64;
            for (lp, sq) in active_lps.iter_mut().zip(&mut band_sq[..active_n]) {
                let (cur_l, cur_r) = lp.tick_stereo(l, r);
                let bl = cur_l - prev_l;
                let br = cur_r - prev_r;
                *sq += 0.5 * (bl * bl + br * br);
                prev_l = cur_l;
                prev_r = cur_r;
            }
            if has_tail {
                let bl = l - prev_l;
                let br = r - prev_r;
                band_sq[active_n] += 0.5 * (bl * bl + br * br);
            }
        }
    } else {
        let mut lps: Vec<Option<StereoBiquadLp>> = edges[1..]
            .iter()
            .map(|&hi| (hi < cutoff_limit).then(|| StereoBiquadLp::new(hi, sr_f)))
            .collect();
        for (&ls, &rs) in left[..frames].iter().zip(right[..frames].iter()) {
            let l = f64::from(ls);
            let r = f64::from(rs);
            let mut prev_l = 0.0_f64;
            let mut prev_r = 0.0_f64;
            for (lp, sq) in lps.iter_mut().zip(band_sq.iter_mut()) {
                let (cur_l, cur_r) = match lp.as_mut() {
                    Some(f) => f.tick_stereo(l, r),
                    None => (l, r),
                };
                let bl = cur_l - prev_l;
                let br = cur_r - prev_r;
                *sq += 0.5 * (bl * bl + br * br);
                prev_l = cur_l;
                prev_r = cur_r;
            }
        }
    }
    let total_band_sq: f64 = band_sq.iter().sum();
    let mut bands = Vec::with_capacity(num_bands);
    for b in 0..num_bands {
        let lo = edges[b];
        let hi = edges[b + 1];
        let ratio_pct = if total_band_sq > 1.0e-18 {
            100.0 * band_sq[b] / total_band_sq
        } else {
            0.0
        };
        let b_rms = if frames > 0 {
            (band_sq[b] / frames as f64).sqrt()
        } else {
            0.0
        };
        bands.push(BandEnergy {
            label: format!("{:.0}-{:.0}Hz", lo, hi),
            lo_hz: lo,
            hi_hz: hi,
            ratio_pct,
            db: lin_to_db(b_rms),
        });
    }

    let dc_metrics = super::render::stereo_dc_metrics_from_lr(&left[..frames], &right[..frames]);
    AudioAnalysis {
        duration_sec,
        sample_rate,
        channels,
        lufs,
        rms_db,
        active_rms_db,
        sample_peak_db,
        true_peak_db,
        crest_db,
        bands,
        dc_metrics,
    }
}

/// 母带 A/B 对照并生成保守 PEQ 建议（REQ-10 `compare_master`）。
pub fn compare_master_files(
    target_path: &Path,
    reference_path: &Path,
    suggest_peq: bool,
) -> Result<Value, Fault> {
    let (target_res, reference_res) = std::thread::scope(|s| {
        let t_handle = s.spawn(|| analyze_audio_file(target_path, None));
        let r_res = analyze_audio_file(reference_path, None);
        let t_res = t_handle
            .join()
            .unwrap_or_else(|_| Err(Fault::io_msg("target audio analysis thread panicked")));
        (t_res, r_res)
    });
    let target = target_res?;
    let reference = reference_res?;
    let target_silent = target.active_rms_db.is_none() && target.rms_db <= -110.0;
    let reference_silent = reference.active_rms_db.is_none() && reference.rms_db <= -110.0;

    // 显式披露会影响对照结论的输入差异；不静默用不可比读数给建议。
    let mut warnings: Vec<String> = Vec::new();
    let mut mismatches: Vec<Value> = Vec::new();
    if target.sample_rate != reference.sample_rate {
        warnings.push(format!(
            "采样率不匹配：目标 {} Hz，参考 {} Hz；频段对比与响度读数不可直接作为对齐依据",
            target.sample_rate, reference.sample_rate
        ));
        mismatches.push(json!({
            "kind": "sampleRate",
            "target": target.sample_rate,
            "reference": reference.sample_rate,
        }));
    }
    if target.channels != reference.channels {
        warnings.push(format!(
            "声道数不匹配：目标 {} 声道，参考 {} 声道；频段对比与响度读数不可直接作为对齐依据",
            target.channels, reference.channels
        ));
        mismatches.push(json!({
            "kind": "channels",
            "target": target.channels,
            "reference": reference.channels,
        }));
    }
    const DURATION_MISMATCH_TOLERANCE_SEC: f64 = 0.05;
    let duration_diff_sec = (target.duration_sec - reference.duration_sec).abs();
    if duration_diff_sec > DURATION_MISMATCH_TOLERANCE_SEC {
        warnings.push(format!(
            "时长不匹配：目标 {:.3} s，参考 {:.3} s（相差 {:.3} s）；频段占比与响度对照可能不可比",
            target.duration_sec, reference.duration_sec, duration_diff_sec
        ));
        mismatches.push(json!({
            "kind": "duration",
            "targetSec": round3(target.duration_sec),
            "referenceSec": round3(reference.duration_sec),
            "diffSec": round3(duration_diff_sec),
        }));
    }
    if target_silent {
        warnings
            .push("目标音频为静音（无有效活跃段且 RMS <= -110 dBFS），对照结论仅供参考".to_owned());
    }
    if reference_silent {
        warnings
            .push("参考音频为静音（无有效活跃段且 RMS <= -110 dBFS），不生成 PEQ 建议".to_owned());
    }
    let lower_nyquist_hz = f64::from(target.sample_rate.min(reference.sample_rate)) / 2.0;

    let mut band_diffs = Vec::new();
    let mut error_sum_pct = 0.0_f64;
    let mut peq_suggestions = Vec::new();
    let mut suppressed_peq_bands = Vec::new();
    let mut simulated_target_energies: Vec<f64> = Vec::new();
    let mut ref_ratios: Vec<f64> = Vec::new();

    for (tb, rb) in target.bands.iter().zip(reference.bands.iter()) {
        let ratio_diff = tb.ratio_pct - rb.ratio_pct;
        let db_diff = tb.db - rb.db;
        error_sum_pct += ratio_diff.abs();
        ref_ratios.push(rb.ratio_pct);

        // Conservative PEQ suggestion capped to +/- 3.0 dB
        let mut applied_gain_db = 0.0_f64;
        // 静默参考的频段占比没有对标意义，不得据此生成 PEQ 建议假成功。
        if suggest_peq && !reference_silent && db_diff.abs() >= 1.0 && tb.hi_hz <= 16_000.0 {
            let suggested = (-db_diff * 0.6).clamp(-3.0, 3.0);
            let center_hz = if tb.lo_hz <= 1.0 {
                45.0
            } else {
                (tb.lo_hz * tb.hi_hz).sqrt()
            };
            if center_hz >= lower_nyquist_hz || tb.hi_hz > lower_nyquist_hz {
                suppressed_peq_bands.push(json!({
                    "band": tb.label,
                    "freqHz": round3(center_hz),
                    "gainDb": round3(suggested),
                    "reason": format!(
                        "高于较低 Nyquist（{:.1} Hz，目标 {} Hz / 参考 {} Hz 中较低采样率的一半），不生成 PEQ 建议",
                        lower_nyquist_hz, target.sample_rate, reference.sample_rate
                    ),
                }));
            } else {
                applied_gain_db = suggested;
                peq_suggestions.push(json!({
                    "band": tb.label,
                    "freqHz": round3(center_hz),
                    "gainDb": round3(suggested),
                    "q": 0.9,
                    "reason": if suggested > 0.0 { "频段能量低于参考" } else { "频段能量高于参考" },
                    "applyDevice": "eq",
                    "applyParams": {
                        "eq_mid_freq": round3(center_hz),
                        "eq_mid_gain": round3(suggested),
                        "eq_mid_q": 0.9,
                    },
                    "applyHint": "用 insertDevice 装一台 eq，再 setParam 写 applyParams 里的三个参数；多个频段建议用多台 EQ 或 EQ 的其它中频段，peq1_freq 这类名字不被接受",
                }));
            }
        }
        let lin_energy = 10.0_f64.powf((tb.db + applied_gain_db) / 10.0);
        simulated_target_energies.push(lin_energy);

        band_diffs.push(json!({
            "label": tb.label,
            "targetRatioPct": round3(tb.ratio_pct),
            "referenceRatioPct": round3(rb.ratio_pct),
            "ratioDiffPct": round3(ratio_diff),
            "dbDiff": round3(db_diff),
        }));
    }
    if !suppressed_peq_bands.is_empty() {
        let labels: Vec<String> = suppressed_peq_bands
            .iter()
            .filter_map(|b| {
                Some(format!(
                    "{}@{}Hz",
                    b["band"].as_str()?,
                    round3(b["freqHz"].as_f64()?)
                ))
            })
            .collect();
        warnings.push(format!(
            "已抑制 {} 个高于较低 Nyquist ({:.1} Hz) 的 PEQ 建议：{}",
            suppressed_peq_bands.len(),
            lower_nyquist_hz,
            labels.join(", ")
        ));
    }

    let sim_total: f64 = simulated_target_energies.iter().sum();
    let mut predicted_error_sum_pct = 0.0_f64;
    if sim_total > 1.0e-18 {
        for (e, r_pct) in simulated_target_energies.iter().zip(ref_ratios.iter()) {
            let sim_pct = 100.0 * e / sim_total;
            predicted_error_sum_pct += (sim_pct - r_pct).abs();
        }
    }

    let lufs_diff = match (target.lufs, reference.lufs) {
        (Some(t), Some(r)) => Some(round3(f64::from(t - r))),
        _ => None,
    };
    let lufs_diff_reason = if lufs_diff.is_none() {
        Some(match (target.lufs, reference.lufs) {
            (None, None) => "目标与参考均无可测综合响度（LUFS）；可能为静音、时长短于 0.4 s 或采样率不在 BS.1770-4 支持列表".to_owned(),
            (None, Some(_)) => "目标无可测综合响度（LUFS）；可能为静音、时长短于 0.4 s 或采样率不在 BS.1770-4 支持列表".to_owned(),
            (Some(_), None) => "参考无可测综合响度（LUFS）；可能为静音、时长短于 0.4 s 或采样率不在 BS.1770-4 支持列表".to_owned(),
            (Some(_), Some(_)) => unreachable!("Some lufs_diff cannot have a null reason"),
        })
    } else {
        None
    };

    Ok(json!({
        "targetPath": target_path.display().to_string(),
        "referencePath": reference_path.display().to_string(),
        "target": target.to_value(),
        "reference": reference.to_value(),
        "targetSilent": target_silent,
        "referenceSilent": reference_silent,
        "lufsDiffDb": lufs_diff,
        "lufsDiffReason": lufs_diff_reason,
        "peakDiffDb": round3(target.sample_peak_db - reference.sample_peak_db),
        "truePeakDiffDb": round3(target.true_peak_db - reference.true_peak_db),
        "crestDiffDb": round3(target.crest_db - reference.crest_db),
        "bandErrorSumPct": round3(error_sum_pct),
        "predictedBandErrorSumPct": round3(predicted_error_sum_pct),
        "bands": band_diffs,
        "peqSuggestions": peq_suggestions,
        "suppressedPeqBands": suppressed_peq_bands,
        "nyquistLimitHz": round3(lower_nyquist_hz),
        "warnings": warnings,
        "mismatches": mismatches,
        "peqSuggestionModel": {
            "gainCapDb": 3.0,
            "note": "静态频段能量占比模型：±3 dB 保守钳制，误差预测只把增益当作该频段线性能量缩放，未模拟滤波器形状与频段重叠，预测误差仍可能较大",
            "applyHint": "每条建议对应一台 eq 的 eq_mid_freq/eq_mid_gain/eq_mid_q；预测误差仍可能较大，应用后应重跑 compareMaster 复测",
        },
    }))
}

/// 分轨参考目录匹配（REQ-10 `match_reference`）：扫描参考目录中按轨名匹配的 WAV，计算 active RMS 差。
pub fn match_reference_directory(
    project: &YebanProjectV1,
    ref_dir: &Path,
    dry_run: bool,
) -> Result<Value, Fault> {
    if !ref_dir.is_dir() {
        return Err(Fault::invalid_param_msg(format!(
            "参考目录不存在或不是目录: {}",
            ref_dir.display()
        )));
    }
    let mut ref_files: Vec<(String, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(ref_dir).map_err(|err| {
        Fault::io_msg(format!(
            "failed to read reference directory {}: {err}",
            ref_dir.display()
        ))
    })?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && let Some(ext) = p.extension().and_then(|e| e.to_str())
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "flac" | "aiff" | "ogg"
            )
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
        {
            ref_files.push((stem.to_ascii_lowercase(), p));
        }
    }
    ref_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rows = Vec::new();
    for track in project.tracks.values() {
        if track.id == project.master_bus_track_id {
            continue;
        }
        let tname_lower = track.name.to_ascii_lowercase();
        let matched = ref_files.iter().find(|(stem, _)| {
            *stem == tname_lower
                || stem.ends_with(&format!("_{tname_lower}"))
                || tname_lower.contains(stem.as_str())
        });
        if let Some((_, ref_path)) = matched {
            let ref_analysis = analyze_audio_file(ref_path, None)?;
            rows.push(json!({
                "trackId": track.id.to_canonical_string(),
                "track": track.name,
                "referencePath": ref_path.display().to_string(),
                "refRmsDb": round3(ref_analysis.rms_db),
                "refActiveRmsDb": ref_analysis.active_rms_db.map(round3),
                "refLufs": ref_analysis.lufs.map(|v| round3(f64::from(v))),
                "currentVolumeDb": round3(f64::from(track.volume_db)),
                "dryRun": dry_run,
                "deviceWritten": false,
            }));
        }
    }

    Ok(json!({
        "referenceDir": ref_dir.display().to_string(),
        "dryRun": dry_run,
        "matchedCount": rows.len(),
        "referenceFileCount": ref_files.len(),
        "tracks": rows,
    }))
}

/// REQ-09 非渲染预检（preflight）：检查路由/schema、采样/IR 可达性、参数越界、空音源、侧链缺失 key。
pub fn run_preflight(
    project: &YebanProjectV1,
    project_path: Option<&Path>,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Value {
    let mut errors: Vec<Value> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();

    // 1. Schema & routing validation
    if let Err(err) = project.validate() {
        errors.push(json!({
            "code": "schemaValidationFailed",
            "message": err.to_string(),
            "fix": "修正工程路由图或轨道定义后重试（旧版 Aux->Aux 边可用 yeban_open_project(autoMigrate:true) 迁移）",
        }));
    }

    // 2. Sampler / IR asset reachability (REQ-02 + REQ-09)
    let fallback_path = PathBuf::from(".");
    let p_path = project_path.unwrap_or(&fallback_path);
    let asset_report = embed_samples::preflight_assets(project, p_path, assets);
    let reachable_count = asset_report["embedded"].as_array().map_or(0, Vec::len)
        + asset_report["external"].as_array().map_or(0, Vec::len);
    if let Some(missing_arr) = asset_report["missing"].as_array() {
        for item in missing_arr {
            let kind = item["kind"].as_str().unwrap_or("asset");
            let code = if kind == "sfz" || kind == "sample" {
                "samplerUnreadable"
            } else {
                "missingAsset"
            };
            errors.push(json!({
                "code": code,
                "kind": kind,
                "trackId": item["trackId"],
                "device": item["binding"],
                "path": item["sample"],
                "pathsTried": [item["sample"]],
                "message": item["detail"].as_str().unwrap_or("资产不可达"),
                "fix": "补齐缺失的采样/IR 文件或运行资产内嵌工具写入工程 CAS",
            }));
        }
    }
    if let Some(warn_arr) = asset_report["warnings"].as_array() {
        warnings.extend(warn_arr.iter().cloned());
    }
    let missing_clips: Vec<_> = super::store::missing_audio_assets(project, assets)
        .into_iter()
        .collect();
    let missing_audio_assets = super::store::missing_audio_assets_json(project, &missing_clips);
    for item in &missing_audio_assets {
        let hash = item["hash"].as_str().unwrap_or_default();
        let track_id = item["clips"][0]["trackId"].clone();
        errors.push(json!({
            "code": "missingAsset",
            "kind": "audioClip",
            "trackId": track_id,
            "hash": hash,
            "originalPath": item["originalPath"],
            "clips": item["clips"],
            "path": hash,
            "message": format!("audio clip references missing asset hash `{hash}`"),
            "fix": "relink or re-import the missing audio asset before rendering",
        }));
    }

    // 3. Sidechain edges missing key consumer
    for edge in project.routing_graph.edges.values() {
        if matches!(edge.kind, yeban_model::RoutingKind::Sidechain)
            && let Some(dest) = project.tracks.get(&edge.destination_node)
        {
            let has_key_consumer = dest
                .devices
                .iter()
                .any(super::render::device_has_enabled_key_consumer);
            if !has_key_consumer {
                warnings.push(json!({
                    "code": "sidechainMissingKeyConsumer",
                    "trackId": dest.id.to_canonical_string(),
                    "trackName": dest.name,
                    "message": format!("侧链目标轨 `{}` 缺少启用的压缩/多段压/门限器件", dest.name),
                }));
            }
        }
    }

    // 4. Device parameter out-of-range check against effect_params contract
    for track in project.tracks.values() {
        for device in &track.devices {
            if device.bypassed {
                continue;
            }
            for param in &device.params {
                if let Some(spec) = crate::effect_params::EFFECT_GROUPS
                    .iter()
                    .flat_map(|g| g.params.iter())
                    .find(|ep| {
                        ep.name.eq_ignore_ascii_case(&param.name)
                            || ep
                                .aliases
                                .iter()
                                .any(|a| a.eq_ignore_ascii_case(&param.name))
                    })
                {
                    let val = f64::from(param.value);
                    if !val.is_finite() || val < spec.min || val > spec.max {
                        warnings.push(json!({
                            "code": "parameterClamped",
                            "trackId": track.id.to_canonical_string(),
                            "trackName": track.name,
                            "device": device.name,
                            "param": param.name,
                            "value": param.value,
                            "min": spec.min,
                            "max": spec.max,
                            "message": format!(
                                "参数 `{}` 值 {} 超出范围 {}..={}，渲染时将被钳制",
                                param.name, param.value, spec.min, spec.max
                            ),
                        }));
                    }
                }
            }
        }
    }

    // 5. Persisted exportEnd config mirrors render validation
    // (ISS-MYCDRPS6-466427): a dangling end marker (section renamed or
    // removed after setProjectConfig) falls back at render with
    // exportEndMarkerNotFound, and endPaddingSeconds that alone exceeds
    // the render frame cap fails render late. Preflight must not
    // false-green either face.
    if let Some(cfg) = project.export_end_config() {
        if matches!(cfg.end_mode, yeban_model::ExportEndMode::Marker) {
            let found = cfg
                .end_marker_name
                .as_deref()
                .is_some_and(|name| project.export_end_marker_tick(name).is_some());
            if !found {
                warnings.push(json!({
                    "code": "exportEndMarkerNotFound",
                    "message": "工程配置的 exportEnd 标记未找到，渲染将回退为最后音符终点",
                    "endMarkerName": cfg.end_marker_name,
                    "fix": "恢复同名播放标记/曲式段落，或用 setProjectConfig 更新 exportEnd.endMarkerName",
                }));
            }
        }
        let sample_rate_hz = project.sample_rate().hz();
        let pad_frames =
            (cfg.end_padding_seconds.unwrap_or(0.0).max(0.0) * f64::from(sample_rate_hz)).round();
        let fixed_frames = if matches!(cfg.end_mode, yeban_model::ExportEndMode::FixedDuration) {
            cfg.end_duration_seconds
                .filter(|secs| secs.is_finite() && *secs > 0.0)
                .map_or(0.0, |secs| {
                    (secs * f64::from(sample_rate_hz)).round().max(1.0)
                })
        } else {
            0.0
        };
        if pad_frames + fixed_frames > super::render::MAX_RENDER_FRAMES as f64 {
            errors.push(json!({
                "code": "exportEndPaddingExceedsFrameCap",
                "message": format!(
                    "exportEnd 终点帧数至少 {:.0} 帧（endPaddingSeconds 填充 {pad_frames:.0} 帧），超过单次渲染上限 {} 帧，渲染将失败",
                    pad_frames + fixed_frames,
                    super::render::MAX_RENDER_FRAMES
                ),
                "endPaddingSeconds": cfg.end_padding_seconds,
                "endDurationSeconds": cfg.end_duration_seconds,
                "sampleRate": sample_rate_hz,
                "framesAtLeast": (pad_frames + fixed_frames) as u64,
                "maxFrames": super::render::MAX_RENDER_FRAMES,
                "fix": "减小 exportEnd.endPaddingSeconds（及 fixedDuration 的 endDurationSeconds）使总帧数不超过 maxFrames",
            }));
        }
    }

    // 6. Correction devices summary (REQ-14)
    let correction_count = project
        .tracks
        .values()
        .flat_map(|t| t.devices.iter())
        .filter(|d| project.is_correction_device(d.id, &d.name))
        .count();

    json!({
        "ok": errors.is_empty(),
        "errors": errors,
        "warnings": warnings,
        "missingAudioAssets": missing_audio_assets,
        "missingAudioAssetCount": missing_clips.len(),
        "info": {
            "notLoadedSampleCount": 0,
            "notLoadedSamplesSample": [],
            "embeddedSampleCount": project.embedded_samples.len(),
            "reachableAssetCount": reachable_count,
            "correctionDeviceCount": correction_count,
        }
    })
}

/// 构造符合 REQ-09 约定的结构化参数错误（含 `code`/`message`/`fix`）。
fn structured_param_fault(message: impl Into<String>, fix: &str) -> Fault {
    let msg = message.into();
    Fault::invalid_param(
        msg.clone(),
        json!({
            "code": "InvalidParameterRange",
            "message": msg,
            "fix": fix,
        }),
    )
}

/// REQ-03 / REQ-04 / REQ-11：校验并应用工程级配置补丁（不修改磁盘，返回更新后的工程与配置快照）。
pub fn apply_project_config_patch(
    project: &YebanProjectV1,
    patch: &serde_json::Map<String, Value>,
) -> Result<(YebanProjectV1, Value), Fault> {
    // ISS-MY9OURRF-404C7D: unknown keys must reject loudly (naming the key
    // and the supported set) instead of silently succeeding and marking
    // the project dirty; a misspelled key otherwise reads as written.
    const SUPPORTED: [&str; 4] = [
        "exportEnd",
        "sfzDefaultAmpVeltrack",
        "masterInputTrimDb",
        "masterAutoHeadroomPeakDb",
    ];
    let unknown: Vec<&str> = patch
        .keys()
        .map(String::as_str)
        .filter(|key| !SUPPORTED.contains(key))
        .collect();
    if !unknown.is_empty() || patch.is_empty() {
        return Err(Fault::invalid_param(
            format!(
                "`setProjectConfig` 含不支持的键: {}; 支持的键为 {}",
                if unknown.is_empty() {
                    "(空补丁)".to_owned()
                } else {
                    unknown.join(", ")
                },
                SUPPORTED.join(", ")
            ),
            json!({
                "code": "InvalidParameterRange",
                "message": "`setProjectConfig` 含不支持的键",
                "unsupportedFields": unknown,
                "supportedFields": SUPPORTED,
                "fix": "只传 supportedFields 中的键; 拼写错误不会被静默忽略",
            }),
        ));
    }
    let mut updated = project.clone();

    if let Some(export_val) = patch.get("exportEnd") {
        if export_val.is_null() {
            updated.set_export_end_config(None);
        } else {
            let obj = export_val.as_object().ok_or_else(|| {
                structured_param_fault(
                    "`exportEnd` 必须是对象或 null",
                    "传入 `{endMode, endDurationSeconds?, endPaddingSeconds?, endMarkerName?}` 或 `null` 清空",
                )
            })?;
            const EXPORT_END_SUPPORTED: [&str; 4] = [
                "endMode",
                "endDurationSeconds",
                "endPaddingSeconds",
                "endMarkerName",
            ];
            let unknown: Vec<&str> = obj
                .keys()
                .map(String::as_str)
                .filter(|key| !EXPORT_END_SUPPORTED.contains(key))
                .collect();
            if !unknown.is_empty() {
                return Err(Fault::invalid_param(
                    format!(
                        "`exportEnd` 含不支持的键: {}; 支持的键为 {}",
                        unknown.join(", "),
                        EXPORT_END_SUPPORTED.join(", ")
                    ),
                    json!({
                        "code": "InvalidParameterRange",
                        "message": "`exportEnd` 含不支持的键",
                        "unsupportedFields": unknown,
                        "supportedFields": EXPORT_END_SUPPORTED,
                        "fix": "只传 supportedFields 中的键; 拼写错误不会被静默忽略",
                    }),
                ));
            }
            let mode_str = obj.get("endMode").and_then(Value::as_str).ok_or_else(|| {
                structured_param_fault(
                    "`exportEnd.endMode` 缺失或不是字符串",
                    "请指定 `lastNote`、`marker` 或 `fixedDuration`",
                )
            })?;
            let end_mode = match mode_str {
                "lastNote" => yeban_model::ExportEndMode::LastNote,
                "marker" => yeban_model::ExportEndMode::Marker,
                "fixedDuration" => yeban_model::ExportEndMode::FixedDuration,
                other => {
                    return Err(structured_param_fault(
                        format!("未知的 `exportEnd.endMode`: `{other}`"),
                        "请使用 `lastNote`、`marker` 或 `fixedDuration`",
                    ));
                }
            };
            let sample_rate_hz = project.sample_rate().hz();
            let mut end_padding_frames: Option<u64> = None;
            let end_padding_seconds = match obj.get("endPaddingSeconds") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let num = v.as_f64().ok_or_else(|| {
                        structured_param_fault(
                            "`exportEnd.endPaddingSeconds` 必须是有限数字",
                            "请传入 >= 0 的有限秒数",
                        )
                    })?;
                    if !num.is_finite() || num < 0.0 {
                        return Err(structured_param_fault(
                            format!("`exportEnd.endPaddingSeconds` 必须 >= 0，收到 {num}"),
                            "请传入 >= 0 的有限秒数",
                        ));
                    }
                    let frames = if num == 0.0 {
                        0
                    } else {
                        match super::render::duration_seconds_frames(num, sample_rate_hz) {
                            Ok(frames) => frames,
                            Err(super::render::DurationSecondsRejection::BelowOneFrame) => 0,
                            Err(super::render::DurationSecondsRejection::AboveFrameCap {
                                derived_frames,
                            }) => {
                                let message = format!(
                                    "`exportEnd.endPaddingSeconds` = {num} 按工程采样率 {sample_rate_hz} Hz 换算得到 {derived_frames} 帧，超过单次上限 {} 帧",
                                    super::render::MAX_RENDER_FRAMES
                                );
                                return Err(Fault::invalid_param(
                                    message.clone(),
                                    json!({
                                        "code": "InvalidParameterRange",
                                        "message": message,
                                        "reason": "exportEndExceedsFrameCap",
                                        "fix": "请传入按工程采样率换算后不超过单次渲染上限的有限秒数",
                                        "field": "exportEnd.endPaddingSeconds",
                                        "received": num,
                                        "sampleRate": sample_rate_hz,
                                        "derivedFrames": derived_frames,
                                        "maxFrames": super::render::MAX_RENDER_FRAMES,
                                        "stateChanged": false,
                                    }),
                                ));
                            }
                            Err(super::render::DurationSecondsRejection::NotFiniteOrPositive) => {
                                unreachable!("finite >= 0 checked above")
                            }
                        }
                    };
                    end_padding_frames = Some(frames);
                    Some(num)
                }
            };
            let end_duration_seconds = match obj.get("endDurationSeconds") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let num = v.as_f64().ok_or_else(|| {
                        structured_param_fault(
                            "`exportEnd.endDurationSeconds` 必须是有限数字",
                            "请传入 > 0 的有限秒数",
                        )
                    })?;
                    // T-FIX-2020897: 与 render 的 `durationSeconds` 同口径——
                    // 按工程采样率换算不足 1 帧或超过单次渲染上限的值在写入时
                    // 响亮拒绝, 不持久化后再由 render 静默取整为 1 帧。
                    if let Err(rejection) =
                        super::render::duration_seconds_frames(num, sample_rate_hz)
                    {
                        let derived_frames_field = match rejection {
                            super::render::DurationSecondsRejection::AboveFrameCap {
                                derived_frames,
                            } => Some(derived_frames),
                            _ => None,
                        };
                        let message = match rejection {
                            super::render::DurationSecondsRejection::NotFiniteOrPositive => {
                                format!("`exportEnd.endDurationSeconds` 必须 > 0，收到 {num}")
                            }
                            super::render::DurationSecondsRejection::BelowOneFrame => format!(
                                "`exportEnd.endDurationSeconds` = {num} 按工程采样率 {sample_rate_hz} Hz 换算后是 0 帧；需要至少 1 帧"
                            ),
                            super::render::DurationSecondsRejection::AboveFrameCap {
                                derived_frames,
                            } => format!(
                                "`exportEnd.endDurationSeconds` = {num} 按工程采样率 {sample_rate_hz} Hz 换算得到 {derived_frames} 帧，超过单次上限 {} 帧",
                                super::render::MAX_RENDER_FRAMES
                            ),
                        };
                        return Err(Fault::invalid_param(
                            message.clone(),
                            json!({
                                "code": "InvalidParameterRange",
                                "message": message,
                                "fix": "请传入按工程采样率换算后至少 1 帧且不超过单次渲染上限的有限秒数",
                                "reason": "exportEndExceedsFrameCap",
                                "field": "exportEnd.endDurationSeconds",
                                "received": num,
                                "sampleRate": sample_rate_hz,
                                "derivedFrames": derived_frames_field,
                                "maxFrames": super::render::MAX_RENDER_FRAMES,
                                "stateChanged": false,
                            }),
                        ));
                    }
                    Some(num)
                }
            };
            let end_marker_name = match obj.get("endMarkerName") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let s = v.as_str().ok_or_else(|| {
                        structured_param_fault(
                            "`exportEnd.endMarkerName` 必须是字符串",
                            "请传入非空的标记名称字符串",
                        )
                    })?;
                    if s.trim().is_empty() {
                        return Err(structured_param_fault(
                            "`exportEnd.endMarkerName` 不能为空字符串",
                            "请传入非空的标记名称",
                        ));
                    }
                    Some(s.to_owned())
                }
            };
            // T-FIX-2021237: mode-irrelevant fields must reject loudly
            // instead of being persisted and silently ignored by the
            // render resolver. `endPaddingSeconds` is relevant in all
            // three modes (T-FIX-2021059); `endDurationSeconds` only
            // applies to `fixedDuration`, `endMarkerName` only to
            // `marker`. Explicit null already parsed as absent above.
            let mut irrelevant: Vec<&str> = Vec::new();
            if end_duration_seconds.is_some()
                && !matches!(end_mode, yeban_model::ExportEndMode::FixedDuration)
            {
                irrelevant.push("endDurationSeconds");
            }
            if end_marker_name.is_some() && !matches!(end_mode, yeban_model::ExportEndMode::Marker)
            {
                irrelevant.push("endMarkerName");
            }
            if !irrelevant.is_empty() {
                let message = format!(
                    "`exportEnd` 字段 {} 与 `endMode={mode_str}` 不相关，不会生效；拒绝静默忽略",
                    irrelevant.join(", ")
                );
                return Err(Fault::invalid_param(
                    message.clone(),
                    json!({
                        "code": "InvalidParameterRange",
                        "message": message,
                        "fix": "去掉与 endMode 不相关的字段（endDurationSeconds 只用于 fixedDuration，endMarkerName 只用于 marker，endPaddingSeconds 三档通用），或改用对应的 endMode",
                        "fields": irrelevant,
                        "endMode": mode_str,
                        "stateChanged": false,
                    }),
                ));
            }
            if matches!(end_mode, yeban_model::ExportEndMode::FixedDuration)
                && end_duration_seconds.is_none()
            {
                return Err(structured_param_fault(
                    "`exportEnd.endMode=fixedDuration` 必须提供正数 `endDurationSeconds`",
                    "请设置 `endDurationSeconds > 0`",
                ));
            }
            if matches!(end_mode, yeban_model::ExportEndMode::FixedDuration)
                && let (Some(duration_seconds), Some(padding_frames)) =
                    (end_duration_seconds, end_padding_frames)
            {
                let duration_frames =
                    super::render::duration_seconds_frames(duration_seconds, sample_rate_hz)
                        .expect("endDurationSeconds validated above");
                let total_frames = duration_frames.saturating_add(padding_frames);
                if total_frames > super::render::MAX_RENDER_FRAMES {
                    let message = format!(
                        "`exportEnd` fixedDuration 有效时长 {total_frames} 帧（endDurationSeconds {duration_frames} 帧 + endPaddingSeconds {padding_frames} 帧）超过单次上限 {} 帧",
                        super::render::MAX_RENDER_FRAMES
                    );
                    return Err(Fault::invalid_param(
                        message.clone(),
                        json!({
                            "code": "InvalidParameterRange",
                            "message": message,
                            "reason": "exportEndExceedsFrameCap",
                            "fix": "减小 exportEnd.endDurationSeconds 或 endPaddingSeconds，使总帧数不超过 maxFrames",
                            "field": "exportEnd",
                            "endDurationFrames": duration_frames,
                            "endPaddingFrames": padding_frames,
                            "derivedFrames": total_frames,
                            "sampleRate": sample_rate_hz,
                            "maxFrames": super::render::MAX_RENDER_FRAMES,
                            "stateChanged": false,
                        }),
                    ));
                }
            }
            if matches!(end_mode, yeban_model::ExportEndMode::Marker) {
                let Some(name) = end_marker_name.as_deref() else {
                    return Err(structured_param_fault(
                        "`exportEnd.endMode=marker` 必须提供非空 `endMarkerName`",
                        "请设置非空的 `endMarkerName`（匹配播放标记 label/id 或曲式段落名/id）",
                    ));
                };
                if updated.export_end_marker_tick(name).is_none() {
                    let mut available: Vec<String> = updated
                        .markers
                        .iter()
                        .filter(|marker| !marker.label.is_empty())
                        .map(|marker| marker.label.clone())
                        .collect();
                    available.extend(
                        updated
                            .sections
                            .values()
                            .map(|section| section.name.clone()),
                    );
                    available.sort();
                    available.dedup();
                    return Err(Fault::invalid_param(
                        format!(
                            "`exportEnd.endMarkerName` = `{name}` 在工程里找不到对应的播放标记或曲式段落"
                        ),
                        json!({
                            "code": "InvalidParameterRange",
                            "message": format!(
                                "`exportEnd.endMarkerName` = `{name}` 在工程里找不到对应的播放标记或曲式段落"
                            ),
                            "fix": "先用 yeban_edit_notes 的 setSection 建同名段落（或用 query fields:[\"markers\"] 查看已有播放标记），再设置 exportEnd；exportEnd 不会接受不存在的名字",
                            "field": "exportEnd.endMarkerName",
                            "received": name,
                            "availableNames": available,
                        }),
                    ));
                }
            }
            updated.set_export_end_config(Some(yeban_model::ExportEndConfig {
                end_mode,
                end_padding_seconds,
                end_duration_seconds,
                end_marker_name,
            }));
        }
    }

    if let Some(vel_val) = patch.get("sfzDefaultAmpVeltrack") {
        if vel_val.is_null() {
            updated.set_sfz_default_amp_veltrack(None);
        } else {
            let num = vel_val.as_f64().ok_or_else(|| {
                structured_param_fault(
                    "`sfzDefaultAmpVeltrack` 必须是 0..100 的数字或 null",
                    "请传入 0..=100 范围内的有限数字，或传 null 恢复默认 100",
                )
            })?;
            if !num.is_finite() || !(0.0..=100.0).contains(&num) {
                return Err(structured_param_fault(
                    format!("`sfzDefaultAmpVeltrack` 超出范围 0..=100: {num}"),
                    "请传入 0..=100 范围内的有限数字（如 50 表示线性力度）",
                ));
            }
            updated.set_sfz_default_amp_veltrack(Some(num as f32));
        }
    }

    if let Some(trim_val) = patch.get("masterInputTrimDb") {
        if trim_val.is_null() {
            updated.set_master_input_trim_db(None);
        } else {
            let num = trim_val.as_f64().ok_or_else(|| {
                structured_param_fault(
                    "`masterInputTrimDb` 必须是 -60..36 的数字或 null",
                    "请传入 -60..=36 范围内的有限 dB 数值或 null",
                )
            })?;
            if !num.is_finite() || !(-60.0..=36.0).contains(&num) {
                return Err(structured_param_fault(
                    format!("`masterInputTrimDb` 超出范围 -60..=36: {num}"),
                    "请传入 -60..=36 范围内的有限 dB 数值",
                ));
            }
            updated.set_master_input_trim_db(Some(num as f32));
        }
    }

    if let Some(peak_val) = patch.get("masterAutoHeadroomPeakDb") {
        if peak_val.is_null() {
            updated.set_master_auto_headroom_peak_db(None);
        } else {
            let num = peak_val.as_f64().ok_or_else(|| {
                structured_param_fault(
                    "`masterAutoHeadroomPeakDb` 必须是 -24..12 的数字或 null",
                    "请传入 -24..=12 范围内的有限 dBFS 数值或 null（与 render 参数 autoHeadroomPeakDb 同一合法域）",
                )
            })?;
            let (min_db, max_db) = (
                yeban_model::migration::MASTER_AUTO_HEADROOM_MIN_DB,
                yeban_model::migration::MASTER_AUTO_HEADROOM_MAX_DB,
            );
            if !num.is_finite() || !(min_db..=max_db).contains(&num) {
                return Err(structured_param_fault(
                    format!("`masterAutoHeadroomPeakDb` 超出范围 -24..=12: {num}"),
                    "请传入 -24..=12 范围内的有限 dBFS 数值（与 render 参数 autoHeadroomPeakDb 同一合法域）",
                ));
            }
            updated.set_master_auto_headroom_peak_db(Some(num as f32));
        }
    }

    // T-FIX-2020824: a same-value patch is a loud no-op, not a false
    // success that claims dirty. The dirty flag here is provisional (this layer
    // cannot see pre-existing unsaved edits); the plan layer overwrites
    // it with the domain dirty state when nothing changed.
    let changed = updated.export_end_config() != project.export_end_config()
        || updated.sfz_default_amp_veltrack() != project.sfz_default_amp_veltrack()
        || updated.master_input_trim_db() != project.master_input_trim_db()
        || updated.master_auto_headroom_peak_db() != project.master_auto_headroom_peak_db();
    let receipt = json!({
        "exportEnd": updated.export_end_config(),
        "sfzDefaultAmpVeltrack": updated.sfz_default_amp_veltrack(),
        "masterInputTrimDb": updated.master_input_trim_db(),
        "masterAutoHeadroomPeakDb": updated.master_auto_headroom_peak_db(),
        "changed": changed,
        "applied": changed,
        "unchanged": !changed,
        "dirty": changed,
    });
    Ok((updated, receipt))
}

/// 辅助：在内存中渲染指定工程并解码为立体声缓冲 + 完整 `RenderArtifact`。
fn render_project_memory(
    project: &YebanProjectV1,
    project_path: &Path,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    request: &super::render::RenderRequest,
) -> Result<(super::render::RenderArtifact, AudioAnalysis), Fault> {
    let artifact = super::render::build_cancellable_with_progress(
        project,
        project_path,
        request,
        0,
        assets,
        None,
        None,
    )?;
    let decoded = decode_bytes(&artifact.bytes, &DecodeOptions::default())
        .map_err(|err| Fault::io_msg(format!("failed to decode in-memory render WAV: {err}")))?;
    let sr = decoded.sample_rate().max(1);
    let ch_u16 = decoded.channels();
    let analysis = analyze_interleaved(sr, ch_u16, decoded.samples(), None);
    Ok((artifact, analysis))
}

/// 提取轨道名的 ASCII 别名 token（用于 `referenceNamePattern` 占位符匹配）。
fn track_ascii_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// 查找轨道末级电平校准设备（名为“电平校准”或“增益校准”的内置效果器）及其当前 `output_gain_db`。
fn find_terminal_calibration_device(
    track: &yeban_model::TrackV3,
) -> Option<(usize, yeban_model::EntityId, f64)> {
    for (idx, dev) in track.devices.iter().enumerate().rev() {
        if dev.bypassed {
            continue;
        }
        let is_cal_name = dev.name.contains("电平校准")
            || dev.name.contains("增益校准")
            || dev.name.eq_ignore_ascii_case("level calibration");
        if is_cal_name {
            let gain = dev
                .params
                .iter()
                .find(|p| {
                    matches!(
                        p.name.to_ascii_lowercase().as_str(),
                        "output_gain_db" | "strip_output_gain_db"
                    )
                })
                .map_or(0.0, |p| f64::from(p.value));
            return Some((idx, dev.id, gain));
        }
    }
    None
}

/// 参考文件匹配方法（单一策略定义，`match_reference_for_track` 是唯一实现处）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceMatchMethod {
    /// `referenceTrackMap` 显式指定。
    ExplicitMap,
    /// `referenceNamePattern` 模板命中。
    NamePattern,
    /// 文件 stem 与轨名精确同名（大小写不敏感）。
    ExactName,
    /// 文件 stem 以 `_<轨名>` 结尾。
    SuffixName,
    /// 文件 stem 是轨名的子串（模糊回退，须披露且不得静默写盘）。
    FuzzySubstring,
}

impl ReferenceMatchMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitMap => "explicitMap",
            Self::NamePattern => "namePattern",
            Self::ExactName => "exactName",
            Self::SuffixName => "suffixName",
            Self::FuzzySubstring => "fuzzySubstring",
        }
    }

    fn is_fuzzy(self) -> bool {
        matches!(self, Self::FuzzySubstring)
    }
}

struct ReferenceMatch {
    path: PathBuf,
    method: ReferenceMatchMethod,
    warnings: Vec<String>,
}

enum ReferenceMatchOutcome {
    Matched(ReferenceMatch),
    Unmatched {
        /// 未命中原因，须进回执披露。
        reason: String,
        /// 是否由显式指定（map 目标或 pattern）未命中造成。
        explicit: bool,
    },
}

/// 单一参考匹配策略：显式 map 命中该轨时只认其目标，目标缺失即 unmatched，
/// 不得回退扫描；给了 pattern 时只认模板命中，未命中即 unmatched；
/// 无显式指定才扫描，且精确同名优先于后缀、后缀优先于子串模糊。
/// 任何模糊命中或“精确同名文件被忽略”都产生 warning 随结果披露。
#[allow(clippy::too_many_arguments)]
fn match_reference_for_track(
    ref_dir: &Path,
    ref_files: &[(String, String, PathBuf)],
    track_map: Option<&BTreeMap<String, String>>,
    name_pattern: Option<&str>,
    tid_str: &str,
    track_name: &str,
    idx_str: &str,
) -> ReferenceMatchOutcome {
    let tname_lower = track_name.to_ascii_lowercase();
    let exact_path = ref_files
        .iter()
        .find(|(stem, _, _)| *stem == tname_lower)
        .map(|(_, _, p)| p.clone());
    let finish = |path: PathBuf, method: ReferenceMatchMethod, mut warnings: Vec<String>| {
        if let Some(exact) = &exact_path
            && *exact != path
        {
            warnings.push(format!(
                "轨 `{track_name}` 存在精确同名参考文件 `{}` 但未被使用，实际匹配 `{}`（方法 {}）",
                exact.display(),
                path.display(),
                method.as_str()
            ));
        }
        ReferenceMatchOutcome::Matched(ReferenceMatch {
            path,
            method,
            warnings,
        })
    };

    // 1. 显式映射 referenceTrackMap（轨 ID 或轨名）：命中该轨即为唯一依据。
    if let Some(map) = track_map {
        let mapped = map
            .get(tid_str)
            .or_else(|| map.get(track_name))
            .or_else(|| {
                map.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(track_name))
                    .map(|(_, v)| v)
            });
        if let Some(val) = mapped {
            let candidate = Path::new(val);
            let resolved = if candidate.is_absolute() && candidate.is_file() {
                Some(candidate.to_path_buf())
            } else {
                let joined = ref_dir.join(val);
                if joined.is_file() {
                    Some(joined)
                } else {
                    let val_lower = val.to_ascii_lowercase();
                    ref_files
                        .iter()
                        .find(|(stem, fname, _)| *fname == val_lower || *stem == val_lower)
                        .map(|(_, _, p)| p.clone())
                }
            };
            return match resolved {
                Some(p) => finish(p, ReferenceMatchMethod::ExplicitMap, Vec::new()),
                None => ReferenceMatchOutcome::Unmatched {
                    reason: format!(
                        "referenceTrackMap 为轨 `{track_name}` 指定的目标 `{val}` 不存在，未做任何回退替换"
                    ),
                    explicit: true,
                },
            };
        }
    }

    // 2. 命名模板 referenceNamePattern（例如 "p_{key}.wav"）：给了模板即为唯一依据。
    if let Some(pattern) = name_pattern {
        let ascii_key = track_ascii_key(track_name);
        let candidates = [
            pattern
                .replace("{key}", &tname_lower)
                .replace("{name}", &tname_lower)
                .replace("{trackId}", tid_str)
                .replace("{index}", idx_str),
            pattern
                .replace("{key}", &ascii_key)
                .replace("{name}", &ascii_key)
                .replace("{trackId}", tid_str)
                .replace("{index}", idx_str),
        ];
        for cand in &candidates {
            let c_lower = cand.to_ascii_lowercase();
            if let Some((_, _, p)) = ref_files
                .iter()
                .find(|(stem, fname, _)| *fname == c_lower || *stem == c_lower)
            {
                return finish(p.clone(), ReferenceMatchMethod::NamePattern, Vec::new());
            }
        }
        return ReferenceMatchOutcome::Unmatched {
            reason: format!(
                "referenceNamePattern `{pattern}` 对轨 `{track_name}` 未命中任何参考文件，未做任何回退替换"
            ),
            explicit: true,
        };
    }

    // 3. 无显式指定扫描：精确同名 > 后缀 > 子串模糊，模糊须披露。
    if let Some(p) = exact_path.clone() {
        return finish(p, ReferenceMatchMethod::ExactName, Vec::new());
    }
    if let Some((_, _, p)) = ref_files
        .iter()
        .find(|(stem, _, _)| stem.ends_with(&format!("_{tname_lower}")))
    {
        return finish(p.clone(), ReferenceMatchMethod::SuffixName, Vec::new());
    }
    if let Some((stem, _, p)) = ref_files
        .iter()
        .find(|(stem, _, _)| !stem.is_empty() && tname_lower.contains(stem.as_str()))
    {
        let warning = format!(
            "轨 `{track_name}` 仅以模糊子串匹配到参考文件 `{}`（stem `{stem}` 是轨名的子串）；如非预期请用 referenceTrackMap 或 referenceNamePattern 显式指定",
            p.display()
        );
        return finish(
            p.clone(),
            ReferenceMatchMethod::FuzzySubstring,
            vec![warning],
        );
    }
    ReferenceMatchOutcome::Unmatched {
        reason: format!("参考目录中没有与轨 `{track_name}` 精确同名、后缀同名或子串模糊命中的文件"),
        explicit: false,
    }
}

/// REQ-10 完整分轨参考匹配、真实 solo 渲染对照、幂等写入电平校准与可选母带自动对齐。
#[allow(clippy::too_many_arguments)]
pub fn match_reference_directory_v2(
    project: &YebanProjectV1,
    project_path: &Path,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    ref_dir: &Path,
    track_map: Option<&BTreeMap<String, String>>,
    name_pattern: Option<&str>,
    track_filter: Option<&[String]>,
    dry_run: bool,
    align_master_to_reference: Option<&Path>,
) -> Result<(Value, Option<YebanProjectV1>, Vec<Op>), Fault> {
    if !ref_dir.is_dir() {
        return Err(Fault::invalid_param_msg(format!(
            "参考目录不存在或不是目录: {}",
            ref_dir.display()
        )));
    }
    let mut ref_files: Vec<(String, String, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(ref_dir).map_err(|err| {
        Fault::io_msg(format!(
            "failed to read reference directory {}: {err}",
            ref_dir.display()
        ))
    })?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && let Some(ext) = p.extension().and_then(|e| e.to_str())
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "flac" | "aiff" | "ogg"
            )
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
            && let Some(fname) = p.file_name().and_then(|s| s.to_str())
        {
            ref_files.push((stem.to_ascii_lowercase(), fname.to_ascii_lowercase(), p));
        }
    }
    ref_files.sort_by(|a, b| a.1.cmp(&b.1));

    let mut base_args = serde_json::Map::new();
    base_args.insert("format".to_owned(), Value::from("wav"));
    base_args.insert("sampleRate".to_owned(), Value::from(44_100));
    let base_req = super::render::validate(&base_args)?;
    let mut used_ref_paths: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    let mut unmatched_tracks: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut updated_project = project.clone();
    let mut calibration_ops: Vec<Op> = Vec::new();
    let mut any_written = false;
    let mut non_master_index = 0usize;

    for track in project.tracks.values() {
        if track.id == project.master_bus_track_id {
            continue;
        }
        non_master_index += 1;
        let idx_str = non_master_index.to_string();
        let tid_str = track.id.to_canonical_string();
        if let Some(filter) = track_filter {
            let included = filter
                .iter()
                .any(|f| f == &tid_str || f == &track.name || f.eq_ignore_ascii_case(&track.name));
            if !included {
                continue;
            }
        }

        let (ref_path, match_method, mut match_warnings) = match match_reference_for_track(
            ref_dir,
            &ref_files,
            track_map,
            name_pattern,
            &tid_str,
            &track.name,
            &idx_str,
        ) {
            ReferenceMatchOutcome::Matched(m) => (m.path, m.method, m.warnings),
            ReferenceMatchOutcome::Unmatched { reason, explicit } => {
                if explicit {
                    warnings.push(format!("轨 `{}` 显式参考未命中：{reason}", track.name));
                }
                unmatched_tracks.push(json!({
                    "trackId": tid_str,
                    "trackName": track.name,
                    "status": "unmatched",
                    "explicit": explicit,
                    "reason": reason,
                }));
                continue;
            }
        };
        used_ref_paths.insert(ref_path.clone());

        let ref_analysis = analyze_audio_file(&ref_path, None)?;

        // 真实 solo 渲染该轨以获取当前 active RMS 与 LUFS
        // 单轨对标不受母带全局响度 trim（masterInputTrimDb）干扰，保证校准与母带对齐解耦且幂等
        let mut solo_proj = updated_project.clone();
        solo_proj.set_master_input_trim_db(None);
        let sidechain_sources: std::collections::BTreeSet<yeban_model::EntityId> = solo_proj
            .routing_graph
            .edges
            .values()
            .filter(|e| e.kind == yeban_model::project::RoutingKind::Sidechain)
            .map(|e| e.source_node)
            .collect();
        for (id, t) in &mut solo_proj.tracks {
            if *id == solo_proj.master_bus_track_id {
                continue;
            }
            if *id == track.id {
                t.solo = true;
                t.mute = false;
            } else {
                t.solo = false;
                if !t.solo_safe && !sidechain_sources.contains(id) {
                    t.sampler = None;
                }
            }
        }
        let (_, cur_analysis) = render_project_memory(&solo_proj, project_path, assets, &base_req)?;

        let cur_is_silent = cur_analysis.active_rms_db.is_none() && cur_analysis.rms_db <= -110.0;
        // 静默/近静音/无 LUFS 的参考没有可对标电平：跳过校准并响亮披露，
        // 不得拿地板值或 RMS fallback 算 delta 压到 -60 dB 假成功。
        let ref_is_silent = ref_analysis.active_rms_db.is_none() && ref_analysis.rms_db <= -110.0;
        let ref_missing_active = ref_analysis.active_rms_db.is_none();
        let ref_missing_lufs = ref_analysis.lufs.is_none();
        let ref_unmeasurable = !ref_is_silent && (ref_missing_active || ref_missing_lufs);
        let calibration_skip_reason = if ref_is_silent {
            Some(format!(
                "轨 `{}` 的参考文件 `{}` 为静音（RMS {:.3} dBFS），无可对标电平；已跳过校准且未写入",
                track.name,
                ref_path.display(),
                ref_analysis.rms_db
            ))
        } else if ref_missing_active {
            Some(format!(
                "轨 `{}` 的参考文件 `{}` 无高于 -45 dBFS 的活跃段（近静音/过轻，RMS {:.3} dBFS），不可测；已跳过校准且未写入",
                track.name,
                ref_path.display(),
                ref_analysis.rms_db
            ))
        } else if ref_missing_lufs {
            Some(format!(
                "轨 `{}` 的参考文件 `{}` 无可测综合响度 LUFS（sampleRate={} Hz, duration={:.3} s；短于 0.4 s、采样率不在 BS.1770-4 支持列表或静音）；拒绝使用 RMS fallback 校准，已跳过写入",
                track.name,
                ref_path.display(),
                ref_analysis.sample_rate,
                ref_analysis.duration_sec
            ))
        } else if cur_is_silent {
            Some(format!(
                "轨 `{}` 的 solo 渲染为静音（RMS {:.3} dBFS），无可对标电平；已跳过校准且未写入",
                track.name, cur_analysis.rms_db
            ))
        } else {
            None
        };
        if let Some(reason) = &calibration_skip_reason {
            match_warnings.push(reason.clone());
        }
        let ref_level = ref_analysis.active_rms_db.unwrap_or(ref_analysis.rms_db);
        let cur_level = cur_analysis.active_rms_db.unwrap_or(cur_analysis.rms_db);
        let delta_db_opt = if calibration_skip_reason.is_none()
            && ref_level.is_finite()
            && cur_level.is_finite()
        {
            Some(ref_level - cur_level)
        } else {
            None
        };

        let existing_cal = find_terminal_calibration_device(track);
        let existing_gain_db = existing_cal.map_or(0.0, |(_, _, g)| g);
        let suggested_raw = delta_db_opt.map(|d| existing_gain_db + d);
        let suggested_gain_db = suggested_raw
            .map(|v| v.clamp(-60.0, 36.0))
            .unwrap_or(existing_gain_db);
        let clamp_warning = match suggested_raw {
            Some(raw) if raw <= -60.0 => Some(format!(
                "轨 `{}` 计算校准增益 {:.3} dB 达到/低于下限 -60 dB，已钳制到 -60 dB；请核对参考电平",
                track.name, raw
            )),
            Some(raw) if raw >= 36.0 => Some(format!(
                "轨 `{}` 计算校准增益 {:.3} dB 达到/高于上限 36 dB，已钳制到 36 dB；请核对参考电平",
                track.name, raw
            )),
            _ => None,
        };
        let clamped_at_bound = clamp_warning.is_some();
        if let Some(reason) = &clamp_warning {
            match_warnings.push(reason.clone());
        }

        let mut device_id_str: Option<String> =
            existing_cal.map(|(_, id, _)| id.to_canonical_string());
        let mut applied_db: Option<f64> = None;
        let mut device_written = false;
        // 模糊子串匹配不得在 dryRun=false 时静默写入校准：披露并拒绝写盘，
        // 调用方须显式指定参考文件后重跑。
        let fuzzy_write_blocked = !dry_run && match_method.is_fuzzy() && delta_db_opt.is_some();
        let write_blocked_reason = if fuzzy_write_blocked {
            let reason = format!(
                "轨 `{}` 为模糊子串匹配，dryRun=false 未写入校准；请用 referenceTrackMap 或 referenceNamePattern 显式指定参考文件后重跑",
                track.name
            );
            match_warnings.push(reason.clone());
            Some(reason)
        } else {
            None
        };
        warnings.extend(match_warnings.iter().cloned());

        if !dry_run
            && !match_method.is_fuzzy()
            && delta_db_opt.is_some()
            && calibration_skip_reason.is_none()
            && let Some(target_track) = updated_project.tracks.get_mut(&track.id)
        {
            if target_track.is_frozen() {
                return Err(Fault::conflict_msg(format!(
                    "track `{}` is frozen; unfreeze it before running reference gain calibration",
                    target_track.name
                )));
            }
            let new_val = suggested_gain_db as f32;
            if let Some((dev_idx, dev_id, _)) = existing_cal {
                if let Some(dev) = target_track.devices.get_mut(dev_idx) {
                    if let Some(param_idx) = dev.params.iter().position(|p| {
                        matches!(
                            p.name.to_ascii_lowercase().as_str(),
                            "output_gain_db" | "strip_output_gain_db"
                        )
                    }) {
                        let old_val = dev.params[param_idx].value;
                        if old_val.to_bits() != new_val.to_bits() {
                            dev.params[param_idx].value = new_val;
                            calibration_ops.push(Op::SetParam {
                                target: AutomationTarget::DeviceParam {
                                    track_id: track.id,
                                    slot_index: dev_idx,
                                    param_index: param_idx,
                                },
                                old_val,
                                new_val,
                            });
                            device_id_str = Some(dev_id.to_canonical_string());
                            applied_db = Some(round3(suggested_gain_db));
                            device_written = true;
                            any_written = true;
                        }
                    } else {
                        let old_params = dev.params.clone();
                        let mut new_params = old_params.clone();
                        new_params.push(yeban_model::ParameterValue {
                            name: "output_gain_db".to_owned(),
                            value: new_val,
                            unit: Some("dB".to_owned()),
                            param_id: None,
                        });
                        dev.params = new_params.clone();
                        calibration_ops.push(Op::SetDeviceParams {
                            track_id: track.id,
                            slot_index: dev_idx,
                            device_id: dev_id,
                            old_params,
                            new_params,
                        });
                        device_id_str = Some(dev_id.to_canonical_string());
                        applied_db = Some(round3(suggested_gain_db));
                        device_written = true;
                        any_written = true;
                    }
                }
            } else {
                let new_id = yeban_model::EntityId::new();
                let device = yeban_model::DeviceDefinition {
                    id: new_id,
                    name: "电平校准".to_owned(),
                    kind: yeban_model::DeviceKind::InternalEffect,
                    bypassed: false,
                    params: vec![yeban_model::ParameterValue {
                        name: "output_gain_db".to_owned(),
                        value: new_val,
                        unit: Some("dB".to_owned()),
                        param_id: None,
                    }],
                    latency_samples: 0,
                    plugin: None,
                    ir_asset: None,
                };
                let slot_index = target_track.devices.len();
                target_track.devices.push(device.clone());
                calibration_ops.push(Op::InsertDevice {
                    track_id: track.id,
                    slot_index,
                    device,
                });
                device_id_str = Some(new_id.to_canonical_string());
                applied_db = Some(round3(suggested_gain_db));
                device_written = true;
                any_written = true;
            }
        }

        let calibration_skipped = calibration_skip_reason.is_some();
        let status = if ref_is_silent {
            "silentReference"
        } else if ref_unmeasurable {
            "unmeasurableReference"
        } else if cur_is_silent {
            "silentTrack"
        } else if fuzzy_write_blocked {
            "fuzzyMatchWriteBlocked"
        } else if clamped_at_bound {
            "clampedAtBound"
        } else {
            "ok"
        };
        rows.push(json!({
            "trackId": tid_str,
            "track": track.name,
            "referencePath": ref_path.display().to_string(),
            "refRmsDb": round3(ref_analysis.rms_db),
            "refActiveRmsDb": ref_analysis.active_rms_db.map(round3),
            "refLufs": ref_analysis.lufs.map(|v| round3(f64::from(v))),
            "currentRmsDb": round3(cur_analysis.rms_db),
            "currentActiveRmsDb": cur_analysis.active_rms_db.map(round3),
            "currentLufs": cur_analysis.lufs.map(|v| round3(f64::from(v))),
            "currentVolumeDb": round3(f64::from(track.volume_db)),
            "status": status,
            "matchMethod": match_method.as_str(),
            "fuzzyMatch": match_method.is_fuzzy(),
            "matchWarnings": match_warnings,
            "writeBlockedReason": write_blocked_reason,
            "referenceSilent": ref_is_silent,
            "currentSilent": cur_is_silent,
            "calibrationSkipped": calibration_skipped,
            "calibrationSkippedReason": calibration_skip_reason,
            "deltaDb": delta_db_opt.map(round3),
            "existingCalibrationDb": round3(existing_gain_db),
            "suggestedGainDb": if calibration_skipped { Value::Null } else { json!(round3(suggested_gain_db)) },
            "appliedDb": applied_db,
            "deviceId": device_id_str,
            "dryRun": dry_run,
            "deviceWritten": device_written,
        }));
    }

    let unused_reference_files: Vec<String> = ref_files
        .iter()
        .filter(|(_, _, p)| !used_ref_paths.contains(p))
        .map(|(_, _, p)| p.display().to_string())
        .collect();

    // 可选母带对齐：读取整曲参考 WAV 的 LUFS，调 REQ-08 多轮对齐
    let mut master_alignment_report: Option<Value> = None;
    if let Some(master_ref_path) = align_master_to_reference {
        let master_ref = analyze_audio_file(master_ref_path, None)?;
        if master_ref.lufs.is_none() {
            // 静默整曲参考没有目标响度：显式披露未对齐，不得 masterAlignment=null 假成功。
            let reason = "母带对齐参考无可测综合响度（LUFS）；可能为静音、时长短于 0.4 s 或采样率不在 BS.1770-4 支持列表，已跳过对齐";
            warnings.push(format!(
                "`alignMasterToReference` 参考 `{}`：{reason}",
                master_ref_path.display()
            ));
            master_alignment_report = Some(json!({
                "referencePath": master_ref_path.display().to_string(),
                "referenceLufs": Value::Null,
                "renderedLufs": Value::Null,
                "masterTrimWritten": false,
                "status": "silentReference",
                "skipReason": reason,
                "alignment": Value::Null,
            }));
        } else if let Some(target_lufs) = master_ref.lufs {
            let mut align_req = base_req.clone();
            align_req.target_lufs_bits = Some(target_lufs.to_bits());
            align_req.tolerance_lu_bits = Some(0.05_f32.to_bits());
            align_req.max_passes = Some(6);
            let (aligned_art, aligned_analysis) =
                render_project_memory(&updated_project, project_path, assets, &align_req)?;
            let previous_trim_db = f64::from(updated_project.master_input_trim_db().unwrap_or(0.0));
            let mut master_trim_written = false;
            let mut written_trim_db: Option<f64> = None;
            if !dry_run
                && let Some(align_obj) = aligned_art.master_alignment.as_ref()
                && align_obj["converged"].as_bool() == Some(true)
                && let Some(pre_gain) = align_obj["appliedPreGainDb"].as_f64()
                && pre_gain.is_finite()
            {
                // appliedPreGainDb 是含既有 masterInputTrimDb 的**总**预增益
                // （render 以既有 trim 为迭代起点）；再叠加 base_trim 会重复叠加。
                updated_project.set_master_input_trim_db(Some(pre_gain as f32));
                any_written = true;
                master_trim_written = true;
                written_trim_db = Some(round3(pre_gain));
            }
            let converged = aligned_art
                .master_alignment
                .as_ref()
                .is_some_and(|obj| obj["converged"].as_bool() == Some(true));
            master_alignment_report = Some(json!({
                "referencePath": master_ref_path.display().to_string(),
                "referenceLufs": round3(f64::from(target_lufs)),
                "renderedLufs": aligned_analysis.lufs.map(|v| round3(f64::from(v))),
                "masterTrimWritten": master_trim_written,
                "previousMasterTrimDb": round3(previous_trim_db),
                "masterTrimDb": written_trim_db,
                "status": if converged { "ok" } else { "notConverged" },
                "alignment": aligned_art.master_alignment,
            }));
        }
    }

    let result = json!({
        "referenceDir": ref_dir.display().to_string(),
        "dryRun": dry_run,
        "matchedCount": rows.len(),
        "referenceFileCount": ref_files.len(),
        "tracks": rows,
        "unmatchedTracks": unmatched_tracks,
        "unusedReferenceFiles": unused_reference_files,
        "warnings": warnings,
        "masterAlignment": master_alignment_report,
    });
    Ok((
        result,
        if any_written {
            Some(updated_project)
        } else {
            None
        },
        calibration_ops,
    ))
}

/// REQ-12：按目标湿/干能量比自动标定卷积混响 `conv_wet_trim_db`（支持 `dryRun` 与写后重渲验证）。
pub fn calibrate_reverb_wet_dry(
    project: &YebanProjectV1,
    project_path: &Path,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    targets: &BTreeMap<String, f64>,
    dry_run: bool,
) -> Result<(Value, Option<YebanProjectV1>), Fault> {
    let mut base_args = serde_json::Map::new();
    base_args.insert("format".to_owned(), Value::from("wav"));
    base_args.insert("sampleRate".to_owned(), Value::from(44_100));
    let base_req = super::render::validate(&base_args)?;
    let (artifact, _) = render_project_memory(project, project_path, assets, &base_req)?;

    let mut updated_project = project.clone();
    let mut rows: Vec<Value> = Vec::new();
    let mut any_written = false;
    let mut matched_keys = std::collections::BTreeSet::new();

    for item in &artifact.ir_sources {
        let dev_id = item["deviceId"].as_str().unwrap_or("");
        let dev_name = item["deviceName"].as_str().unwrap_or("");
        let track_id_str = item["trackId"].as_str().unwrap_or("");
        let track_name = item["trackName"].as_str().unwrap_or("");

        let composite_plus = format!("{track_name}+{dev_name}");
        let composite_slash = format!("{track_name}/{dev_name}");
        let matched_key = [
            dev_id,
            composite_plus.as_str(),
            composite_slash.as_str(),
            dev_name,
            track_name,
        ]
        .into_iter()
        .find(|key| !key.is_empty() && targets.contains_key(*key));
        let Some(matched_key) = matched_key else {
            continue;
        };
        matched_keys.insert(matched_key.to_owned());
        let target_db = targets[matched_key];
        if !target_db.is_finite() {
            return Err(structured_param_fault(
                format!("`wetDryTargets` 对 `{dev_name}` 的目标值必须有限"),
                "请传入有限 dB 数值（如 -12.0）",
            ));
        }

        let measured_db = item["measuredWetDryRatioDb"].as_f64();
        let current_trim_db = item["wetTrimDb"].as_f64().unwrap_or(0.0);
        let delta_trim_db = measured_db.map(|m| target_db - m);
        let raw_next_trim_db = delta_trim_db
            .map(|d| current_trim_db + d)
            .unwrap_or(current_trim_db);
        let suggested_trim_db = raw_next_trim_db.clamp(-24.0, 24.0);
        let clamped = (raw_next_trim_db - suggested_trim_db).abs() > 1.0e-6;

        let mut applied = false;
        let mut written = false;

        if !dry_run
            && delta_trim_db.is_some()
            && let Ok(tid) = track_id_str.parse::<yeban_model::EntityId>()
            && let Ok(did) = dev_id.parse::<yeban_model::EntityId>()
            && let Some(track) = updated_project.tracks.get_mut(&tid)
        {
            if track.is_frozen() {
                return Err(Fault::conflict_msg(format!(
                    "track `{}` is frozen; unfreeze it before calibrating reverb wet/dry trim",
                    track.name
                )));
            }
            if let Some(dev) = track.devices.iter_mut().find(|d| d.id == did) {
                if let Some(param) = dev.params.iter_mut().find(|p| {
                    matches!(
                        p.name.to_ascii_lowercase().as_str(),
                        "conv_wet_trim_db" | "wet_trim_db" | "ir_wet_trim_db"
                    )
                }) {
                    param.value = suggested_trim_db as f32;
                } else {
                    dev.params.push(yeban_model::ParameterValue {
                        name: "conv_wet_trim_db".to_owned(),
                        value: suggested_trim_db as f32,
                        unit: Some("dB".to_owned()),
                        param_id: None,
                    });
                }
                applied = true;
                written = true;
                any_written = true;
            }
        }

        rows.push(json!({
            "trackId": track_id_str,
            "trackName": track_name,
            "deviceId": dev_id,
            "device": dev_name,
            "source": item["source"],
            "currentTrimDb": round3(current_trim_db),
            "measuredDb": measured_db.map(round3),
            "targetDb": round3(target_db),
            "deltaTrimDb": delta_trim_db.map(round3),
            "suggestedTrimDb": round3(suggested_trim_db),
            "clamped": clamped,
            "applied": applied,
            "written": written,
        }));
    }

    let unmatched: Vec<&str> = targets
        .keys()
        .map(String::as_str)
        .filter(|key| !matched_keys.contains(*key))
        .collect();
    if !unmatched.is_empty() {
        return Err(structured_param_fault(
            format!(
                "wetDryTargets contains unmatched convolution reverb target(s): {}",
                unmatched.join(", ")
            ),
            "check deviceId, trackName+deviceName, deviceName, or trackName against active IR sources",
        ));
    }

    // 写入后重渲一次以回显验证后的实测湿干比
    if any_written {
        let (verified_art, _) =
            render_project_memory(&updated_project, project_path, assets, &base_req)?;
        for row in &mut rows {
            let did = row["deviceId"].as_str().unwrap_or("");
            if let Some(verified) = verified_art
                .ir_sources
                .iter()
                .find(|it| it["deviceId"].as_str() == Some(did))
                && let Some(obj) = row.as_object_mut()
            {
                obj.insert(
                    "verifiedMeasuredDb".to_owned(),
                    verified["measuredWetDryRatioDb"].clone(),
                );
            }
        }
    }

    let result = json!({
        "dryRun": dry_run,
        "calibratedCount": rows.len(),
        "devices": rows,
    });
    Ok((
        result,
        if any_written {
            Some(updated_project)
        } else {
            None
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruned_estimate_true_peak_matches_bruteforce_bit_exact() {
        let n = 4096usize;
        let samples: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32;
                let env = if (1800..1900).contains(&i) {
                    0.98
                } else {
                    0.25
                };
                env * (0.7 * (t * 1.13).sin() + 0.3 * (t * 2.41).cos())
            })
            .collect();
        let mut expected = 0.0_f64;
        for &s in &samples {
            expected = expected.max(f64::from(s.abs()));
        }
        for i in 1..samples.len() - 2 {
            let y0 = f64::from(samples[i - 1]);
            let y1 = f64::from(samples[i]);
            let y2 = f64::from(samples[i + 1]);
            let y3 = f64::from(samples[i + 2]);
            let c0 = y1;
            let c1 = 0.5 * (y2 - y0);
            let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
            for step in 1..4 {
                let t = f64::from(step) * 0.25;
                let v = (((c3 * t + c2) * t + c1) * t + c0).abs();
                if v > expected {
                    expected = v;
                }
            }
        }
        assert_eq!(estimate_true_peak(&samples).to_bits(), expected.to_bits());
    }
}
