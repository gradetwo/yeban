//! `slice_audio` / `polish_vocal` / `audio_to_midi`（T-FIX-2019866）：
//! 采样编辑三工具的 MCP 面。
//!
//! 实现只有一份，住在下沉的 `yeban-sample-edit`（CLI `--slice-audio`
//! 与本面共用）；本模块只做参数解析、响亮校验与计划/施加分界：
//! `plan` 完成全部计算（切片计划 / 精修样本 / 提取音符），`apply`
//! 只落盘——`dryRun` 因此不写任何文件。三工具都是文件面，不要求
//! 活跃工程，也不改工程文档。

use std::path::PathBuf;

use serde_json::Value;
use yeban_sample_edit::{
    AudioSlicerError, ExtractedMidiNote, NoiseGateParams, NoteEqBand, RefinedNote, SliceOptions,
    SlicePlan, SliceTransform, VocalPolishReport,
};

use super::error::{Fault, bounded_value_echo};
use super::{Plan, arg_optional_string, arg_str, arg_u64};
use crate::locale::{Locale, Msg};
use crate::tools::{ErrorCode, ToolCall, ToolResponse};

/// `polish_vocal.breathGaps` 的条数上限（与 schema `maxItems` 同值）。
/// 无上限时数万条气口区间/笔记条目可让一次调用长时间占住且输入原样回显；
/// 超限响亮拒绝 `parameterTooManyItems`（整批未执行），不静默截断。
pub const MAX_POLISH_VOCAL_BREATH_GAPS: usize = 4096;

/// `polish_vocal.notes` 的条数上限（与 schema `maxItems` 同值）。
pub const MAX_POLISH_VOCAL_NOTES: usize = 4096;

/// `polish_vocal.noteEqBands` 的条数上限（与 schema `maxItems` 同值）：
/// 每条频段都会在音符区间内逐采样串联滤波，5000 条实测约 1.5s，必须设硬上限。
pub const MAX_POLISH_VOCAL_EQ_BANDS: usize = 1024;

/// `slice_audio.cuts` 的条数上限（与 schema `maxItems` 同值）：每条切点都会
/// 写出一片 WAV，无上限可一次产生数千文件。
pub const MAX_SLICE_CUTS: usize = 1024;

/// `audio_to_midi.onsets` 的条数上限（与 schema `maxItems` 同值）。
pub const MAX_AUDIO_TO_MIDI_ONSETS: usize = 1024;

/// 三工具的计划产物（`Plan::SampleEdit` 的载荷）。
#[derive(Debug)]
pub enum SampleEditPlan {
    /// `slice_audio`：已算好的切片计划（落盘见 `apply`）。
    Slice(Box<SlicePlan>),
    /// `polish_vocal`：已精修的单声道样本（落盘见 `apply`）。
    Polish {
        /// 输入 WAV 路径。
        input: PathBuf,
        /// 输出 WAV 路径。
        out_path: PathBuf,
        /// 精修后的单声道样本。
        samples: Vec<f32>,
        /// 采样率（与输入一致）。
        sample_rate: u32,
        /// 精修收据读数。
        report: VocalPolishReport,
        /// 输入原始声道数。
        input_channels: usize,
        /// 处理前停顿段（房间底噪）RMS（dBFS）。
        pause_rms_before_dbfs: Option<f64>,
        /// 处理后停顿段 RMS（dBFS）。
        pause_rms_after_dbfs: Option<f64>,
        /// 输入混缩/相位/底噪告警（非阻断）。
        warnings: Vec<Value>,
    },
    /// `audio_to_midi`：已提取的音符（只读，不落盘）。
    Midi {
        /// 输入 WAV 路径。
        input: PathBuf,
        /// 换算 tick 用的速度。
        bpm: f64,
        /// 提取出的音符。
        notes: Vec<ExtractedMidiNote>,
        /// 空结果时的诊断标签（静音 / 立体声反相抵消 / 弱或无音高信号）。
        diagnostic: Option<&'static str>,
    },
}

impl SampleEditPlan {
    /// 工具名（预览信封的 `plan` 字段）。
    #[must_use]
    pub const fn op(&self) -> &'static str {
        match self {
            Self::Slice(_) => "slice_audio",
            Self::Polish { .. } => "polish_vocal",
            Self::Midi { .. } => "audio_to_midi",
        }
    }

    /// `dryRun` 预览载荷（只读；与施加响应同字段、少落盘事实）。
    #[must_use]
    pub fn preview(&self) -> Value {
        match self {
            Self::Slice(plan) => slice_value(plan, None, None),
            Self::Polish {
                input,
                out_path,
                samples,
                sample_rate,
                report,
                input_channels,
                pause_rms_before_dbfs,
                pause_rms_after_dbfs,
                warnings,
            } => polish_value(
                input,
                out_path,
                samples.len(),
                *sample_rate,
                report,
                *input_channels,
                *pause_rms_before_dbfs,
                *pause_rms_after_dbfs,
                warnings,
            ),
            Self::Midi {
                input,
                bpm,
                notes,
                diagnostic,
            } => midi_value(input, *bpm, notes, *diagnostic),
        }
    }

    /// 施加：切片 / 精修落盘，音频转 MIDI 只回数据。
    pub fn apply(&self) -> Result<ToolResponse, Fault> {
        match self {
            Self::Slice(plan) => {
                let report = yeban_sample_edit::write_slice_plan(plan).map_err(slicer_fault)?;
                Ok(ToolResponse::success(slice_value(
                    plan,
                    report.durability_warning.as_deref(),
                    Some(&report),
                )))
            }
            Self::Polish {
                input,
                out_path,
                samples,
                sample_rate,
                report,
                input_channels,
                pause_rms_before_dbfs,
                pause_rms_after_dbfs,
                warnings,
            } => {
                yeban_sample_edit::write_wav_mono(out_path, samples, *sample_rate)
                    .map_err(slicer_fault)?;
                Ok(ToolResponse::success(polish_value(
                    input,
                    out_path,
                    samples.len(),
                    *sample_rate,
                    report,
                    *input_channels,
                    *pause_rms_before_dbfs,
                    *pause_rms_after_dbfs,
                    warnings,
                )))
            }
            Self::Midi {
                input,
                bpm,
                notes,
                diagnostic,
            } => Ok(ToolResponse::success(midi_value(
                input,
                *bpm,
                notes,
                *diagnostic,
            ))),
        }
    }
}

