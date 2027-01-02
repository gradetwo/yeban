//! `yeban_auto_align_tracks` —— 自动相位对齐（手动相位对齐第二层）。

use serde_json::Value;

use yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES;
use yeban_model::{EntityId, Op, YebanProjectV1};

use crate::tools::{ToolCall, ToolResponse};

use super::error::Fault;
use super::{
    Domain, ProposalDraft, arg_bool, include_ops, parse_auto_merge_args, parse_optional_entity_id,
    require_active,
};

/// 宿主没有注入 provider 时的 `data.reason`（与 `song_overview` 同一个串）。
pub const PROVIDER_UNAVAILABLE_REASON: &str = super::song_overview::PROVIDER_UNAVAILABLE_REASON;

/// `maxLagMs` 缺省值（毫秒）：50 ms @ 48 kHz = 2400 采样，覆盖常见话筒间距
pub const DEFAULT_MAX_LAG_MS: f64 = 50.0;

/// 施加补偿的相关系数下界（与 `yeban-dsp` 的 `APPLY_MIN_CORRELATION` 同值；
pub const APPLY_MIN_CORRELATION: f32 = 0.3;

/// 测量结果的置信度分档（按 |ρ|，与 dsp 的 `Confidence` 同值域）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MeasurementConfidence {
    /// |ρ| ≥ 0.7：峰值清晰，可放心施加。
    High,
    /// 0.4 ≤ |ρ| < 0.7：峰值可辨，施加前宜人耳复核。
    Medium,
    /// |ρ| < 0.4：峰值不可信，不应施加。
    Low,
}

impl MeasurementConfidence {
    /// 按 |ρ| 划档（阈值与 dsp 的 `Confidence::from_correlation` 同值）。
    #[must_use]
    pub fn from_correlation(correlation: f32) -> Self {
        let magnitude = correlation.abs();
        if magnitude >= 0.7 {
            Self::High
        } else if magnitude >= 0.4 {
            Self::Medium
        } else {
            Self::Low
        }
    }
}

/// 一次两轨相位测量的结果（provider 的返回值；响应 `data` 的测量部分）。
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct PhaseDelayMeasurement {
    /// 目标轨相对基准轨的到达时差（采样，亚采样插值；> 0 = 目标轨晚到）。
    pub lag_samples: f64,
    /// `lag_samples` 四舍五入到整数采样（补偿真正写入的值）。
    pub lag_samples_rounded: i32,
    /// 峰值归一化相关系数（有符号：负值 = 极性反转）。
    pub correlation: f32,
    /// 两轨极性是否相反（负峰胜出）。
    pub polarity_inverted: bool,
    /// 置信度分档（按 |ρ|）。
    pub confidence: MeasurementConfidence,
    /// 分析窗起点（帧，相对渲染起点）。
    pub window_start_frame: usize,
    /// 分析窗长度（帧）。
    pub window_frames: usize,
    /// 渲染采样率（Hz）。
    pub sample_rate_hz: u32,
}

impl PhaseDelayMeasurement {
    /// 零时差、高相关的定值测量（stub 与夹具用）。
    #[must_use]
    pub const fn zero_aligned(sample_rate_hz: u32) -> Self {
        Self {
            lag_samples: 0.0,
            lag_samples_rounded: 0,
            correlation: 1.0,
            polarity_inverted: false,
            confidence: MeasurementConfidence::High,
            window_start_frame: 0,
            window_frames: 0,
            sample_rate_hz,
        }
    }
}

/// 两轨相位测量的**唯一**入口。
pub trait PhaseAlignAutoProvider: std::fmt::Debug + Send + Sync {
    /// 自述名（进响应 `data.provider`，供调用方与判据区分 stub 与真实实现）。
    fn name(&self) -> &'static str;

    /// 对给定的活跃工程测两轨的到达时差。
    fn measure(
        &self,
        project: &YebanProjectV1,
        reference: EntityId,
        target: EntityId,
        max_lag_samples: usize,
    ) -> Result<PhaseDelayMeasurement, Fault>;
}

