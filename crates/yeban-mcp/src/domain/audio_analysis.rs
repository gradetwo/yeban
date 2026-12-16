//! REQ-09 预检分级诊断与 REQ-10 参考音频分析 / 声部匹配 / 母带对照工具。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_decode::{DecodeOptions, decode_bytes};
use yeban_model::{AssetHash, YebanProjectV1};
use yeban_render::loudness::GatedLoudness;

use super::embed_samples;
use super::error::Fault;

/// 默认 6 段频谱边界（Hz）：0–60, 60–250, 250–1k, 1k–4k, 4k–8k, 8k–16k。
pub const DEFAULT_BAND_EDGES_HZ: [f64; 7] = [0.0, 60.0, 250.0, 1_000.0, 4_000.0, 8_000.0, 16_000.0];

/// 二阶 Butterworth 低通滤波器（用于 6 段频谱能量分解）。
struct BiquadLp {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl BiquadLp {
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
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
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
}

impl AudioAnalysis {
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
fn estimate_true_peak(samples: &[f32]) -> f64 {
    let mut peak = 0.0_f64;
    for &s in samples {
        let a = f64::from(s.abs());
        if a > peak {
            peak = a;
        }
    }
    if samples.len() < 4 {
        return peak;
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
            if v > peak {
                peak = v;
            }
        }
    }
    peak
}

/// 读取并分析单个 WAV/FLAC/OGG/AIFF 文件（REQ-10 `analyze`）。
pub fn analyze_audio_file(
    path: &Path,
    custom_edges: Option<&[f64]>,
) -> Result<AudioAnalysis, Fault> {
    let bytes = std::fs::read(path).map_err(|err| {
        Fault::io_msg(format!(
            "failed to read audio file {}: {err}",
            path.display()
        ))
    })?;
    let decoded = decode_bytes(&bytes, &DecodeOptions::default()).map_err(|err| {
        Fault::invalid_param_msg(format!("解码音频文件 {} 失败: {err}", path.display()))
    })?;
    let sr = decoded.sample_rate().max(1);
    let ch_u16 = decoded.channels();
    let ch = ch_u16.max(1) as usize;
    let samples = decoded.samples();
    let frames = samples.len() / ch;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for f in 0..frames {
        let l = samples[f * ch];
        let r = if ch >= 2 { samples[f * ch + 1] } else { l };
        left.push(l);
        right.push(r);
    }
    Ok(analyze_stereo_buffers(
        sr,
        ch_u16,
        &left,
        &right,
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

    let mut sum_sq = 0.0_f64;
    let mut sample_peak = 0.0_f64;
    for i in 0..frames {
        let l = f64::from(left[i]);
        let r = f64::from(right[i]);
        sum_sq += 0.5 * (l * l + r * r);
        sample_peak = sample_peak.max(l.abs()).max(r.abs());
    }
    let rms = if frames > 0 {
        (sum_sq / frames as f64).sqrt()
    } else {
        0.0
    };
    let rms_db = lin_to_db(rms);
    let sample_peak_db = lin_to_db(sample_peak);
    let true_peak = estimate_true_peak(&left[..frames]).max(estimate_true_peak(&right[..frames]));
    let true_peak_db = lin_to_db(true_peak);
    let crest_db = sample_peak_db - rms_db;

    // Active RMS: 50 ms windows with RMS > -45 dBFS
    let win = ((sr_f * 0.05).round() as usize).max(1);
    let active_thresh_sq = 10.0_f64.powf(-45.0 / 10.0);
    let mut active_sq = 0.0_f64;
    let mut active_frames = 0usize;
    let mut pos = 0usize;
    while pos < frames {
        let end = (pos + win).min(frames);
        let mut w_sq = 0.0_f64;
        for i in pos..end {
            let l = f64::from(left[i]);
            let r = f64::from(right[i]);
            w_sq += 0.5 * (l * l + r * r);
        }
        let mean_sq = w_sq / (end - pos) as f64;
        if mean_sq >= active_thresh_sq {
            active_sq += w_sq;
            active_frames += end - pos;
        }
        pos = end;
    }
    let active_rms_db = if active_frames > 0 {
        Some(lin_to_db((active_sq / active_frames as f64).sqrt()))
    } else {
        None
    };

    let lufs =
        GatedLoudness::integrated_stereo_at(sample_rate as f32, &left[..frames], &right[..frames])
            .filter(|v| v.is_finite());

    // 6-band (or custom) energy decomposition using cascaded Butterworth LP filters
    let edges: Vec<f64> = custom_edges
        .filter(|e| e.len() >= 2)
        .map(|e| e.to_vec())
        .unwrap_or_else(|| DEFAULT_BAND_EDGES_HZ.to_vec());
    let num_bands = edges.len() - 1;
    let mut lps_l: Vec<Option<BiquadLp>> = Vec::with_capacity(num_bands);
    let mut lps_r: Vec<Option<BiquadLp>> = Vec::with_capacity(num_bands);
    for b in 0..num_bands {
        let hi = edges[b + 1];
        if hi < sr_f * 0.45 {
            lps_l.push(Some(BiquadLp::new(hi, sr_f)));
            lps_r.push(Some(BiquadLp::new(hi, sr_f)));
        } else {
            lps_l.push(None);
            lps_r.push(None);
        }
    }
    let mut band_sq = vec![0.0_f64; num_bands];
    for i in 0..frames {
        let l = f64::from(left[i]);
        let r = f64::from(right[i]);
        let mut prev_l = 0.0_f64;
        let mut prev_r = 0.0_f64;
        for b in 0..num_bands {
            let cur_l = match lps_l[b].as_mut() {
                Some(f) => f.tick(l),
                None => l,
            };
            let cur_r = match lps_r[b].as_mut() {
                Some(f) => f.tick(r),
                None => r,
            };
            let bl = cur_l - prev_l;
            let br = cur_r - prev_r;
            band_sq[b] += 0.5 * (bl * bl + br * br);
            prev_l = cur_l;
            prev_r = cur_r;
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
    }
}

/// 母带 A/B 对照并生成保守 PEQ 建议（REQ-10 `compare_master`）。
pub fn compare_master_files(
    target_path: &Path,
    reference_path: &Path,
    suggest_peq: bool,
) -> Result<Value, Fault> {
    let target = analyze_audio_file(target_path, None)?;
    let reference = analyze_audio_file(reference_path, None)?;

    let mut band_diffs = Vec::new();
    let mut error_sum_pct = 0.0_f64;
    let mut peq_suggestions = Vec::new();
    let mut simulated_target_energies: Vec<f64> = Vec::new();
    let mut ref_ratios: Vec<f64> = Vec::new();

    for (tb, rb) in target.bands.iter().zip(reference.bands.iter()) {
        let ratio_diff = tb.ratio_pct - rb.ratio_pct;
        let db_diff = tb.db - rb.db;
        error_sum_pct += ratio_diff.abs();
        ref_ratios.push(rb.ratio_pct);

        // Conservative PEQ suggestion capped to +/- 3.0 dB
        let mut applied_gain_db = 0.0_f64;
        if suggest_peq && db_diff.abs() >= 1.0 && tb.hi_hz <= 16_000.0 {
            let suggested = (-db_diff * 0.6).clamp(-3.0, 3.0);
            let center_hz = if tb.lo_hz <= 1.0 {
                45.0
            } else {
                (tb.lo_hz * tb.hi_hz).sqrt()
            };
            applied_gain_db = suggested;
            peq_suggestions.push(json!({
                "band": tb.label,
                "freqHz": round3(center_hz),
                "gainDb": round3(suggested),
                "q": 0.9,
                "reason": if suggested > 0.0 { "频段能量低于参考" } else { "频段能量高于参考" },
            }));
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

    Ok(json!({
        "targetPath": target_path.display().to_string(),
        "referencePath": reference_path.display().to_string(),
        "target": target.to_value(),
        "reference": reference.to_value(),
        "lufsDiffDb": lufs_diff,
        "peakDiffDb": round3(target.sample_peak_db - reference.sample_peak_db),
        "truePeakDiffDb": round3(target.true_peak_db - reference.true_peak_db),
        "crestDiffDb": round3(target.crest_db - reference.crest_db),
        "bandErrorSumPct": round3(error_sum_pct),
        "predictedBandErrorSumPct": round3(predicted_error_sum_pct),
        "bands": band_diffs,
        "peqSuggestions": peq_suggestions,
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

    // 3. Sidechain edges missing key consumer
    for edge in project.routing_graph.edges.values() {
        if matches!(edge.kind, yeban_model::RoutingKind::Sidechain)
            && let Some(dest) = project.tracks.get(&edge.destination_node)
        {
            let has_key_consumer = dest.devices.iter().any(|d| {
                !d.bypassed
                    && d.params.iter().any(|p| {
                        let n = p.name.to_ascii_lowercase();
                        n.starts_with("mb_")
                            || n == "compressor_enabled"
                            || n == "threshold_db"
                            || n.starts_with("gate_")
                    })
            });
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

    // 5. Correction devices summary (REQ-14)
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
        "info": {
            "notLoadedSampleCount": 0,
            "notLoadedSamplesSample": [],
            "embeddedSampleCount": project.embedded_samples.len(),
            "reachableAssetCount": reachable_count,
            "correctionDeviceCount": correction_count,
        }
    })
}