fn slice_value(
    plan: &SlicePlan,
    durability_warning: Option<&str>,
    report: Option<&yeban_sample_edit::SliceReport>,
) -> Value {
    // ISS-MXX2MG2I / ISS-MXX2MGMM：slice_audio 的变形是破坏性内容变换
    // （stretch 重排/拉伸会抹掉音高细节，tape/shift 改音高或时值），回执必须逐项披露。
    let transform_warning = match plan.transform {
        SliceTransform::None => Value::Null,
        SliceTransform::Stretch { rate } => serde_json::json!({
            "code": "sliceTransformDestructive",
            "severity": "warning",
            "blocking": false,
            "transform": format!("stretch:{rate}"),
            "message": "stretch 会对每片做时域拉伸，可能破坏音高细节与瞬态；回执逐片写出的是变换后的内容，不是原片无损切分",
        }),
        // ISS-MY8J5P6U-08230C / ISS-MY9ZFUZF-80AE50：tape 带限重采样
        // 会滤除截止以上内容（加速防折叠混叠、降速防镜像泄漏），回执
        // 必须逐项披露 bandlimited/cutoffHz/sampleRate/nyquistHz，
        // 不得只报泛型重采样。rate==1 未施加截止，如实披露
        // bandlimited:false 与 cutoffHz=nyquistHz。
        SliceTransform::Tape { rate } => {
            let sample_rate = plan.files.first().map_or(0, |file| file.sample_rate);
            let nyquist_hz = f64::from(sample_rate) * 0.5;
            let (bandlimited, cutoff_hz, message) = if rate > 1.0 {
                let cutoff_hz = yeban_sample_edit::TAPE_BANDLIMIT_CUTOFF / f64::from(rate)
                    * f64::from(sample_rate);
                (
                    true,
                    cutoff_hz,
                    format!(
                        "tape 以变速变调方式重采样（音高与时值一起改变）；加速带限截止 {cutoff_hz:.0} Hz，源信号截止以上内容会被滤除以防折叠混叠"
                    ),
                )
            } else if rate < 1.0 {
                let cutoff_hz = yeban_sample_edit::TAPE_BANDLIMIT_CUTOFF * f64::from(sample_rate);
                (
                    true,
                    cutoff_hz,
                    format!(
                        "tape 以变速变调方式重采样（音高与时值一起改变）；降速带限截止 {cutoff_hz:.0} Hz，源信号截止以上内容会被滤除以防镜像泄漏"
                    ),
                )
            } else {
                (
                    false,
                    nyquist_hz,
                    "tape 以变速变调方式重采样（音高与时值一起改变）；rate=1 未施加带限截止"
                        .to_owned(),
                )
            };
            serde_json::json!({
                "code": "sliceTransformResample",
                "severity": "warning",
                "blocking": false,
                "transform": format!("tape:{rate}"),
                "bandlimited": bandlimited,
                "sampleRate": sample_rate,
                "cutoffHz": (cutoff_hz * 100.0).round() / 100.0,
                "nyquistHz": nyquist_hz,
                "message": message,
            })
        }
        SliceTransform::Shift { cents } => serde_json::json!({
            "code": "sliceTransformPitchShift",
            "severity": "warning",
            "blocking": false,
            "transform": format!("shift:{cents}"),
            "message": "shift 会对每片做音高移位（音色/共振峰随设置改变）",
        }),
    };
    let mut warnings: Vec<Value> = if transform_warning.is_null() {
        Vec::new()
    } else {
        vec![transform_warning]
    };
    let (stale_removed, stale_bytes, residual_files, residual_bytes) =
        report.map_or((0usize, 0u64, 0usize, 0u64), |report| {
            (
                report.stale_slices_removed,
                report.stale_bytes_removed,
                report.stale_residual_files,
                report.stale_residual_bytes,
            )
        });
    if residual_files > 0 {
        warnings.push(serde_json::json!({
            "code": "sliceStaleCleanupFailed",
            "severity": "warning",
            "blocking": false,
            "staleSlicesRemoved": stale_removed,
            "staleBytesRemoved": stale_bytes,
            "residualFiles": residual_files,
            "residualBytes": residual_bytes,
            "message": format!("重切后仍有 {residual_files} 个旧文件/备份残留（{residual_bytes} 字节），未能删除"),
        }));
    } else if stale_removed > 0 {
        warnings.push(serde_json::json!({
            "code": "sliceStaleSlicesRemoved",
            "severity": "info",
            "blocking": false,
            "staleSlicesRemoved": stale_removed,
            "staleBytesRemoved": stale_bytes,
            "residualFiles": 0,
            "residualBytes": 0,
            "message": format!("重切清理了 {stale_removed} 个旧前缀切片（{stale_bytes} 字节）"),
        }));
    }
    serde_json::json!({
        "input": plan.input.display().to_string(),
        "outDir": plan.out_dir.display().to_string(),
        "sfzPath": plan.sfz_path.display().to_string(),
        "slices": plan.slices(),
        "transform": plan.transform.label(),
        "baseKey": plan.base_key,
        "droppedLeadingFrames": plan.dropped_leading_frames,
        "files": plan.files.iter().map(|file| file.name.clone()).collect::<Vec<_>>(),
        "durabilityWarning": durability_warning,
        "staleSlicesRemoved": stale_removed,
        "staleBytesRemoved": stale_bytes,
        "staleResidualFiles": residual_files,
        "staleResidualBytes": residual_bytes,
        "warnings": warnings,
    })
}

#[allow(clippy::too_many_arguments)]
fn polish_value(
    input: &std::path::Path,
    out_path: &std::path::Path,
    sample_count: usize,
    sample_rate: u32,
    report: &VocalPolishReport,
    input_channels: usize,
    pause_rms_before_dbfs: Option<f64>,
    pause_rms_after_dbfs: Option<f64>,
    warnings: &[Value],
) -> Value {
    serde_json::json!({
        "input": input.display().to_string(),
        "outPath": out_path.display().to_string(),
        "sampleRate": sample_rate,
        "samples": sample_count,
        "inputChannels": input_channels,
        "outputChannels": 1,
        "gatedSamples": report.gated_samples,
        "gatedSamplesSemantics": "samples actually attenuated by noise gate (gain < 0.999)",
        "breathSpans": report.breath_spans,
        "eqAppliedBands": report.eq_applied_bands,
        "inputRmsDbfs": report.input_rms_dbfs,
        "denoisedRmsDbfs": report.denoised_rms_dbfs,
        "outputRmsDbfs": report.output_rms_dbfs,
        "noiseProfileConfidence": report.noise_profile_confidence,
        "pauseRmsBeforeDbfs": pause_rms_before_dbfs,
        "pauseRmsAfterDbfs": pause_rms_after_dbfs,
        "warnings": warnings,
    })
}

fn frame_rms_db(samples: &[f32], start: usize, end: usize) -> f64 {
    if end <= start {
        return -150.0;
    }
    let sum: f64 = samples[start..end]
        .iter()
        .map(|&v| f64::from(v) * f64::from(v))
        .sum();
    let rms = (sum / (end - start) as f64).sqrt();
    if rms <= 1e-7 {
        -150.0
    } else {
        (20.0 * rms.log10()).max(-150.0)
    }
}

/// 以 20ms 帧的最低四分位 RMS 中位数估计停顿/房间底噪（dBFS）。
fn pause_rms_dbfs(samples: &[f32], sample_rate: u32) -> Option<f64> {
    let frame = ((sample_rate as usize / 50).max(16)).min(samples.len().max(16));
    if samples.len() < frame {
        return Some(frame_rms_db(samples, 0, samples.len()));
    }
    let mut rms: Vec<f64> = (0..=samples.len() - frame)
        .step_by(frame)
        .map(|start| frame_rms_db(samples, start, start + frame))
        .collect();
    rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let take = (rms.len() / 4).max(1);
    Some(rms[..take].iter().sum::<f64>() / take as f64)
}

fn restore_room_tone(
    target_db: f64,
    raw: &[f32],
    processed: &[f32],
    sample_rate: u32,
    before_db: f64,
) -> Vec<f32> {
    let frame = (sample_rate as usize / 50).max(16);
    let n_frames = processed.len().div_ceil(frame);
    let mut weights = vec![0.0_f64; n_frames];
    for (idx, w) in weights.iter_mut().enumerate() {
        let start = idx * frame;
        let end = (start + frame).min(processed.len());
        let out_db = frame_rms_db(processed, start, end);
        // 仅在输出已跌到目标底噪附近/以下的停顿段回填原始底噪，人声段不动。
        *w = ((target_db + 12.0 - out_db) / 12.0).clamp(0.0, 1.0);
    }
    let before_amp = 10.0_f64.powf(before_db / 20.0).max(1e-7);
    let target_amp = 10.0_f64.powf(target_db / 20.0);
    let scale = target_amp / before_amp;
    let mut out = processed.to_vec();
    for (idx, sample) in out.iter_mut().enumerate() {
        let fi = idx / frame;
        let prev = weights[fi.saturating_sub(1)];
        let next = weights[(fi + 1).min(n_frames - 1)];
        let t = (idx % frame) as f64 / frame as f64;
        let w = prev + (next - prev) * t;
        if let Some(&r) = raw.get(idx) {
            *sample += (f64::from(r) * scale * w) as f32;
        }
    }
    out
}

fn midi_value(
    input: &std::path::Path,
    bpm: f64,
    notes: &[ExtractedMidiNote],
    diagnostic: Option<&'static str>,
) -> Value {
    let mut value = serde_json::json!({
        "input": input.display().to_string(),
        "bpm": bpm,
        "noteCount": notes.len(),
        "notes": notes.iter().map(|note| serde_json::json!({
            "startTick": note.start_tick,
            "durationTicks": note.duration_ticks,
            "pitch": note.pitch,
            "velocity": note.velocity,
            "confidence": note.confidence,
        })).collect::<Vec<_>>(),
    });
    if let Some(diag) = diagnostic
        && let Some(obj) = value.as_object_mut()
    {
        obj.insert("diagnostic".to_owned(), Value::from(diag));
    }
    value
}