/// 定值 stub provider（测试用：不渲染、不读工程，只返回构造时给定的测量）。
#[derive(Debug)]
pub struct StubPhaseAlignAutoProvider {
    /// 每次 `measure` 返回的测量（与轨 id 无关）。
    measurement: PhaseDelayMeasurement,
}

impl StubPhaseAlignAutoProvider {
    /// 造一个返回给定测量的 stub。
    #[must_use]
    pub const fn new(measurement: PhaseDelayMeasurement) -> Self {
        Self { measurement }
    }

    /// 零时差 stub（lag 0、ρ = 1、不反转）。
    #[must_use]
    pub const fn zero_aligned(sample_rate_hz: u32) -> Self {
        Self::new(PhaseDelayMeasurement::zero_aligned(sample_rate_hz))
    }
}

impl PhaseAlignAutoProvider for StubPhaseAlignAutoProvider {
    fn name(&self) -> &'static str {
        "stub"
    }

    fn measure(
        &self,
        _project: &YebanProjectV1,
        _reference: EntityId,
        _target: EntityId,
        _max_lag_samples: usize,
    ) -> Result<PhaseDelayMeasurement, Fault> {
        Ok(self.measurement)
    }
}

/// 必填 ULID 实参（缺键 / 非字符串 / 非 ULID 都 `INVALID_PARAMETER_RANGE`）。
fn parse_required_entity_id(call: &ToolCall, key: &str) -> Result<EntityId, Fault> {
    match parse_optional_entity_id(&call.arguments, key) {
        Ok(Some(id)) => Ok(id),
        Ok(None) => Err(Fault::invalid_param_msg(format!(
            "`{key}` 必填，必须是 26 字符 ULID"
        ))),
        Err(fault) => Err(fault),
    }
}

/// `maxLagMs` 值域校验（MCP 与 GUI 共用同一套错误原文）。
pub fn max_lag_samples_from_ms(value: f64, sample_rate_hz: u32) -> Result<usize, Fault> {
    if !value.is_finite() || value <= 0.0 {
        return Err(
            fault_json!(invalid_param, format!("`maxLagMs` 须为有限正数，实际收到 {value}"), "reason": "maxLagOutOfRange", "maxLagMs": value,),
        );
    }
    let samples = (value * f64::from(sample_rate_hz) / 1000.0).round();
    if samples > f64::from(PHASE_ALIGN_MAX_ABS_SAMPLES) {
        return Err(fault_json!(invalid_param, format!(
                "`maxLagMs` {value} ms 在 {sample_rate_hz} Hz 下是 {samples} 采样，超出补偿窗 ±{PHASE_ALIGN_MAX_ABS_SAMPLES} 采样"
            ), "reason": "maxLagOutOfRange",
                "maxLagMs": value,
                "maxLagSamples": samples,
                "limitSamples": PHASE_ALIGN_MAX_ABS_SAMPLES,
                "sampleRateHz": sample_rate_hz,));
    }
    Ok(samples as usize)
}

/// 测量结果的响应 `data`（`applied` / `appliedDelay` / `appliedPolarity` 由
fn measurement_data(
    provider_name: &str,
    reference: EntityId,
    target: EntityId,
    max_lag_ms: f64,
    measurement: &PhaseDelayMeasurement,
) -> Value {
    serde_json::json!({
        "referenceTrackId": reference.to_canonical_string(),
        "targetTrackId": target.to_canonical_string(),
        "provider": provider_name,
        "sampleRateHz": measurement.sample_rate_hz,
        "maxLagMs": max_lag_ms,
        "lagSamples": measurement.lag_samples_rounded,
        "lagSamplesFloat": measurement.lag_samples,
        "lagMs": measurement.lag_samples * 1000.0 / f64::from(measurement.sample_rate_hz),
        "correlation": measurement.correlation,
        "polarityInverted": measurement.polarity_inverted,
        "confidence": measurement.confidence,
        "windowStartFrame": measurement.window_start_frame,
        "windowFrames": measurement.window_frames,
    })
}