/// `yeban-sample-edit` 失败 → 契约错误码（响亮，不静默降级）。
fn slicer_fault(error: AudioSlicerError) -> Fault {
    let (code, reason) = match &error {
        AudioSlicerError::NotAFile { .. } => (ErrorCode::FileNotFound, "inputNotAFile"),
        AudioSlicerError::Read { .. } => (ErrorCode::FileNotFound, "inputUnreadable"),
        AudioSlicerError::TooLarge { .. } => (ErrorCode::InvalidParameterRange, "inputTooLarge"),
        AudioSlicerError::Decode { .. } => (ErrorCode::InvalidParameterRange, "inputDecodeFailed"),
        AudioSlicerError::EmptyAudio { .. } => (ErrorCode::InvalidParameterRange, "inputEmpty"),
        AudioSlicerError::Transform { .. } => (ErrorCode::InvalidParameterRange, "transformFailed"),
        AudioSlicerError::InvalidCut { .. } => (ErrorCode::InvalidParameterRange, "invalidCut"),
        AudioSlicerError::BaseKeyOverflow { .. } => {
            (ErrorCode::InvalidParameterRange, "baseKeyOverflow")
        }
        AudioSlicerError::Write { .. } => (ErrorCode::IoError, "outputWriteFailed"),
    };
    fault_json!(domain_with_data, code, error.to_string(), "reason": reason)
}

fn require_path(call: &ToolCall, name: &str) -> Result<PathBuf, Fault> {
    let raw = arg_str(call, name).filter(|value| !value.is_empty()).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{name}` 必须是非空路径字符串"), "reason": "parameterRequired",
            "parameter": name)
    })?;
    Ok(PathBuf::from(raw))
}

fn too_many_items(parameter: &str, received: usize, max_items: usize) -> Fault {
    fault_json!(invalid_param,
        format!("`{parameter}` 有 {received} 项，超过上限 {max_items}；整批拒绝、未执行任何处理，请分批或缩小输入"),
        "reason": "parameterTooManyItems",
        "parameter": parameter,
        "received": received,
        "maxItems": max_items,
        "hint": format!("每次最多传 {max_items} 项；长素材请按段/按章分批调用"))
}

fn ensure_item_limit(parameter: &str, items: &[Value], max_items: usize) -> Result<(), Fault> {
    if items.len() > max_items {
        return Err(too_many_items(parameter, items.len(), max_items));
    }
    Ok(())
}

fn optional_number(call: &ToolCall, name: &str) -> Result<Option<f64>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or_else(|| {
                fault_json!(invalid_param, format!("`{name}` 必须是有限数, 实际收到 {}", bounded_value_echo(value)), "reason": "parameterMustBeFiniteNumber",
                    "parameter": name,
                    "received": value.clone())
            }),
    }
}

fn number_list(call: &ToolCall, name: &str) -> Result<Option<Vec<f64>>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let number = item.as_f64().filter(|number| number.is_finite()).ok_or_else(|| {
                    fault_json!(invalid_param, format!("`{name}` 的每一项都必须是有限数, 实际收到 {}", bounded_value_echo(item)), "reason": "parameterItemsMustBeFiniteNumbers",
                        "parameter": name,
                        "received": item.clone())
                })?;
                values.push(number);
            }
            Ok(Some(values))
        }
        Some(value) => Err(
            fault_json!(invalid_param, format!("`{name}` 必须是数字数组, 实际收到 {}", bounded_value_echo(value)), "reason": "parameterMustBeNumberArray",
                "parameter": name,
                "received": value.clone()),
        ),
    }
}

/// 拒绝会被 `slice_audio` 静默忽略的参数组合：显式 `cuts` 与
/// `mode`/检测阈值/间隔参数互斥；自动检测模式下不属于该 mode 的检测参数也响亮拒绝。
fn reject_ignored_slice_options(call: &ToolCall, options: &SliceOptions) -> Result<(), Fault> {
    if options.cuts.is_some() {
        let fields = ["mode", "thresholdDb", "minGapMs", "minSilenceMs"];
        if let Some(field) = fields
            .into_iter()
            .find(|field| call.arguments.contains_key(*field))
        {
            let hint = if field == "mode" {
                "显式 cuts 即手工切点，mode 不生效；删除 mode 只保留 cuts，或删除 cuts 改用自动检测"
            } else {
                "显式 cuts 不使用检测阈值/最小间隔/最小静音参数；删除这些参数，或删除 cuts 改用 mode 自动检测"
            };
            return Err(fault_json!(
                invalid_param,
                format!("`{field}` 与显式 `cuts` 冲突，继续执行会静默忽略 `{field}`"),
                "reason": "sliceParameterIgnoredWithCuts",
                "parameter": field,
                "conflictWith": "cuts",
                "hint": hint,
            ));
        }
        return Ok(());
    }
    let (ignored, mode_name, hint) = match options.mode {
        yeban_sample_edit::SliceMode::Onsets if call.arguments.contains_key("minSilenceMs") => (
            "minSilenceMs",
            "onsets",
            "minSilenceMs 只在 stripSilence / trimSilence 下生效；删除它或切换 mode",
        ),
        yeban_sample_edit::SliceMode::StripSilence | yeban_sample_edit::SliceMode::TrimSilence
            if call.arguments.contains_key("minGapMs") =>
        {
            (
                "minGapMs",
                "stripSilence/trimSilence",
                "minGapMs 只用于 onsets 合并相邻切点；删除它或切换 mode 为 onsets",
            )
        }
        _ => return Ok(()),
    };
    Err(fault_json!(
        invalid_param,
        format!("`{ignored}` 在 mode={mode_name} 下不生效，拒绝静默忽略"),
        "reason": "sliceParameterIgnoredByMode",
        "parameter": ignored,
        "mode": mode_name,
        "hint": hint,
    ))
}

/// `slice_audio` 规划：参数与 CLI `--slice-audio` 对齐，只算不写。
pub fn plan_slice_audio(call: &ToolCall) -> Result<Plan, Fault> {
    let input = require_path(call, "path")?;
    let out_dir = require_path(call, "outDir")?;
    let mut options = SliceOptions::default();
    if let Some(spec) = arg_optional_string(call, "transform")? {
        options.transform = SliceTransform::parse(spec).map_err(|reason| {
            fault_json!(invalid_param, reason, "reason": "invalidTransform",
                "parameter": "transform",
                "expected": "none | tape:<0.25..=4> | shift:<-1200..=1200> | stretch:<0.25..=4>")
        })?;
    }
    if let Some(base_key) = arg_u64(call, "baseKey")? {
        options.base_key = u8::try_from(base_key).map_err(|_| {
            fault_json!(invalid_param, format!("`baseKey` 必须是 0..=127 的整数, 实际收到 {base_key}"), "reason": "parameterOutOfRange",
                "parameter": "baseKey",
                "expected": "0..=127",
                "received": base_key)
        })?;
    }
    if let Some(cuts) = number_list(call, "cuts")? {
        if cuts.len() > MAX_SLICE_CUTS {
            return Err(too_many_items("cuts", cuts.len(), MAX_SLICE_CUTS));
        }
        options.cuts = Some(cuts);
    }
    if let Some(min_gap_ms) = optional_number(call, "minGapMs")? {
        // ISS-MY7DVIOJ: bound minGapMs to 0..=60_000 ms (60 seconds).
        if !min_gap_ms.is_finite() || !(0.0..=60_000.0).contains(&min_gap_ms) {
            return Err(
                fault_json!(invalid_param, format!("`minGapMs` 必须是 0..=60000 的有限数, 实际收到 {min_gap_ms}"), "reason": "parameterOutOfRange",
                    "parameter": "minGapMs",
                    "expected": "0..=60000",
                    "received": min_gap_ms),
            );
        }
        options.min_gap_ms = min_gap_ms as f32;
    }
    if let Some(threshold_db) = optional_number(call, "thresholdDb")? {
        // ISS-MXSKMVDC: bound thresholdDb to -120..=0 dBFS.
        if !threshold_db.is_finite() || !(-120.0..=0.0).contains(&threshold_db) {
            return Err(
                fault_json!(invalid_param, format!("`thresholdDb` 必须是 -120..=0 的有限数, 实际收到 {threshold_db}"), "reason": "parameterOutOfRange",
                    "parameter": "thresholdDb",
                    "expected": "-120..=0",
                    "received": threshold_db),
            );
        }
        options.threshold_db = threshold_db as f32;
    }
    if let Some(mode) = arg_optional_string(call, "mode")? {
        options.mode = yeban_sample_edit::SliceMode::parse(mode).map_err(|reason| {
            fault_json!(invalid_param, reason, "reason": "invalidSliceMode",
                "parameter": "mode",
                "expected": "onsets | stripSilence | trimSilence")
        })?;
    }
    if let Some(min_silence_ms) = optional_number(call, "minSilenceMs")? {
        if min_silence_ms < 0.0 {
            return Err(
                fault_json!(invalid_param, format!("`minSilenceMs` must be non-negative, got {min_silence_ms}"), "reason": "parameterOutOfRange",
                    "parameter": "minSilenceMs",
                    "expected": ">= 0",
                    "received": min_silence_ms),
            );
        }
        options.min_silence_ms = min_silence_ms as f32;
    }
    reject_ignored_slice_options(call, &options)?;
    let overwrite = super::arg_bool(call, "overwrite", false);
    let preflight = yeban_sample_edit::preflight_slice_audio_targets(&input, &out_dir, &options)
        .map_err(slicer_fault)?;
    super::store::guard_directory_output(&out_dir, None)?;
    let mut preflight_targets = preflight.targets;
    preflight_targets.push(preflight.sfz_path);
    check_slice_output_targets(preflight_targets, overwrite)?;
    let plan = yeban_sample_edit::plan_slice_audio_file(&input, &out_dir, &options)
        .map_err(slicer_fault)?;
    let mut targets: Vec<std::path::PathBuf> = plan
        .files
        .iter()
        .map(|file| plan.out_dir.join(&file.name))
        .collect();
    targets.push(plan.sfz_path.clone());
    check_slice_output_targets(targets, overwrite)?;
    Ok(Plan::SampleEdit(Box::new(SampleEditPlan::Slice(Box::new(
        plan,
    )))))
}

fn check_slice_output_targets(
    targets: impl IntoIterator<Item = std::path::PathBuf>,
    overwrite: bool,
) -> Result<(), Fault> {
    for target in targets {
        if let Ok(meta) = target.symlink_metadata() {
            let is_special_or_dir = meta.is_dir() || target.metadata().is_ok_and(|m| !m.is_file());
            if is_special_or_dir {
                return Err(fault_json!(
                    invalid_param,
                    format!("output target is not a regular file (FIFO/device/socket/dir/dangling symlink): {}", target.display()),
                    "reason": "outputTargetNotRegularFile",
                    "path": target.display().to_string(),
                ));
            }
            if !overwrite {
                return Err(fault_json!(
                    conflict,
                    format!("output target already exists, refusing to overwrite: {}", target.display()),
                    "reason": "exportTargetExists",
                    "path": target.display().to_string(),
                ));
            }
            if meta.file_type().is_symlink() && target.metadata().is_err() {
                return Err(fault_json!(
                    invalid_param,
                    format!("output target is not a regular file (FIFO/device/socket/dir/dangling symlink): {}", target.display()),
                    "reason": "outputTargetNotRegularFile",
                    "path": target.display().to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn breath_gaps(call: &ToolCall) -> Result<Vec<(f64, f64)>, Fault> {
    match call.arguments.get("breathGaps") {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            ensure_item_limit("breathGaps", items, MAX_POLISH_VOCAL_BREATH_GAPS)?;
            let mut gaps = Vec::with_capacity(items.len());
            for item in items {
                let pair = item.as_array().filter(|pair| pair.len() == 2).ok_or_else(|| {
                    fault_json!(invalid_param, format!("`breathGaps` 的每一项都必须是 [startS, endS] 二元数组, 实际收到 {}", bounded_value_echo(item)), "reason": "parameterItemsMustBePairs",
                        "parameter": "breathGaps",
                        "received": item.clone())
                })?;
                let mut bounds = [0.0_f64; 2];
                for (slot, bound) in bounds.iter_mut().zip(pair) {
                    *slot = bound.as_f64().filter(|number| number.is_finite()).ok_or_else(|| {
                        fault_json!(invalid_param, format!("`breathGaps` 的起止都必须是有限数, 实际收到 {}", bounded_value_echo(bound)), "reason": "parameterItemsMustBeFiniteNumbers",
                            "parameter": "breathGaps",
                            "received": bound.clone())
                    })?;
                }
                // ISS-MXSHEQCB: reject negative or inverted breath gap intervals loudly.
                if bounds[0] < 0.0 || bounds[1] <= bounds[0] {
                    return Err(fault_json!(
                        invalid_param,
                        format!("`breathGaps` 区间必须满足 0 <= startS < endS, 实际收到 [{}, {}]", bounds[0], bounds[1]),
                        "reason": "parameterOutOfRange",
                        "parameter": "breathGaps",
                        "received": [bounds[0], bounds[1]],
                    ));
                }
                gaps.push((bounds[0], bounds[1]));
            }
            Ok(gaps)
        }
        Some(value) => Err(
            fault_json!(invalid_param, format!("`breathGaps` 必须是 [startS, endS] 数组的数组, 实际收到 {}", bounded_value_echo(value)), "reason": "parameterMustBePairArray",
                "parameter": "breathGaps",
                "received": value.clone()),
        ),
    }
}

fn object_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    parameter: &str,
    field: &str,
) -> Result<&'a Value, Fault> {
    object.get(field).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{parameter}` 的每一项都必须带 `{field}`"), "reason": "parameterFieldRequired",
            "parameter": parameter,
            "field": field)
    })
}

fn finite_field(
    object: &serde_json::Map<String, Value>,
    parameter: &str,
    field: &str,
) -> Result<f64, Fault> {
    let value = object_field(object, parameter, field)?;
    value.as_f64().filter(|number| number.is_finite()).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{parameter}.{field}` 必须是有限数, 实际收到 {}", bounded_value_echo(value)), "reason": "parameterFieldMustBeFiniteNumber",
            "parameter": parameter,
            "field": field,
            "received": value.clone())
    })
}

fn reject_unknown_fields(
    object: &serde_json::Map<String, Value>,
    parameter: &str,
    known: &[&str],
) -> Result<(), Fault> {
    for key in object.keys() {
        if !known.contains(&key.as_str()) {
            return Err(
                fault_json!(invalid_param, format!("`{parameter}` 不认识字段 `{key}`"), "reason": "parameterFieldUnknown",
                    "parameter": parameter,
                    "field": key),
            );
        }
    }
    Ok(())
}

fn refined_notes(call: &ToolCall) -> Result<Vec<RefinedNote>, Fault> {
    const FIELDS: [&str; 7] = [
        "preS",
        "vopS",
        "offS",
        "anchored",
        "confidence",
        "f0MedianHz",
        "hnrDb",
    ];
    match call.arguments.get("notes") {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            ensure_item_limit("notes", items, MAX_POLISH_VOCAL_NOTES)?;
            let mut notes = Vec::with_capacity(items.len());
            for item in items {
                let object = item.as_object().ok_or_else(|| {
                    fault_json!(invalid_param, format!("`notes` 的每一项都必须是对象, 实际收到 {}", bounded_value_echo(item)), "reason": "parameterItemsMustBeObjects",
                        "parameter": "notes",
                        "received": item.clone())
                })?;
                reject_unknown_fields(object, "notes", &FIELDS)?;
                let anchored = object_field(object, "notes", "anchored")?
                    .as_bool()
                    .ok_or_else(|| {
                        fault_json!(invalid_param, "`notes.anchored` 必须是布尔", "reason": "parameterFieldMustBeBoolean",
                            "parameter": "notes",
                            "field": "anchored")
                    })?;
                notes.push(RefinedNote {
                    pre_s: finite_field(object, "notes", "preS")?,
                    vop_s: finite_field(object, "notes", "vopS")?,
                    off_s: finite_field(object, "notes", "offS")?,
                    anchored,
                    confidence: finite_field(object, "notes", "confidence")?,
                    f0_median_hz: finite_field(object, "notes", "f0MedianHz")?,
                    hnr_db: finite_field(object, "notes", "hnrDb")?,
                });
            }
            Ok(notes)
        }
        Some(value) => Err(
            fault_json!(invalid_param, format!("`notes` 必须是对象数组, 实际收到 {}", bounded_value_echo(value)), "reason": "parameterMustBeObjectArray",
                "parameter": "notes",
                "received": value.clone()),
        ),
    }
}

fn note_eq_bands(call: &ToolCall) -> Result<Vec<NoteEqBand>, Fault> {
    const FIELDS: [&str; 4] = ["noteIndex", "centerHz", "gainDb", "q"];
    match call.arguments.get("noteEqBands") {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            ensure_item_limit("noteEqBands", items, MAX_POLISH_VOCAL_EQ_BANDS)?;
            let mut bands = Vec::with_capacity(items.len());
            for item in items {
                let object = item.as_object().ok_or_else(|| {
                    fault_json!(invalid_param, format!("`noteEqBands` 的每一项都必须是对象, 实际收到 {}", bounded_value_echo(item)), "reason": "parameterItemsMustBeObjects",
                        "parameter": "noteEqBands",
                        "received": item.clone())
                })?;
                reject_unknown_fields(object, "noteEqBands", &FIELDS)?;
                let note_index = object_field(object, "noteEqBands", "noteIndex")?
                    .as_u64()
                    .and_then(|value| usize::try_from(value).ok())
                    .ok_or_else(|| {
                        fault_json!(invalid_param, "`noteEqBands.noteIndex` 必须是非负整数", "reason": "parameterFieldMustBeNonNegativeInteger",
                            "parameter": "noteEqBands",
                            "field": "noteIndex")
                    })?;
                let center_hz = finite_field(object, "noteEqBands", "centerHz")? as f32;
                let gain_db = finite_field(object, "noteEqBands", "gainDb")? as f32;
                let q = finite_field(object, "noteEqBands", "q")? as f32;
                if !(-36.0..=36.0).contains(&gain_db) {
                    return Err(fault_json!(
                        invalid_param,
                        format!("`noteEqBands.gainDb` must be within -36..=36 dB, got {gain_db}"),
                        "reason": "parameterOutOfRange",
                        "parameter": "noteEqBands.gainDb",
                        "expected": "-36..=36",
                        "received": gain_db
                    ));
                }
                if !(0.05..=32.0).contains(&q) {
                    return Err(fault_json!(
                        invalid_param,
                        format!("`noteEqBands.q` must be within 0.05..=32, got {q}"),
                        "reason": "parameterOutOfRange",
                        "parameter": "noteEqBands.q",
                        "expected": "0.05..=32",
                        "received": q
                    ));
                }
                if center_hz <= 0.0 {
                    return Err(fault_json!(
                        invalid_param,
                        format!("`noteEqBands.centerHz` must be > 0, got {center_hz}"),
                        "reason": "parameterOutOfRange",
                        "parameter": "noteEqBands.centerHz",
                        "expected": "> 0",
                        "received": center_hz
                    ));
                }
                bands.push(NoteEqBand {
                    note_index,
                    center_hz,
                    gain_db,
                    q,
                });
            }
            Ok(bands)
        }
        Some(value) => Err(
            fault_json!(invalid_param, format!("`noteEqBands` 必须是对象数组, 实际收到 {}", bounded_value_echo(value)), "reason": "parameterMustBeObjectArray",
                "parameter": "noteEqBands",
                "received": value.clone()),
        ),
    }
}

/// `polish_vocal` 规划：读 WAV → 精修（噪声门 / 气口 / 逐音符 EQ），只算不写。
pub fn plan_polish_vocal(call: &ToolCall) -> Result<Plan, Fault> {
    let input = require_path(call, "path")?;
    let out_path = require_path(call, "outPath")?;
    let overwrite = super::arg_bool(call, "overwrite", false);
    if let Ok(meta) = out_path.symlink_metadata() {
        let is_special_or_dir = meta.is_dir() || out_path.metadata().is_ok_and(|m| !m.is_file());
        if is_special_or_dir {
            return Err(fault_json!(
                invalid_param,
                format!("output target is not a regular file (FIFO/device/socket/dir/dangling symlink): {}", out_path.display()),
                "reason": "outputTargetNotRegularFile",
                "path": out_path.display().to_string(),
            ));
        }
        if !overwrite {
            return Err(fault_json!(
                conflict,
                format!("output target already exists, refusing to overwrite: {}", out_path.display()),
                "reason": "exportTargetExists",
                "path": out_path.display().to_string(),
            ));
        }
        if meta.file_type().is_symlink() && out_path.metadata().is_err() {
            return Err(fault_json!(
                invalid_param,
                format!("output target is not a regular file (FIFO/device/socket/dir/dangling symlink): {}", out_path.display()),
                "reason": "outputTargetNotRegularFile",
                "path": out_path.display().to_string(),
            ));
        }
    }
    let mut gate_params = NoiseGateParams::default();
    if let Some(threshold_db) = optional_number(call, "gateThresholdDb")? {
        if !(-80.0..=0.0).contains(&threshold_db) {
            return Err(
                fault_json!(invalid_param, format!("`gateThresholdDb` 必须是 -80..=0 的有限数, 实际收到 {threshold_db}"), "reason": "parameterOutOfRange",
                    "parameter": "gateThresholdDb",
                    "expected": "-80..=0",
                    "received": threshold_db),
            );
        }
        gate_params.threshold_db = threshold_db as f32;
    }
    let gaps = breath_gaps(call)?;
    let notes = refined_notes(call)?;
    let bands = note_eq_bands(call)?;
    let load_info =
        yeban_sample_edit::load_wav_mono_with_info_for_polish(&input).map_err(slicer_fault)?;
    let mono = load_info.mono;
    let sample_rate = load_info.sample_rate;
    let input_channels = load_info.channels;
    let mut warnings = Vec::new();
    if input_channels > 1 {
        let phase_cancelled = load_info.diagnostic == "phaseCancelledStereo";
        warnings.push(serde_json::json!({
            "code": if phase_cancelled { "stereoPhaseCancellation" } else { "monoDownmix" },
            "severity": "warning",
            "blocking": false,
            "inputChannels": input_channels,
            "outputChannels": 1,
            "diagnostic": load_info.diagnostic,
            "hint": "polish_vocal 固定按单声道处理并输出单声道：多声道输入按 (L+R)/2 混缩，立体声信息不保留；反相输入会在混缩时抵消。需要保留立体声请改用其他处理链。",
        }));
    }
    let nyquist = sample_rate as f32 / 2.0;
    let duration_s = if sample_rate > 0 {
        mono.len() as f64 / f64::from(sample_rate)
    } else {
        0.0
    };
    for band in &bands {
        let Some(note) = notes.get(band.note_index) else {
            return Err(fault_json!(
                invalid_param,
                format!("`noteEqBands.noteIndex` {} out of range (notes len {})", band.note_index, notes.len()),
                "reason": "parameterOutOfRange",
                "parameter": "noteEqBands.noteIndex",
                "received": band.note_index
            ));
        };
        if !note.anchored {
            return Err(fault_json!(
                invalid_param,
                format!("`noteEqBands.noteIndex` {} references an unanchored note", band.note_index),
                "reason": "noteNotAnchored",
                "parameter": "noteEqBands.noteIndex",
                "received": band.note_index
            ));
        }
        if note.pre_s < 0.0 || note.off_s <= note.pre_s || note.off_s > duration_s {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "note {} interval out of audio bounds [0, {duration_s:.3}] (preS={}, offS={})",
                    band.note_index, note.pre_s, note.off_s
                ),
                "reason": "parameterOutOfRange",
                "parameter": "notes",
                "received": band.note_index
            ));
        }
        if band.center_hz >= nyquist {
            return Err(fault_json!(
                invalid_param,
                format!("`noteEqBands.centerHz` {} must be < {nyquist} Hz", band.center_hz),
                "reason": "parameterOutOfRange",
                "parameter": "noteEqBands.centerHz",
                "expected": format!("(0, {nyquist})"),
                "received": band.center_hz
            ));
        }
    }
    let denoise = if let Some(strength) = optional_number(call, "denoiseStrength")? {
        if !(0.0..=1.0).contains(&strength) {
            return Err(
                fault_json!(invalid_param, format!("`denoiseStrength` must be in 0..=1, got {strength}"), "reason": "parameterOutOfRange",
                    "parameter": "denoiseStrength",
                    "expected": "0..=1",
                    "received": strength),
            );
        }
        Some(yeban_sample_edit::SpectralDenoiseConfig {
            strength: strength as f32,
            ..yeban_sample_edit::SpectralDenoiseConfig::default()
        })
    } else {
        None
    };
    let noise_floor_target_db = optional_number(call, "noiseFloorTargetDb")?;
    if let Some(target) = noise_floor_target_db
        && !(-90.0..=-20.0).contains(&target)
    {
        return Err(fault_json!(invalid_param,
            format!("`noiseFloorTargetDb` must be in -90..=-20 dBFS, got {target}"),
            "reason": "parameterOutOfRange", "parameter": "noiseFloorTargetDb",
            "expected": "-90..=-20", "received": target));
    }
    let (mut samples, report) = yeban_sample_edit::polish_vocal_mono_with_denoise(
        &mono,
        sample_rate,
        gate_params,
        denoise,
        &gaps,
        &notes,
        &bands,
    );
    if let Some(cfg) = denoise.filter(|cfg| cfg.strength > 0.0) {
        let attenuation_db = report.input_rms_dbfs - report.output_rms_dbfs;
        if report.input_rms_dbfs > -50.0 && attenuation_db > 12.0 {
            warnings.push(serde_json::json!({
                "code": "denoiseOverSuppression",
                "severity": "warning",
                "blocking": false,
                "strength": cfg.strength,
                "inputRmsDbfs": report.input_rms_dbfs,
                "denoisedRmsDbfs": report.denoised_rms_dbfs,
                "outputRmsDbfs": report.output_rms_dbfs,
                "attenuationDb": attenuation_db,
                "noiseProfileConfidence": report.noise_profile_confidence,
                "hint": "谱减降噪使有效信号衰减超过 12dB：连续语音/无停顿素材缺少静音噪声剖面，请先在停顿处采样噪声或降低 denoiseStrength，或改用其他降噪工具。",
            }));
        }
        if report.noise_profile_confidence < 0.35 {
            warnings.push(serde_json::json!({
                "code": "noiseProfileLowConfidence",
                "severity": "warning",
                "blocking": false,
                "noiseProfileConfidence": report.noise_profile_confidence,
                "hint": "输入缺少足够静音/停顿段，估计的噪声剖面可能是语音本身；结果可能过度衰减，请检查试听或提供停顿时长。",
            }));
        }
    }
    let pause_rms_before_dbfs = pause_rms_dbfs(&mono, sample_rate);
    if let (Some(target), Some(before)) = (noise_floor_target_db, pause_rms_before_dbfs) {
        samples = restore_room_tone(target, &mono, &samples, sample_rate, before);
    }
    let pause_rms_after_dbfs = pause_rms_dbfs(&samples, sample_rate);
    if let (Some(before), Some(after)) = (pause_rms_before_dbfs, pause_rms_after_dbfs)
        && after < -100.0
    {
        warnings.push(serde_json::json!({
            "code": "roomToneRemovedToDigitalSilence",
            "severity": "warning",
            "blocking": false,
            "pauseRmsBeforeDbfs": before,
            "pauseRmsAfterDbfs": after,
            "hint": "处理把停顿/房间底噪清到了近数字静音（<-100 dBFS）：剪辑点会与未处理段产生底噪断崖；可设置 noiseFloorTargetDb（如 -60）在停顿段保留房间底噪。",
        }));
    }
    Ok(Plan::SampleEdit(Box::new(SampleEditPlan::Polish {
        input,
        out_path,
        samples,
        sample_rate,
        report,
        input_channels,
        pause_rms_before_dbfs,
        pause_rms_after_dbfs,
        warnings,
    })))
}

/// `audio_to_midi` 规划：读 WAV → 按粗 onset 逐段提取音符（只读）。
pub fn plan_audio_to_midi(call: &ToolCall, locale: Locale) -> Result<Plan, Fault> {
    let input = require_path(call, "path")?;
    let bpm = optional_number(call, "bpm")?.unwrap_or(120.0);
    // ISS-MXSKMPA3-4C7984: bound bpm to finite (0.0, 999.0] matching project MAX_BPM.
    if !bpm.is_finite() || bpm <= 0.0 || bpm > yeban_model::project::MAX_BPM {
        return Err(
            fault_json!(invalid_param, format!("`bpm` 必须是 (0, {}] 内的有限数, 实际收到 {bpm}", yeban_model::project::MAX_BPM), "reason": "parameterOutOfRange",
                "parameter": "bpm",
                "expected": format!("(0, {}]", yeban_model::project::MAX_BPM),
                "received": bpm),
        );
    }
    let onsets = number_list(call, "onsets")?.ok_or_else(|| {
        fault_json!(invalid_param, locale.render(Msg::OnsetsRequired, &[]), "reason": "parameterRequired",
            "parameter": "onsets")
    })?;
    if onsets.is_empty() {
        return Err(
            fault_json!(invalid_param, locale.render(Msg::OnsetsEmpty, &[]), "reason": "parameterMustBeNonEmpty",
                "parameter": "onsets"),
        );
    }
    if onsets.len() > MAX_AUDIO_TO_MIDI_ONSETS {
        return Err(too_many_items(
            "onsets",
            onsets.len(),
            MAX_AUDIO_TO_MIDI_ONSETS,
        ));
    }
    let (mono, sample_rate, diag) =
        yeban_sample_edit::load_wav_mono_with_diagnostic(&input).map_err(slicer_fault)?;
    let duration_secs = if sample_rate > 0 {
        mono.len() as f64 / f64::from(sample_rate)
    } else {
        0.0
    };
    let mut prev: Option<f64> = None;
    for (idx, &onset) in onsets.iter().enumerate() {
        if !onset.is_finite() || onset < 0.0 {
            return Err(fault_json!(
                invalid_param,
                format!("`onsets[{idx}]` 必须是 ≥ 0 的有限秒数, 实际收到 {onset}"),
                "reason": "parameterOutOfRange",
                "parameter": format!("onsets[{idx}]"),
                "received": onset,
            ));
        }
        if let Some(p) = prev
            && onset <= p
        {
            return Err(fault_json!(
                invalid_param,
                format!("`onsets[{idx}]` ({onset}) 必须严格大于前一项 ({p})（不得乱序或重复）"),
                "reason": "parameterOutOfOrder",
                "parameter": format!("onsets[{idx}]"),
                "received": onset,
                "previous": p,
            ));
        }
        if onset >= duration_secs {
            return Err(fault_json!(
                invalid_param,
                format!("`onsets[{idx}]` ({onset}s) 超出音频时长 ({duration_secs:.6}s)"),
                "reason": "parameterOutOfRange",
                "parameter": format!("onsets[{idx}]"),
                "received": onset,
                "durationSeconds": duration_secs,
            ));
        }
        prev = Some(onset);
    }
    let notes = yeban_sample_edit::audio_to_midi_notes(&mono, sample_rate, bpm, &onsets);
    let diagnostic = notes.is_empty().then_some(diag);
    Ok(Plan::SampleEdit(Box::new(SampleEditPlan::Midi {
        input,
        bpm,
        notes,
        diagnostic,
    })))
}

#[cfg(test)]
mod tests {
    use super::super::{Domain, execute, preview};
    use super::{pause_rms_dbfs, restore_room_tone};
    use crate::tools::ToolCall;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            tool: crate::tools::tool(name).expect("registered tool"),
            arguments: args.as_object().cloned().unwrap_or_default(),
        }
    }

    fn fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sample-edit-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("fixture dir");
        // 2 秒合成音节（48 kHz，与 yeban-dsp vocal_refine 判据同形）：
        // 0.5-0.6 s 噪声辅音 + 0.6-1.4 s 150 Hz 谐波元音；转 MIDI 的
        // 锚定需要辅音到元音结构，纯正弦锚不住。
        let sr = 48_000usize;
        let mut samples = vec![0.0f32; sr * 2];
        let mut state: u64 = 0x1234_5678_9abc_def0;
        for sample in samples.iter_mut().skip(sr / 2).take(sr / 10) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *sample = ((state as f32 / u64::MAX as f32) * 2.0 - 1.0) * 0.3;
        }
        for (index, sample) in samples
            .iter_mut()
            .enumerate()
            .skip(sr * 6 / 10)
            .take(sr * 8 / 10)
        {
            let t = (index - sr * 6 / 10) as f64 / sr as f64;
            let attack = (t / 0.020).min(1.0);
            let phase = 2.0 * std::f64::consts::PI * 150.0 * t;
            let value: f64 = (1..=5).map(|h| (phase * h as f64).sin() / h as f64).sum();
            *sample = (value * 0.4 * attack) as f32;
        }
        let wav = dir.join("tone.wav");
        yeban_sample_edit::write_wav_mono(&wav, &samples, 48000).expect("write fixture wav");
        (dir, wav)
    }

    /// T-FIX-2019866：三工具登记进注册表（61 = 10 + 51），且无活跃工程
    /// 也能真执行（文件面）；dryRun 预览不写盘。
    #[test]
    fn sample_edit_tools_registered_and_execute_without_project() {
        assert_eq!(crate::tools::TOOL_COUNT, 62);
        assert_eq!(crate::tools::EXTENSION_TOOL_COUNT, 52);
        for name in ["slice_audio", "polish_vocal", "audio_to_midi"] {
            assert!(crate::tools::tool(name).is_some(), "{name} 未登记");
            assert!(crate::tools::EXTENSION_NAMES.contains(&name), "{name}");
        }
        let (dir, wav) = fixture("exec");
        let mut domain = Domain::new();
        let out_dir = dir.join("slices");

        // dryRun 预览：计划在、盘上无产物。
        let planned = preview(
            &domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": out_dir.to_string_lossy(),
                    "cuts": [0.25, 0.5],
                }),
            ),
        )
        .expect("slice preview");
        assert_eq!(planned["plan"], "slice_audio", "{planned}");
        assert_eq!(planned["slices"], 3, "{planned}");
        assert!(!out_dir.exists(), "dryRun 不得写盘");

        let sliced = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": out_dir.to_string_lossy(),
                    "cuts": [0.25, 0.5],
                    "transform": "tape:2",
                    "baseKey": 60,
                }),
            ),
        )
        .expect("slice execute");
        assert_eq!(sliced["status"], "success", "{sliced}");
        assert_eq!(sliced["data"]["slices"], 3, "{sliced}");
        assert_eq!(sliced["data"]["transform"], "tape:2", "{sliced}");
        // ISS-MY8J5P6U-08230C：tape 加速回执须披露带限截止
        // （0.48/2 × 48000 = 11520 Hz），不得只报泛型重采样。
        let warning = &sliced["data"]["warnings"][0];
        assert_eq!(warning["code"], "sliceTransformResample", "{sliced}");
        assert_eq!(warning["bandlimited"], true, "{sliced}");
        assert_eq!(warning["sampleRate"], 48000, "{sliced}");
        assert_eq!(warning["cutoffHz"], 11520.0, "{sliced}");
        assert_eq!(warning["nyquistHz"], 24000.0, "{sliced}");

        // ISS-MY9ZFUZF-80AE50：降速 tape:0.5 警告同样须披露四字段
        // （截止 0.48 × 48000 = 23040 Hz），不得省略。
        let slowed_dir = dir.join("slowed");
        let slowed = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": slowed_dir.to_string_lossy(),
                    "cuts": [0.25, 0.5],
                    "transform": "tape:0.5",
                    "baseKey": 60,
                }),
            ),
        )
        .expect("slice execute tape:0.5");
        assert_eq!(slowed["status"], "success", "{slowed}");
        let warning = &slowed["data"]["warnings"][0];
        assert_eq!(warning["code"], "sliceTransformResample", "{slowed}");
        assert_eq!(warning["bandlimited"], true, "{slowed}");
        assert_eq!(warning["sampleRate"], 48000, "{slowed}");
        assert_eq!(warning["cutoffHz"], 23040.0, "{slowed}");
        assert_eq!(warning["nyquistHz"], 24000.0, "{slowed}");
        assert!(out_dir.join("tone.sfz").is_file(), "SFZ 应落盘");
        assert!(out_dir.join("tone_000.wav").is_file(), "切片应落盘");

        let polished_path = dir.join("polished.wav");
        let polished = execute(
            &mut domain,
            &call(
                "polish_vocal",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outPath": polished_path.to_string_lossy(),
                    "gateThresholdDb": -40,
                }),
            ),
        )
        .expect("polish execute");
        assert_eq!(polished["status"], "success", "{polished}");
        assert_eq!(polished["data"]["samples"], 96000, "{polished}");
        assert!(polished["data"]["inputRmsDbfs"].is_number(), "{polished}");
        assert!(polished["data"]["outputRmsDbfs"].is_number(), "{polished}");
        assert!(
            polished["data"]["noiseProfileConfidence"].is_number(),
            "{polished}"
        );
        assert!(polished["data"]["gatedSamples"].is_number(), "{polished}");
        assert!(polished_path.is_file(), "精修 WAV 应落盘");

        let midi = execute(
            &mut domain,
            &call(
                "audio_to_midi",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "bpm": 120,
                    "onsets": [0.63],
                }),
            ),
        )
        .expect("midi execute");
        assert_eq!(midi["status"], "success", "{midi}");
        assert!(
            midi["data"]["noteCount"].as_u64().unwrap_or(0) >= 1,
            "合成音节应提取出音符: {midi}"
        );
        let pitch = midi["data"]["notes"][0]["pitch"].as_u64().expect("pitch");
        assert!((48..=52).contains(&pitch), "150 Hz 约 D3(50)，实际 {pitch}");
    }

    /// T-FIX-2019866：坏参数响亮拒绝（不静默降级、不写部分产物）。
    #[test]
    fn sample_edit_tools_reject_bad_arguments_loudly() {
        let (dir, wav) = fixture("reject");
        let mut domain = Domain::new();

        let bad_transform = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": dir.join("nope").to_string_lossy(),
                    "transform": "tape:99",
                }),
            ),
        )
        .expect("tool response");
        assert_eq!(bad_transform["status"], "error", "{bad_transform}");
        assert_eq!(
            bad_transform["error"]["code"], "INVALID_PARAMETER_RANGE",
            "{bad_transform}"
        );
        assert!(!dir.join("nope").exists(), "拒绝时不得写盘");

        let missing = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": dir.join("absent.wav").to_string_lossy(),
                    "outDir": dir.join("nope2").to_string_lossy(),
                }),
            ),
        )
        .expect("tool response");
        assert_eq!(missing["status"], "error", "{missing}");
        assert_eq!(missing["error"]["code"], "FILE_NOT_FOUND", "{missing}");

        let empty_onsets = execute(
            &mut domain,
            &call(
                "audio_to_midi",
                serde_json::json!({ "path": wav.to_string_lossy(), "onsets": [] }),
            ),
        )
        .expect("tool response");
        assert_eq!(empty_onsets["status"], "error", "{empty_onsets}");
        assert_eq!(
            empty_onsets["error"]["code"], "INVALID_PARAMETER_RANGE",
            "{empty_onsets}"
        );

        let bad_gate = execute(
            &mut domain,
            &call(
                "polish_vocal",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outPath": dir.join("x.wav").to_string_lossy(),
                    "gateThresholdDb": 10,
                }),
            ),
        )
        .expect("tool response");
        assert_eq!(bad_gate["status"], "error", "{bad_gate}");
        assert!(!dir.join("x.wav").exists(), "拒绝时不得写盘");
    }

    #[test]
    fn slice_audio_rejects_existing_or_invalid_cuts_without_stale_accumulation() {
        let (dir, wav) = fixture("slice-preflight");
        let mut domain = Domain::new();
        let out_dir = dir.join("slices");
        let args = serde_json::json!({
            "path": wav.to_string_lossy(),
            "outDir": out_dir.to_string_lossy(),
            "cuts": [0.5, 1.0, 1.5],
        });
        let first = execute(&mut domain, &call("slice_audio", args.clone())).expect("first slice");
        assert_eq!(first["status"], "success", "{first}");
        assert_eq!(first["data"]["slices"], 4, "{first}");
        assert!(out_dir.join("tone_003.wav").is_file());

        // 同目录不 overwrite：在头预检阶段就拒绝，且不破坏已有切片。
        let existing = execute(&mut domain, &call("slice_audio", args.clone())).expect("existing");
        assert_eq!(existing["status"], "error", "{existing}");
        assert_eq!(existing["error"]["code"], "CONFLICT", "{existing}");
        assert_eq!(
            existing["error"]["data"]["reason"], "exportTargetExists",
            "{existing}"
        );
        assert!(out_dir.join("tone_003.wav").is_file(), "拒绝不得删除旧切片");

        // 非法 cut：头预检拒绝，不产生输出。
        let invalid_dir = dir.join("invalid-slices");
        let invalid = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": invalid_dir.to_string_lossy(),
                    "cuts": [9999.0],
                }),
            ),
        )
        .expect("invalid cut");
        assert_eq!(invalid["status"], "error", "{invalid}");
        assert_eq!(
            invalid["error"]["code"], "INVALID_PARAMETER_RANGE",
            "{invalid}"
        );
        assert_eq!(
            invalid["error"]["data"]["reason"], "invalidCut",
            "{invalid}"
        );
        assert!(!invalid_dir.exists(), "invalidCut 拒绝不得创建输出目录");

        // overwrite 重切更少片：旧前缀切片被清理，目录与 SFZ 一致。
        let shrunk = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": out_dir.to_string_lossy(),
                    "cuts": [1.0],
                    "overwrite": true,
                }),
            ),
        )
        .expect("shrunk slice");
        assert_eq!(shrunk["status"], "success", "{shrunk}");
        assert_eq!(shrunk["data"]["slices"], 2, "{shrunk}");
        assert_eq!(shrunk["data"]["staleSlicesRemoved"], 2, "{shrunk}");
        assert_eq!(shrunk["data"]["staleResidualFiles"], 0, "{shrunk}");
        assert!(!out_dir.join("tone_002.wav").exists());
        assert!(!out_dir.join("tone_003.wav").exists());
        let wavs = std::fs::read_dir(&out_dir)
            .expect("read dir")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wav"))
            .count();
        assert_eq!(wavs, 2, "stale slices must be removed");
        let sfz = std::fs::read_to_string(out_dir.join("tone.sfz")).expect("sfz");
        assert_eq!(sfz.matches("<region>").count(), 2, "{sfz}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn polish_vocal_rejects_out_of_range_eq_bands_without_panicking() {
        let (dir, wav) = fixture("eq-bounds");
        let mut domain = Domain::new();
        let good_note = serde_json::json!({
            "preS": 0.1,
            "vopS": 0.2,
            "offS": 0.5,
            "anchored": true,
            "confidence": 0.9,
            "f0MedianHz": 220.0,
            "hnrDb": 12.0,
        });
        let unanchored_note = serde_json::json!({
            "preS": 0.1,
            "vopS": 0.2,
            "offS": 0.5,
            "anchored": false,
            "confidence": 0.2,
            "f0MedianHz": 220.0,
            "hnrDb": 4.0,
        });
        let cases = [
            (
                "gain -120",
                serde_json::json!([good_note]),
                serde_json::json!([{"noteIndex": 0, "centerHz": 1000.0, "gainDb": -120.0, "q": 1.0}]),
            ),
            (
                "gain +200",
                serde_json::json!([good_note]),
                serde_json::json!([{"noteIndex": 0, "centerHz": 1000.0, "gainDb": 200.0, "q": 1.0}]),
            ),
            (
                "noteIndex OOB",
                serde_json::json!([good_note]),
                serde_json::json!([{"noteIndex": 5, "centerHz": 1000.0, "gainDb": 3.0, "q": 1.0}]),
            ),
            (
                "unanchored note",
                serde_json::json!([unanchored_note]),
                serde_json::json!([{"noteIndex": 0, "centerHz": 1000.0, "gainDb": 3.0, "q": 1.0}]),
            ),
            (
                "centerHz >= nyquist",
                serde_json::json!([good_note]),
                serde_json::json!([{"noteIndex": 0, "centerHz": 30000.0, "gainDb": 3.0, "q": 1.0}]),
            ),
        ];
        for (label, notes, bands) in cases {
            let out = dir.join("out.wav");
            let resp = execute(
                &mut domain,
                &call(
                    "polish_vocal",
                    serde_json::json!({
                        "path": wav.to_string_lossy(),
                        "outPath": out.to_string_lossy(),
                        "notes": notes,
                        "noteEqBands": bands,
                    }),
                ),
            )
            .expect("must not panic");
            assert_eq!(resp["status"], "error", "{label}: {resp}");
            assert_eq!(
                resp["error"]["code"], "INVALID_PARAMETER_RANGE",
                "{label}: {resp}"
            );
            assert!(!out.exists(), "{label}: must not write output");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_edit_rejects_existing_targets_and_dangling_symlinks() {
        let (dir, wav) = fixture("no-overwrite");
        let mut domain = Domain::new();

        // polish_vocal rejects existing file
        let existing = dir.join("polished.wav");
        std::fs::write(&existing, b"keep-me").expect("write existing");
        let resp = execute(
            &mut domain,
            &call(
                "polish_vocal",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outPath": existing.to_string_lossy(),
                }),
            ),
        )
        .expect("tool response");
        assert_eq!(resp["status"], "error", "{resp}");
        assert_eq!(resp["error"]["code"], "CONFLICT", "{resp}");
        assert_eq!(std::fs::read(&existing).expect("read"), b"keep-me");

        // polish_vocal rejects dangling symlink
        #[cfg(unix)]
        {
            let dangling = dir.join("dangling.wav");
            std::os::unix::fs::symlink(dir.join("nowhere.wav"), &dangling).expect("symlink");
            let resp = execute(
                &mut domain,
                &call(
                    "polish_vocal",
                    serde_json::json!({
                        "path": wav.to_string_lossy(),
                        "outPath": dangling.to_string_lossy(),
                    }),
                ),
            )
            .expect("tool response");
            assert_eq!(resp["status"], "error", "{resp}");
            assert_eq!(resp["error"]["code"], "CONFLICT", "{resp}");
        }

        // slice_audio rejects existing slice target
        let out_dir = dir.join("slices-existing");
        std::fs::create_dir_all(&out_dir).expect("mkdir");
        let pre = out_dir.join("tone_000.wav");
        std::fs::write(&pre, b"slice-keep").expect("write pre");
        let resp = execute(
            &mut domain,
            &call(
                "slice_audio",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outDir": out_dir.to_string_lossy(),
                    "cuts": [0.25, 0.5],
                }),
            ),
        )
        .expect("tool response");
        assert_eq!(resp["status"], "error", "{resp}");
        assert_eq!(resp["error"]["code"], "CONFLICT", "{resp}");
        assert_eq!(std::fs::read(&pre).expect("read"), b"slice-keep");

        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn continuous_speech_denoise_warns_and_reports_rms() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sample-edit-continuous-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("fixture dir");
        let sr = 48_000usize;
        let mut samples = vec![0.0f32; sr * 2];
        let mut st: u64 = 0x9e37_79b9_7f4a_7c15;
        for (i, s) in samples.iter_mut().enumerate() {
            st ^= st << 13;
            st ^= st >> 7;
            st ^= st << 17;
            let noise = ((st >> 40) as f32 / 16_777_216.0 - 0.5) * 0.004;
            let t = i as f32 / sr as f32;
            *s = 0.15 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
                + 0.08 * (2.0 * std::f32::consts::PI * 660.0 * t).sin()
                + noise;
        }
        let wav = dir.join("continuous.wav");
        yeban_sample_edit::write_wav_mono(&wav, &samples, 48000).expect("write wav");
        let mut domain = Domain::new();
        let out = execute(
            &mut domain,
            &call(
                "polish_vocal",
                serde_json::json!({
                    "path": wav.to_string_lossy(),
                    "outPath": dir.join("out.wav").to_string_lossy(),
                    "gateThresholdDb": -80,
                    "denoiseStrength": 0.8,
                }),
            ),
        )
        .expect("polish execute");
        assert_eq!(out["status"], "success", "{out}");
        let warnings = out["data"]["warnings"].as_array().expect("warnings array");
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "noiseProfileLowConfidence"),
            "continuous speech must warn about low confidence: {out}"
        );
        assert!(
            out["data"]["inputRmsDbfs"].as_f64().unwrap() > -50.0,
            "{out}"
        );
        assert!(out["data"]["outputRmsDbfs"].is_number(), "{out}");
        assert!(
            out["data"]["noiseProfileConfidence"].as_f64().unwrap() < 0.35,
            "{out}"
        );
    }
    #[test]
    fn polish_room_tone_target_restores_pause_level_without_touching_speech() {
        let sr = 48_000u32;
        let room_amp = 10.0f32.powf(-50.0 / 20.0);
        let mut raw = Vec::new();
        for i in 0..sr as usize {
            let t = i as f32 / sr as f32;
            if (0.2..0.6).contains(&t) {
                raw.push((2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.5);
            } else {
                let dither = if i % 2 == 0 { room_amp } else { -room_amp };
                raw.push(dither);
            }
        }
        let mut gated = raw.clone();
        for (i, x) in gated.iter_mut().enumerate() {
            let t = i as f32 / sr as f32;
            if !(0.2..0.6).contains(&t) {
                *x *= 0.00001;
            }
        }
        let before = pause_rms_dbfs(&raw, sr).expect("before");
        let after_raw = pause_rms_dbfs(&gated, sr).expect("after raw");
        assert!(before > -55.0 && before < -45.0, "before {before}");
        assert!(after_raw < -100.0, "after raw {after_raw}");
        let restored = restore_room_tone(-60.0, &raw, &gated, sr, before);
        let after = pause_rms_dbfs(&restored, sr).expect("after restored");
        assert!((-66.0..=-54.0).contains(&after), "restored {after}");
        assert!(restored.len() == gated.len());
    }
}