/// 相位对齐结果：响应 data + 可直接提交的 ops / 标题 / 说明。
pub struct PhaseAlignAutoOutcome {
    /// 与 MCP 测量响应同形的 data（含 `applied` / `appliedDelay` / `appliedPolarity`）。
    pub data: Value,
    /// `SetTrackDelay` / `SetTrackPolarity`（`apply=false` 时仍生成，供“将会补偿”展示）。
    pub ops: Vec<Op>,
    /// 提案标题。
    pub title: String,
    /// 提案说明（中文单段）。
    pub description: String,
}

/// 测量并计算补偿（MCP `plan_auto_align_tracks` 与 GUI 共用）。
pub fn measure_phase_alignment(
    project: &YebanProjectV1,
    provider: &dyn PhaseAlignAutoProvider,
    reference: EntityId,
    target: EntityId,
    max_lag_ms: f64,
    apply: bool,
) -> Result<PhaseAlignAutoOutcome, Fault> {
    let sample_rate_hz = project.audio_config.sample_rate.hz();
    let max_lag_samples = max_lag_samples_from_ms(max_lag_ms, sample_rate_hz)?;
    let reference_track = project.tracks.get(&reference).ok_or_else(|| {
        fault_json!(track_not_found, format!("基准轨 {reference} 不在工程里"), "reason": "trackNotFound",
                "trackId": reference.to_canonical_string(),)
    })?;
    let target_track = project.tracks.get(&target).ok_or_else(|| {
        fault_json!(track_not_found, format!("目标轨 {target} 不在工程里"), "reason": "trackNotFound",
                "trackId": target.to_canonical_string(),)
    })?;
    if reference == target {
        return Err(
            fault_json!(invalid_param, "`referenceTrackId` 与 `targetTrackId` 不能是同一条轨：自己与自己没有时差可测", "reason": "sameReferenceAndTarget",
                "trackId": reference.to_canonical_string(),),
        );
    }
    let measurement = provider.measure(project, reference, target, max_lag_samples)?;
    let lag = measurement.lag_samples_rounded;
    let mut data = measurement_data(provider.name(), reference, target, max_lag_ms, &measurement);
    let data_object = data.as_object_mut().expect("measurement_data 恒为对象");
    if apply
        && (lag != 0 || measurement.polarity_inverted)
        && measurement.correlation.abs() < APPLY_MIN_CORRELATION
    {
        return Err(fault_json!(conflict, format!(
                "相关系数 |ρ| = {:.2} < {:.2}，峰值不可信，不施加补偿（apply: false 可只取测量）",
                measurement.correlation.abs(),
                APPLY_MIN_CORRELATION
            ), "reason": "lowCorrelation",
                "correlation": measurement.correlation,
                "threshold": APPLY_MIN_CORRELATION,
                "lagSamples": lag,));
    }
    let (delay_track, delay_track_name, compensation) = if lag > 0 {
        (reference, reference_track.name.clone(), lag)
    } else {
        (target, target_track.name.clone(), -lag)
    };
    let mut ops: Vec<Op> = Vec::new();
    let mut applied_delay = Value::Null;
    if compensation != 0 {
        let old_delay = project
            .tracks
            .get(&delay_track)
            .map(|track| track.delay_samples.unwrap_or(0))
            .unwrap_or(0);
        let new_delay = old_delay + compensation;
        if !(-PHASE_ALIGN_MAX_ABS_SAMPLES..=PHASE_ALIGN_MAX_ABS_SAMPLES).contains(&new_delay) {
            return Err(fault_json!(conflict, format!(
                    "补偿后 {delay_track_name} 的轨延时会是 {new_delay} 采样，超出 ±{PHASE_ALIGN_MAX_ABS_SAMPLES} 采样窗"
                ), "reason": "compensationOutOfRange",
                    "trackId": delay_track.to_canonical_string(),
                    "delaySamplesBefore": old_delay,
                    "compensationSamples": compensation,
                    "delaySamplesAfter": new_delay,
                    "limitSamples": PHASE_ALIGN_MAX_ABS_SAMPLES,));
        }
        ops.push(Op::SetTrackDelay {
            track_id: delay_track,
            old_delay_samples: old_delay,
            new_delay_samples: new_delay,
        });
        applied_delay = serde_json::json!({
            "trackId": delay_track.to_canonical_string(),
            "delaySamplesBefore": old_delay,
            "delaySamplesAfter": new_delay,
        });
    }
    let mut applied_polarity = Value::Null;
    if measurement.polarity_inverted && measurement.correlation.abs() >= APPLY_MIN_CORRELATION {
        let old_invert = target_track.invert_polarity.unwrap_or(false);
        ops.push(Op::SetTrackPolarity {
            track_id: target,
            old_invert,
            new_invert: !old_invert,
        });
        applied_polarity = serde_json::json!({
            "trackId": target.to_canonical_string(),
            "invertBefore": old_invert,
            "invertAfter": !old_invert,
        });
    }
    data_object.insert(
        "applied".to_owned(),
        Value::from(
            apply
                && (lag != 0
                    || (measurement.polarity_inverted
                        && measurement.correlation.abs() >= APPLY_MIN_CORRELATION)),
        ),
    );
    data_object.insert("appliedDelay".to_owned(), applied_delay);
    data_object.insert("appliedPolarity".to_owned(), applied_polarity);
    let title = format!(
        "自动相位对齐：{} 对 {}",
        target_track.name, reference_track.name
    );
    let mut description = format!(
        "互相关测得 lag {lag} 采样（{:.1} ms），ρ={:.2}，置信度 {}",
        measurement.lag_samples * 1000.0 / f64::from(measurement.sample_rate_hz),
        measurement.correlation,
        match measurement.confidence {
            MeasurementConfidence::High => "high",
            MeasurementConfidence::Medium => "medium",
            MeasurementConfidence::Low => "low",
        },
    );
    if compensation != 0 {
        description.push_str(&format!(
            "；补偿：{delay_track_name} 延时 +{compensation} 采样"
        ));
    }
    if measurement.polarity_inverted && measurement.correlation.abs() >= APPLY_MIN_CORRELATION {
        description.push_str(&format!("；目标轨 {} 极性翻转", target_track.name));
    }
    Ok(PhaseAlignAutoOutcome {
        data,
        ops,
        title,
        description,
    })
}

/// `yeban_auto_align_tracks`。
pub fn plan_auto_align_tracks(domain: &Domain, call: &ToolCall) -> Result<super::Plan, Fault> {
    // T-68 + T-FIX-2021137：入口先统一解析 autoMerge /
    // mergeCommitMessage——无 autoMerge 时给了 mergeCommitMessage 一律
    // 响亮拒绝（与提案路径同一护栏），控制字符也不放行；apply=false
    // 只测量、不建提案，与 autoMerge=true「立即合并」自相矛盾，同样
    // 响亮拒绝，绝不把 autoMerge 静默丢弃成只测量成功。
    let (auto_merge, merge_commit_message) = parse_auto_merge_args(call)?;
    let apply = arg_bool(call, "apply", true);
    if !apply && auto_merge {
        return Err(fault_json!(
            invalid_param,
            "`apply: false` 只测量、不建提案，与 `autoMerge: true` 矛盾；拒绝把 `autoMerge` 静默丢弃",
            "field": "autoMerge",
            "reason": "autoMergeRequiresApply",
            "received": true,
            "hint": "要么给 `apply: true` 让补偿建提案并同次合并，要么去掉 `autoMerge` 只取测量结果",
        ));
    }
    let project = require_active(domain)?;
    let reference = parse_required_entity_id(call, "referenceTrackId")?;
    let target = parse_required_entity_id(call, "targetTrackId")?;
    let sample_rate_hz = project.audio_config.sample_rate.hz();
    let max_lag_ms = call
        .arguments
        .get("maxLagMs")
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_MAX_LAG_MS);
    let _ = max_lag_samples_from_ms(max_lag_ms, sample_rate_hz)?;
    if !project.tracks.contains_key(&reference) {
        return Err(
            fault_json!(track_not_found, format!("基准轨 {reference} 不在工程里"), "reason": "trackNotFound",
                "trackId": reference.to_canonical_string(),),
        );
    }
    if !project.tracks.contains_key(&target) {
        return Err(
            fault_json!(track_not_found, format!("目标轨 {target} 不在工程里"), "reason": "trackNotFound",
                "trackId": target.to_canonical_string(),),
        );
    }
    if reference == target {
        return Err(
            fault_json!(invalid_param, "`referenceTrackId` 与 `targetTrackId` 不能是同一条轨：自己与自己没有时差可测", "reason": "sameReferenceAndTarget",
                "trackId": reference.to_canonical_string(),),
        );
    }
    if call.is_dry_run() {
        let mut data = serde_json::json!({
            "wouldMeasure": true,
            "dryRun": true,
            "referenceTrackId": reference.to_canonical_string(),
            "targetTrackId": target.to_canonical_string(),
            "maxLagMs": max_lag_ms,
            "apply": apply,
            "sampleRateHz": sample_rate_hz,
        });
        if let Some(object) = data.as_object_mut() {
            object.insert("applied".to_owned(), Value::from(false));
        }
        return Ok(super::Plan::PhaseAlignAuto {
            data,
            draft: None,
            include_ops: include_ops(call),
            warnings: Vec::new(),
            auto_merge: false,
            merge_commit_message: None,
        });
    }
    let provider = domain.phase_align_auto_provider().ok_or_else(|| {
        fault_json!(conflict, "本会话没有相位测量 provider：宿主既没有注入 provider、也没有装上本 crate \
             自带的真实 provider，yeban_auto_align_tracks 无法测量。", "reason": PROVIDER_UNAVAILABLE_REASON,
                "form": "stdio",
                "providerAttached": false,
                "hint": "宿主应在启动时经 Domain::set_phase_align_auto_provider 注入 provider，\
                         或调用 Domain::install_real_providers 装上自带实现\
                         （独立 stdio 二进制与 yeban-app 都已这样接线）",)
    })?;
    let outcome = measure_phase_alignment(
        project,
        provider.as_ref(),
        reference,
        target,
        max_lag_ms,
        apply,
    )?;
    if apply && !outcome.ops.is_empty() {
        let plan = super::propose_draft(
            domain,
            project,
            super::proposal::kinds::NOTES,
            outcome.title,
            outcome.description,
            outcome.ops,
            call,
        )?;
        let super::Plan::Propose {
            draft,
            include_ops,
            warnings,
            auto_merge,
            merge_commit_message,
            ..
        } = plan
        else {
            unreachable!("propose_draft 恒返回 Plan::Propose");
        };
        Ok(super::Plan::PhaseAlignAuto {
            data: outcome.data,
            draft: Some(draft),
            include_ops,
            warnings,
            auto_merge,
            merge_commit_message,
        })
    } else {
        Ok(super::Plan::PhaseAlignAuto {
            data: outcome.data,
            draft: None,
            include_ops: include_ops(call),
            warnings: Vec::new(),
            auto_merge,
            merge_commit_message,
        })
    }
}

/// `Plan::PhaseAlignAuto` 的施加：有 draft 时先建提案，再把测量数据并进
pub(crate) fn apply_phase_align_auto(
    domain: &mut Domain,
    data: Value,
    draft: Option<Box<ProposalDraft>>,
    include_ops: bool,
    warnings: &[Value],
    auto_merge: bool,
    merge_commit_message: Option<String>,
) -> Result<ToolResponse, Fault> {
    let Some(draft) = draft else {
        return Ok(ToolResponse::success(data));
    };
    let sampler_warnings = super::sampler_warnings_for_ops(domain, &draft.ops);
    let resolved_ids = Value::Object(Default::default());
    let response = super::apply_propose(
        domain,
        *draft,
        include_ops,
        warnings,
        auto_merge,
        merge_commit_message,
        None,
        &[],
        &sampler_warnings,
        &None,
        &None,
        &resolved_ids,
        &None,
    )?;
    match response {
        ToolResponse::Success {
            data: proposal_data,
        } => {
            let mut merged = proposal_data;
            if let (Some(target), Value::Object(fields)) = (merged.as_object_mut(), data.clone()) {
                target.extend(fields);
            }
            Ok(ToolResponse::success(merged))
        }
        failure => Ok(failure),
    }
}
