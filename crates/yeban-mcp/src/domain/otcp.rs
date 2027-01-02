//! `yeban_correct_pitch` / `yeban_correct_pitch_job` / `yeban_correct_pitch_notes`

use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde_json::Value;
use yeban_decode::{DecodeOptions, resample_asset};
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, DeviceKind, EntityId, MediaKind, Op, TrackV3,
};
use yeban_otcp::wav::write_wav_mono_pcm16;
use yeban_otcp::{
    CorrectionRequest, JobReceipt, Key, Note, OtcpConfig, OtcpDriver, OtcpError, VALID_SCALES,
    mark_delivered, write_initial_receipt,
};

use super::error::{self, Fault};
use super::proposal::ProposalDraft;
use super::{Domain, Plan, require_active};
use crate::tools::{ToolCall, ToolResponse};

/// `yeban_correct_pitch.noteOps` 的条数上限（与 schema `maxItems` 同值）：
/// 无上限时数千条 op 会整包透传到外部服务并把 dryRun/错误回执撑到数百 KB；
/// 超限响亮拒绝 `parameterTooManyItems`（整批未执行）。
pub const MAX_CORRECT_PITCH_NOTE_OPS: usize = 1024;

/// 当前活跃的 OTCP 校正任务数。线程结束（含 panic）时由 [`OtcpJobSlot`] 的 Drop 归还。
/// 并发上限不在此另设常量：闸门读 [`OtcpConfig::max_concurrent_jobs`]
/// （缺省 [`yeban_otcp::DEFAULT_MAX_CONCURRENT_JOBS`]，与手册一致），单一事实源。
static ACTIVE_OTCP_JOBS: AtomicUsize = AtomicUsize::new(0);

/// 一个已占用的 OTCP 任务槽；Drop 时归还计数。
struct OtcpJobSlot;

impl OtcpJobSlot {
    /// 尝试占槽；活跃数达到 `limit`（来自 [`OtcpConfig::max_concurrent_jobs`]）
    /// 时返回 None（调用方负责响亮拒绝，避免线程/子进程无界堆积）。
    fn acquire(limit: usize) -> Option<Self> {
        let mut active = ACTIVE_OTCP_JOBS.load(Ordering::Acquire);
        loop {
            if active >= limit {
                return None;
            }
            match ACTIVE_OTCP_JOBS.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self),
                Err(actual) => active = actual,
            }
        }
    }
}

impl Drop for OtcpJobSlot {
    fn drop(&mut self) {
        ACTIVE_OTCP_JOBS.fetch_sub(1, Ordering::Release);
    }
}

/// `yeban_correct_pitch` 的 plan：校验 → 备源音频 → 派生后台线程。
pub fn plan_correct_pitch(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let track_id = super::arg_id(call, "trackId")?;
    let clip_id = super::arg_id(call, "clipId")?;
    let key_root = parse_key_root(call)?;
    let scale = parse_scale(call)?;
    let mode = parse_mode(call)?;
    let tuning_hz = parse_tuning_hz(call)?;
    let auto_merge = super::arg_bool(call, "autoMerge", false);
    let predict_only = super::arg_bool(call, "predictOnly", false);
    let note_ops = parse_note_ops(call)?;
    let project = require_active(domain)?;
    resolve_clip(project, &track_id, &clip_id)?;
    check_double_correction(project, &track_id)?;
    if call.is_dry_run() {
        return Ok(Plan::OtcpSubmit {
            data: serde_json::json!({
                "wouldSubmit": true,
                "trackId": track_id.to_canonical_string(),
                "clipId": clip_id.to_canonical_string(),
                "keyRoot": key_root,
                "scale": scale,
                "mode": mode,
                "tuningHz": tuning_hz,
                "autoMerge": auto_merge,
                "predictOnly": predict_only,
                "note": "dryRun：只校验参数，未启动服务端、未写任务目录；真提交会派生后台线程跑校正",
            }),
        });
    }
    let outcome = submit_correction(
        project,
        |hash| domain.asset(hash).map(<[u8]>::to_vec),
        track_id,
        clip_id,
        key_root,
        scale,
        mode,
        tuning_hz,
        auto_merge,
        predict_only,
        note_ops,
    )?;
    Ok(Plan::OtcpSubmit { data: outcome.data })
}

/// 提交结果：任务身份 + 与 MCP 成功响应同形的 `data`。
pub struct OtcpSubmitOutcome {
    /// 新任务 id。
    pub job_id: String,
    /// 提交回执（`jobId` / `status` / `server` / `notesBefore` / `receiptPath` / `note`）。
    pub data: Value,
}

/// 提交一次 OTCP 校正（MCP `plan_correct_pitch` 与 GUI 共用）。
#[allow(clippy::too_many_arguments)]
pub fn submit_correction(
    project: &yeban_model::YebanProjectV1,
    asset: impl FnOnce(&AssetHash) -> Option<Vec<u8>>,
    track_id: EntityId,
    clip_id: EntityId,
    key_root: u8,
    scale: String,
    mode: String,
    tuning_hz: f32,
    auto_merge: bool,
    predict_only: bool,
    note_ops: Vec<Value>,
) -> Result<OtcpSubmitOutcome, Fault> {
    let (source_asset, license) = resolve_clip(project, &track_id, &clip_id)?;
    check_double_correction(project, &track_id)?;
    let job_id = EntityId::new().to_canonical_string();
    let config = OtcpConfig::default();
    let source_bytes = asset(&source_asset).ok_or_else(|| {
        fault_for(&OtcpError::with_data(
            "otcpContentGone",
            format!("源资产 {source_asset} 的字节不在会话 CAS 池里（工程未完整加载）"),
            serde_json::json!({
                "job_id": job_id,
                "content_id": clip_id.to_canonical_string(),
            }),
        ))
    })?;
    let (source_wav, source_duration_secs) = prepare_source_wav(
        &source_bytes,
        &config,
        &job_id,
        project,
        &track_id,
        &clip_id,
    )?;
    let status = OtcpDriver::new(config.clone()).status();
    if !status.binary_present {
        let _ = fs::remove_dir_all(config.job_dir(&job_id));
        return Err(fault_for(&OtcpError::new(
            "otcpNotConfigured",
            format!(
                "未配置 OpenTune 二进制（YEBAN_OPENTUNE_BIN / ~/.local/bin/OpenTune，当前 {})",
                status.binary_path.display()
            ),
        )));
    };
    let Some(slot) = OtcpJobSlot::acquire(config.max_concurrent_jobs) else {
        let _ = fs::remove_dir_all(config.job_dir(&job_id));
        return Err(fault_for(&OtcpError::new(
            "otcpBusy",
            format!(
                "OTCP 并发任务已达上限 {}；等当前校正任务结束后再提交",
                config.max_concurrent_jobs
            ),
        )));
    };
    let request = CorrectionRequest {
        job_id: job_id.clone(),
        source_wav,
        source_duration_secs,
        key: Key {
            root: key_root,
            scale: scale.clone(),
        },
        mode: mode.clone(),
        tuning_hz,
        dry_run: predict_only,
        note_ops,
        track_id: track_id.to_canonical_string(),
        clip_id: clip_id.to_canonical_string(),
        auto_merge,
        source_asset_hash: source_asset.as_str().to_owned(),
        source_license: license,
    };
    if let Err(error) = write_initial_receipt(&config, &request) {
        let _ = fs::remove_dir_all(config.job_dir(&job_id));
        return Err(fault_for(&error));
    }
    if let Err(error) = write_clip_index(&config, &track_id, &clip_id, &job_id) {
        let _ = fs::remove_dir_all(config.job_dir(&job_id));
        return Err(fault_for(&error));
    }
    let worker_config = config.clone();
    let worker_request = request.clone();
    if thread::Builder::new()
        .name(format!("otcp-{job_id}"))
        .spawn(move || {
            let _slot = slot;
            let driver = OtcpDriver::new(worker_config);
            let _ = driver.correct_clip(worker_request);
        })
        .is_err()
    {
        let _ = fs::remove_dir_all(config.job_dir(&job_id));
        let _ = fs::remove_file(clip_index_path(&config, &track_id, &clip_id));
        return Err(fault_for(&OtcpError::with_data(
            "otcpServerGone",
            "派生校正线程失败（系统线程资源耗尽），任务未建".to_owned(),
            serde_json::json!({ "job_id": job_id }),
        )));
    }
    Ok(OtcpSubmitOutcome {
        job_id: job_id.clone(),
        data: serde_json::json!({
            "jobId": job_id,
            "status": "running",
            "dryRun": predict_only,
            "server": server_block(&status),
            "notesBefore": { "count": Value::Null, "notes": [] },
            "receiptPath": config.receipt_path(&job_id).display().to_string(),
            "note": "提交成功只是任务已入队；用 yeban_correct_pitch_job 轮询完成情况",
        }),
    })
}

/// `yeban_correct_pitch_job` 的 plan：读收据；成功且未交付 ⇒ 建交付计划。
pub fn plan_correct_pitch_job(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let _ = require_active(domain)?;
    let job_id = parse_job_id(call)?;
    let config = OtcpConfig::default();
    let driver = OtcpDriver::new(config.clone());
    let receipt = driver
        .read_receipt(&job_id)
        .map_err(|error| fault_for(&error))?;
    match receipt.status.as_str() {
        "succeeded" => plan_succeeded_job(domain, &config, &receipt),
        _ => Ok(Plan::OtcpJob {
            data: job_summary(&config, &receipt),
        }),
    }
}

/// `yeban_correct_pitch_notes` 的 plan：只读收据里的音符表。
pub fn plan_correct_pitch_notes(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let _ = require_active(domain)?;
    let config = OtcpConfig::default();
    let track_id = match call.arguments.get("trackId") {
        None => None,
        Some(value) => Some(parse_id_arg(value, "trackId")?),
    };
    let clip_id = match call.arguments.get("clipId") {
        None => None,
        Some(value) => Some(parse_id_arg(value, "clipId")?),
    };
    let content_id = call
        .arguments
        .get("contentId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let receipt = match (track_id, clip_id, content_id) {
        (Some(track), Some(clip), None) => {
            let job_id = read_clip_index(&config, &track, &clip)?;
            OtcpDriver::new(config.clone())
                .read_receipt(&job_id)
                .map_err(|error| fault_for(&error))?
        }
        (None, None, Some(content)) => find_receipt_by_content(&config, &content)?,
        _ => {
            return Err(Fault::invalid_param_msg(
                "须给 trackId + clipId 或 contentId，二选一（两者都给 / 都不给都不接受）",
            ));
        }
    };
    let notes = if receipt.notes_after.is_empty() {
        &receipt.notes_before
    } else {
        &receipt.notes_after
    };
    Ok(Plan::OtcpNotes {
        data: serde_json::json!({
            "jobId": receipt.job_id,
            "contentId": receipt.content_id,
            "tuningHz": receipt.tuning_hz,
            "totalCount": notes.len(),
            "notes": notes_json(notes),
            "note": "这是 OpenTune 检测到的音符，不是夜半乐谱（会过分割）；无任务时报 otcpNotesUnavailable，不返回空表",
        }),
    })
}

/// 轮询任务：与 MCP `yeban_correct_pitch_job` 同一份收据投影。
pub fn job_data(
    job_id: &str,
    project: Option<&yeban_model::YebanProjectV1>,
) -> Result<Value, Fault> {
    let config = OtcpConfig::default();
    let receipt = OtcpDriver::new(config.clone())
        .read_receipt(job_id)
        .map_err(|error| fault_for(&error))?;
    if receipt.status != "succeeded" {
        return Ok(job_summary(&config, &receipt));
    }
    let mut data = succeeded_data(&config, &receipt)?;
    let Some(object) = data.as_object_mut() else {
        return Ok(data);
    };
    if receipt.dry_run {
        object.insert(
            "delivery".to_owned(),
            serde_json::json!({ "ready": false, "reason": "dryRun" }),
        );
        object.insert(
            "note".to_owned(),
            Value::from("dryRun：只做音符预测，未导出、未交付"),
        );
        return Ok(data);
    }
    if receipt.delivered_proposal_id.is_some() {
        object.insert(
            "delivery".to_owned(),
            serde_json::json!({ "ready": false, "reason": "alreadyDelivered" }),
        );
        object.insert(
            "note".to_owned(),
            Value::from("已交付（重复轮询不再重复建提案）"),
        );
        return Ok(data);
    }
    match project {
        None => {
            object.insert(
                "delivery".to_owned(),
                serde_json::json!({ "pending": true, "reason": "noActiveProject" }),
            );
            object.insert(
                "note".to_owned(),
                Value::from("任务已成功，但当前无活跃工程，交付待定；打开工程后重轮询即可交付"),
            );
        }
        Some(project) => {
            delivery_parts(project, &receipt)?;
            object.insert("delivery".to_owned(), serde_json::json!({ "ready": true }));
        }
    }
    Ok(data)
}

/// 收据里的音符表（校正后优先，否则校正前）。
fn notes_data(receipt: &JobReceipt) -> Value {
    let notes = if receipt.notes_after.is_empty() {
        &receipt.notes_before
    } else {
        &receipt.notes_after
    };
    serde_json::json!({
        "jobId": receipt.job_id,
        "contentId": receipt.content_id,
        "tuningHz": receipt.tuning_hz,
        "totalCount": notes.len(),
        "notes": notes_json(notes),
        "note": "这是 OpenTune 检测到的音符，不是夜半乐谱（会过分割）；无任务时报 otcpNotesUnavailable，不返回空表",
    })
}

/// 按任务号读音符表（MCP `yeban_correct_pitch_notes` 的 `contentId` 分支同形）。
pub fn notes_data_for_job(job_id: &str) -> Result<Value, Fault> {
    let config = OtcpConfig::default();
    let receipt = OtcpDriver::new(config)
        .read_receipt(job_id)
        .map_err(|error| fault_for(&error))?;
    Ok(notes_data(&receipt))
}

/// 按片段读最近一次任务的音符表（MCP `yeban_correct_pitch_notes` 的 `trackId+clipId` 分支同形）。
pub fn notes_data_for_clip(track_id: &EntityId, clip_id: &EntityId) -> Result<Value, Fault> {
    let config = OtcpConfig::default();
    let job_id = read_clip_index(&config, track_id, clip_id)?;
    let receipt = OtcpDriver::new(config)
        .read_receipt(&job_id)
        .map_err(|error| fault_for(&error))?;
    Ok(notes_data(&receipt))
}

/// 交付前拿取字节与 op（GUI 直接提交；MCP 走提案）。
pub fn delivery_for_job(
    project: &yeban_model::YebanProjectV1,
    job_id: &str,
) -> Result<OtcpDeliveryParts, Fault> {
    let config = OtcpConfig::default();
    let receipt = OtcpDriver::new(config)
        .read_receipt(job_id)
        .map_err(|error| fault_for(&error))?;
    match receipt.status.as_str() {
        "succeeded" => {}
        "failed" | "cancelled" => {
            return Err(fault_for(&OtcpError::with_data(
                "otcpRenderFailed",
                format!("任务 {job_id} 已失败（{}），交付不可取", receipt.status),
                serde_json::json!({ "job_id": job_id }),
            )));
        }
        status => {
            return Err(fault_for(&OtcpError::with_data(
                "otcpNotReady",
                format!("任务 {job_id} 尚未完成（{status}），交付不可取"),
                serde_json::json!({ "job_id": job_id }),
            )));
        }
    }
    if receipt.dry_run {
        return Err(fault_for(&OtcpError::with_data(
            "otcpNotReady",
            format!("任务 {job_id} 是 dryRun（只做音符预测），没有导出可交付"),
            serde_json::json!({ "job_id": job_id }),
        )));
    }
    if receipt.delivered_proposal_id.is_some() {
        return Err(fault_for(&OtcpError::with_data(
            "otcpRevisionConflict",
            format!("任务 {job_id} 已交付，不能重复交付"),
            serde_json::json!({ "job_id": job_id }),
        )));
    }
    delivery_parts(project, &receipt)
}

/// GUI 直提交成功后记交付收据（`delivery_id` 用 `gui-direct` 哨兵）。
pub fn mark_job_delivered(job_id: &str, delivery_id: &str) -> Result<(), Fault> {
    mark_delivered(&OtcpConfig::default(), job_id, delivery_id).map_err(|error| fault_for(&error))
}

/// 交付一次校正：先登记 CAS 字节，再走现有 `apply_propose`（建提案；
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_deliver(
    domain: &mut Domain,
    draft: ProposalDraft,
    include_ops: bool,
    warnings: &[Value],
    auto_merge: bool,
    merge_commit_message: Option<String>,
    asset_bytes: Vec<u8>,
    job_id: &str,
) -> Result<ToolResponse, Fault> {
    let config = OtcpConfig::default();
    let expected = AssetHash::of_bytes(&asset_bytes);
    let hash = domain.put_asset(asset_bytes)?;
    if hash != expected {
        return Err(Fault::io_msg(
            "CAS 哈希不一致（内部错误：登记返回的哈希与计划时的哈希不同）",
        ));
    }
    let sampler_warnings = super::sampler_warnings_for_ops(domain, &draft.ops);
    let resolved_ids = Value::Object(Default::default());
    let mut response = super::apply_propose(
        domain,
        draft,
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
    let proposal_id = match &response {
        ToolResponse::Success { data } => data
            .get("proposal")
            .and_then(|proposal| proposal.get("proposalId"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    };
    let Some(proposal_id) = proposal_id else {
        return Err(Fault::io_msg(
            "提案已创建，但响应里缺 proposalId（内部错误），交付收据未记",
        ));
    };
    if let Err(error) = mark_delivered(&config, job_id, &proposal_id) {
        return Err(fault_json!(io_error, format!(
                "提案 {proposal_id} 已创建，但交付收据写失败（{}）；提案保持 Open，下次轮询会凭标题认出它并补记收据",
                error.message
            ), "reason": "otcpServerGone", "job_id": job_id,));
    }
    if let ToolResponse::Success { data } = &mut response
        && let Some(object) = data.as_object_mut()
    {
        object.insert("jobId".to_owned(), Value::from(job_id));
        object.insert(
            "receiptPath".to_owned(),
            Value::from(config.receipt_path(job_id).display().to_string()),
        );
        if let Ok(receipt) = OtcpDriver::new(config.clone()).read_receipt(job_id)
            && let Ok(summary) = succeeded_data(&config, &receipt)
            && let Value::Object(fields) = summary
        {
            object.extend(fields);
        }
    }
    Ok(response)
}

/// `OtcpError` → [`Fault`]。
#[must_use]
pub fn fault_for(error: &OtcpError) -> Fault {
    let data = &error.data;
    let get = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
    let message = error.message.clone();
    match error.reason {
        "otcpRenderFailed" => fault_json!(render_failed, message, "reason": "otcpRenderFailed",
                "job_id": get("job_id"),
                "block": get("block"),
                "note_gap": get("note_gap"),
                "self_test": get("self_test"),),
        "otcpModalBlocked" => fault_json!(busy, message, "reason": "otcpModalBlocked",
                "job_id": get("job_id"),
                "dialogs": get("dialogs"),),
        "otcpDialogCommits" => fault_json!(conflict, message, "reason": "otcpDialogCommits",
                "job_id": get("job_id"),
                "dialogs": get("dialogs"),),
        "otcpRevisionConflict" => fault_json!(conflict, message, "reason": "otcpRevisionConflict",
                "job_id": get("job_id"),),
        "otcpNotReady" => fault_json!(io_error, message, "reason": "otcpNotReady",
                "job_id": get("job_id"),),
        "otcpContentGone" => fault_json!(clip_not_found, message, "reason": "otcpContentGone",
                "job_id": get("job_id"),
                "content_id": get("content_id"),),
        "otcpMeasureFailed" => fault_json!(render_failed, message, "reason": "otcpMeasureFailed",
                "job_id": get("job_id"),
                "measurement": data.clone(),),
        "otcpNoEditor" => fault_json!(io_error, message, "reason": "otcpNoEditor",
                "job_id": get("job_id"),),
        "otcpUnsupportedBuild" => fault_json!(io_error, message, "reason": "otcpUnsupportedBuild",
                "job_id": get("job_id"),
                "build_commit": get("build_commit"),
                "missing_capabilities": get("missing_capabilities"),),
        "otcpDoubleCorrection" => fault_json!(conflict, message, "reason": "otcpDoubleCorrection",
                "track_id": get("track_id"),
                "device_id": get("device_id"),),
        "otcpStereoUnsupported" => {
            fault_json!(invalid_param, message, "reason": "otcpStereoUnsupported",
                "track_id": get("track_id"),
                "clip_id": get("clip_id"),
                "channels": get("channels"),)
        }
        "otcpServerGone" => fault_json!(io_error, message, "reason": "otcpServerGone",
                "job_id": get("job_id"),),
        "otcpBusy" => fault_json!(busy, message, "reason": "otcpBusy", "job_id": get("job_id"),),
        "otcpJobNotFound" => fault_json!(entity_not_found, message, "reason": "otcpJobNotFound",
                "job_id": get("job_id"),),
        "otcpNotesUnavailable" => {
            fault_json!(entity_not_found, message, "reason": "otcpNotesUnavailable",
                "job_id": get("job_id"),
                "content_id": get("content_id"),)
        }
        "otcpNotConfigured" => fault_json!(io_error, message, "reason": "otcpNotConfigured",),
        "otcpSourceNotWav" => fault_json!(io_error, message, "reason": "otcpSourceNotWav",
                "track_id": get("track_id"),
                "clip_id": get("clip_id"),
                "detail": get("detail"),),
        "otcpSourceLicenseMissing" => {
            fault_json!(conflict, message, "reason": "otcpSourceLicenseMissing",
                "track_id": get("track_id"),
                "clip_id": get("clip_id"),
                "asset": get("asset"),)
        }
        "otcpTimeGridUnsupported" => {
            fault_json!(invalid_param, message, "reason": "otcpTimeGridUnsupported",
                "job_id": get("job_id"),)
        }
        _ => {
            fault_json!(io_error, format!("未知 OTCP 错误（{}）：{message}", error.reason), "reason": "otcpServerGone",
                "job_id": get("job_id"),)
        }
    }
}

/// `keyRoot`：整数 0–11（C=0）。
fn parse_key_root(call: &ToolCall) -> Result<u8, Fault> {
    let value = call
        .arguments
        .get("keyRoot")
        .and_then(Value::as_u64)
        .ok_or_else(|| Fault::invalid_param_msg("`keyRoot` 必须是 0–11 的整数（C=0）"))?;
    validate_key_root(value)
}

/// 与 [`parse_key_root`] 同一个值域与同一条错误原文（GUI 直接给整数时走这里）。
pub fn validate_key_root(value: u64) -> Result<u8, Fault> {
    if value > 11 {
        return Err(Fault::invalid_param_msg(format!(
            "`keyRoot` 须在 0–11 之间，实际 {value}"
        )));
    }
    Ok(u8::try_from(value).expect("已验 ≤ 11"))
}

/// `scale`：须在 `VALID_SCALES` 里。
fn parse_scale(call: &ToolCall) -> Result<String, Fault> {
    let scale = super::arg_str(call, "scale").ok_or_else(|| {
        Fault::invalid_param_msg("`scale` 必须是音阶名（major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）",
        )
    })?;
    validate_scale(scale)
}

/// 与 [`parse_scale`] 同一个值域与同一条错误原文。
pub fn validate_scale(scale: &str) -> Result<String, Fault> {
    if VALID_SCALES.contains(&scale) {
        Ok(scale.to_owned())
    } else {
        Err(Fault::invalid_param_msg(format!(
            "`scale` 非法：{scale}（须为 major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）"
        )))
    }
}

/// `mode`：缺省 `snapNotes`；v1 只执行它。
fn parse_mode(call: &ToolCall) -> Result<String, Fault> {
    validate_mode(super::arg_str(call, "mode").unwrap_or("snapNotes"))
}

/// `mode` 的全部合法取值（契约枚举与 `tools/list` 广播的单一真相，T-FIX-2005431）。
pub const CORRECT_PITCH_MODES: [&str; 3] = ["snapNotes", "regenerate", "notesOnly"];

/// 与 [`parse_mode`] 同一个值域与同一条错误原文。
pub fn validate_mode(mode: &str) -> Result<String, Fault> {
    if !CORRECT_PITCH_MODES.contains(&mode) {
        return Err(Fault::invalid_param_msg(format!(
            "`mode` 非法：{mode}（须为 {}）",
            CORRECT_PITCH_MODES.join(" | ")
        )));
    }
    match mode {
        "snapNotes" => Ok(mode.to_owned()),
        _ => Err(Fault::invalid_param_msg(format!(
            "模式 {mode} 未在 v1 开放（只执行 snapNotes；regenerate / notesOnly 须先在无头环境探针验证，见设计稿 §9）"
        ))),
    }
}

/// `tuningHz`（A4 频率）合理带宽下限：巴洛克 415 Hz 以下再留余量。
pub const TUNING_HZ_MIN: f64 = 380.0;
/// `tuningHz`（A4 频率）合理带宽上限：现代 440–446 Hz 以上再留余量。
pub const TUNING_HZ_MAX: f64 = 480.0;

/// `tuningHz`：缺省 440；给了就必须是数字（非数字不静默回落缺省）。
fn parse_tuning_hz(call: &ToolCall) -> Result<f32, Fault> {
    match call.arguments.get("tuningHz") {
        None => validate_tuning_hz(440.0),
        Some(value) => match value.as_f64() {
            Some(number) => validate_tuning_hz(number),
            None => Err(tuning_hz_out_of_range(value.clone())),
        },
    }
}

fn tuning_hz_out_of_range(received: Value) -> Fault {
    Fault::invalid_param(
        format!(
            "`tuningHz` 须为 [{TUNING_HZ_MIN}, {TUNING_HZ_MAX}] Hz 内的有限数（A4 频率，缺省 440），实际 {received}"
        ),
        serde_json::json!({
            "reason": "tuningHzOutOfRange",
            "parameter": "tuningHz",
            "received": received,
            "minHz": TUNING_HZ_MIN,
            "maxHz": TUNING_HZ_MAX,
            "hint": "A4 频率取常见定音带宽内的值，如 415.3（巴洛克）/ 432 / 440 / 442 / 446",
        }),
    )
}

/// 与 [`parse_tuning_hz`] 同一个值域与同一条错误原文（GUI 共用）。
/// 旧界 (0, 20000] 放行 1e-308（转 f32 下溢为 0）/ 1 / 20000 这类
/// 荒谬 A4，dryRun 还报 wouldSubmit=true 无警告（ISS-MYC7AXD6-F30518）；
/// 收紧到合理定音带宽后真提交与 dryRun 同路响亮拒绝。
pub fn validate_tuning_hz(value: f64) -> Result<f32, Fault> {
    if !value.is_finite() || !(TUNING_HZ_MIN..=TUNING_HZ_MAX).contains(&value) {
        return Err(tuning_hz_out_of_range(serde_json::json!(value)));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(value as f32)
}

/// `noteOps`：对象数组（JSON 原样透传给 `content.editNotes`）。
fn parse_note_ops(call: &ToolCall) -> Result<Vec<Value>, Fault> {
    let Some(raw) = call.arguments.get("noteOps") else {
        return Ok(Vec::new());
    };
    let items = raw
        .as_array()
        .ok_or_else(|| Fault::invalid_param_msg("`noteOps` 必须是对象数组"))?;
    if items.len() > MAX_CORRECT_PITCH_NOTE_OPS {
        return Err(Fault::invalid_param(
            format!(
                "`noteOps` 有 {} 项，超过上限 {MAX_CORRECT_PITCH_NOTE_OPS}；整批拒绝、未启动校正任务，请分批或缩小输入",
                items.len()
            ),
            serde_json::json!({
                "reason": "parameterTooManyItems",
                "parameter": "noteOps",
                "received": items.len(),
                "maxItems": MAX_CORRECT_PITCH_NOTE_OPS,
                "hint": format!("每次最多传 {MAX_CORRECT_PITCH_NOTE_OPS} 项；请分批提交"),
            }),
        ));
    }
    for item in items {
        if !item.is_object() {
            return Err(Fault::invalid_param_msg("`noteOps` 的每一项都必须是对象"));
        }
    }
    Ok(items.clone())
}

/// `job_id`：必填；只接受 `[A-Za-z0-9_-]{1,64}`（收据路径的目录名，⛔ 不接受 `/` 与 `..`）。
fn parse_job_id(call: &ToolCall) -> Result<String, Fault> {
    let job_id = super::arg_str(call, "job_id")
        .ok_or_else(|| Fault::invalid_param_msg("`job_id` 必须是字符串（提交时返回的 job_id）"))?;
    if job_id.is_empty()
        || job_id.len() > 64
        || !job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Fault::invalid_param_msg(format!(
            "`job_id` 非法：{job_id}（只接受 [A-Za-z0-9_-]，至多 64 字符）"
        )));
    }
    Ok(job_id.to_owned())
}

/// 读一个 `EntityId` 实参值（`trackId` / `clipId` 的可选形态）。
fn parse_id_arg(value: &Value, field: &str) -> Result<EntityId, Fault> {
    let text = value
        .as_str()
        .ok_or_else(|| Fault::invalid_param_msg(format!("`{field}` 必须是 26 字符 ULID 字符串")))?;
    EntityId::from_str(text)
        .map_err(|error| Fault::invalid_param_msg(format!("`{field}` 不是合法 ULID: {error}")))
}

/// 定位片段：返回（源资产哈希，源资产许可）。
fn resolve_clip(
    project: &yeban_model::YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
) -> Result<(AssetHash, String), Fault> {
    project
        .tracks
        .get(track_id)
        .ok_or_else(|| Fault::track_not_found_msg(format!("音轨 {track_id} 不存在")))?;
    let clip = project
        .clip_pool
        .get(clip_id)
        .ok_or_else(|| Fault::clip_not_found_msg(format!("片段 {clip_id} 不存在")))?;
    let ClipContent::Audio { asset, .. } = &clip.content else {
        return Err(Fault::invalid_param_msg(format!(
            "片段 {clip_id} 不是音频片段（OTCP 校正只接音频片段）"
        )));
    };
    let license = project.assets.get(asset).map(|meta| meta.license.clone());
    match license {
        Some(license) => Ok((asset.clone(), license)),
        None => Err(fault_for(&OtcpError::with_data(
            "otcpSourceLicenseMissing",
            format!("源资产 {asset} 在工程 assets 索引里没有许可条目，拒绝校正（不编造许可）"),
            serde_json::json!({
                "track_id": track_id.to_canonical_string(),
                "clip_id": clip_id.to_canonical_string(),
                "asset": asset.as_str(),
            }),
        ))),
    }
}

/// 双重校正检查：轨道已挂 OpenTune 外部效果绑定 ⇒ 拒绝（驱动与效果二选一）。
fn check_double_correction(
    project: &yeban_model::YebanProjectV1,
    track_id: &EntityId,
) -> Result<(), Fault> {
    let Some(track) = project.tracks.get(track_id) else {
        return Ok(());
    };
    if let Some(device) = find_opentune_device(track) {
        return Err(fault_for(&OtcpError::with_data(
            "otcpDoubleCorrection",
            format!(
                "音轨 {} 已挂 OpenTune 外部效果绑定（设备 {}），驱动与效果二选一，拒绝重复校正",
                track_id, device.id
            ),
            serde_json::json!({
                "track_id": track_id.to_canonical_string(),
                "device_id": device.id.to_canonical_string(),
            }),
        )));
    }
    Ok(())
}

/// 轨道上是否挂了 OpenTune 外部效果器（名 / 绑定路径 / 类名含 `opentune`，不分大小写）。
fn find_opentune_device(track: &TrackV3) -> Option<&yeban_model::DeviceDefinition> {
    track.devices.iter().find(|device| {
        device.kind == DeviceKind::ExternalEffect
            && (device.name.to_lowercase().contains("opentune")
                || device.plugin.as_ref().is_some_and(|binding| {
                    binding.path.to_lowercase().contains("opentune")
                        || binding
                            .class
                            .as_ref()
                            .is_some_and(|class| class.to_lowercase().contains("opentune"))
                }))
    })
}

/// 源音频制备：解码 → 立体声拒绝 → 重采样到工程采样率 → 写 PCM16 单声道 WAV。
fn prepare_source_wav(
    bytes: &[u8],
    config: &OtcpConfig,
    job_id: &str,
    project: &yeban_model::YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
) -> Result<(PathBuf, f64), Fault> {
    let source_not_wav = |detail: String| {
        fault_for(&OtcpError::with_data(
            "otcpSourceNotWav",
            format!("源音频解码失败：{detail}"),
            serde_json::json!({
                "track_id": track_id.to_canonical_string(),
                "clip_id": clip_id.to_canonical_string(),
                "detail": detail,
            }),
        ))
    };
    let decoded = yeban_decode::decode_bytes(bytes, &DecodeOptions::default())
        .map_err(|error| source_not_wav(error.to_string()))?;
    if decoded.channels() != 1 {
        return Err(fault_for(&OtcpError::with_data(
            "otcpStereoUnsupported",
            format!(
                "源音频是 {} 通道，v1 只接单声道片段（下混是后续决策，⛔ 不静默下混）",
                decoded.channels()
            ),
            serde_json::json!({
                "track_id": track_id.to_canonical_string(),
                "clip_id": clip_id.to_canonical_string(),
                "channels": decoded.channels(),
            }),
        )));
    }
    let rate = project.audio_config.sample_rate.hz();
    let resampled = resample_asset(&decoded, rate)
        .map_err(|error| source_not_wav(format!("重采样到 {rate} Hz 失败：{error}")))?;
    let samples = resampled.samples();
    #[allow(clippy::cast_precision_loss)]
    let duration_secs = samples.len() as f64 / f64::from(rate);
    let dir = config.job_dir(job_id);
    fs::create_dir_all(&dir).map_err(|error| {
        fault_for(&OtcpError::io(format!(
            "建任务目录 {} 失败：{error}",
            dir.display()
        )))
    })?;
    let path = dir.join("source.wav");
    write_wav_mono_pcm16(&path, rate, samples).map_err(|error| fault_for(&error))?;
    Ok((path, duration_secs))
}

/// 任务状态数据（`running` / `failed` / `cancelled` 的公共形状）。
fn job_summary(config: &OtcpConfig, receipt: &JobReceipt) -> Value {
    serde_json::json!({
        "jobId": receipt.job_id,
        "status": receipt.status,
        "dryRun": receipt.dry_run,
        "contentId": receipt.content_id,
        "notesBefore": {
            "count": receipt.notes_before.len(),
            "notes": notes_json(&receipt.notes_before),
        },
        "notesAfter": {
            "count": receipt.notes_after.len(),
            "notes": notes_json(&receipt.notes_after),
        },
        "measurement": receipt.measurement,
        "asset": Value::Null,
        "error": receipt.error,
        "server": receipt.server,
        "receiptPath": config.receipt_path(&receipt.job_id).display().to_string(),
    })
}

/// 成功任务的数据：`job_summary` + 导出资产（读导出文件算哈希）。
fn succeeded_data(config: &OtcpConfig, receipt: &JobReceipt) -> Result<Value, Fault> {
    let mut data = job_summary(config, receipt);
    let asset = match &receipt.export_path {
        None => Value::Null,
        Some(path) => {
            let bytes = super::store::read_bounded(Path::new(path), 512 * 1024 * 1024, path)
                .map_err(|_| {
                    fault_for(&OtcpError::with_data(
                        "otcpContentGone",
                        format!(
                            "任务 {} 已成功，但导出文件 {} 已不在任务目录",
                            receipt.job_id, path
                        ),
                        serde_json::json!({
                            "job_id": receipt.job_id,
                            "content_id": receipt.content_id,
                        }),
                    ))
                })?;
            serde_json::json!({
                "hash": AssetHash::of_bytes(&bytes).as_str(),
                "path": path,
                "byteLen": bytes.len(),
            })
        }
    };
    if let Some(object) = data.as_object_mut() {
        object.insert("asset".to_owned(), asset);
    }
    Ok(data)
}

/// 音符表（`Note` 的 JSON 形状与 OTCP `getNotes` 的返回一致）。
fn notes_json(notes: &[Note]) -> Value {
    Value::Array(
        notes
            .iter()
            .map(|note| {
                serde_json::json!({
                    "index": note.index,
                    "startContentSec": note.start_content_sec,
                    "endContentSec": note.end_content_sec,
                    "detectedMidi": note.detected_midi,
                    "targetMidi": note.target_midi,
                    "offsetCents": note.offset_cents,
                    "corrected": note.corrected,
                })
            })
            .collect(),
    )
}

/// 提交响应里的服务端块（构建提交 + 自测记录；提交时构建尚未启动，`build` 为 null）。
fn server_block(status: &yeban_otcp::DriverStatus) -> Value {
    serde_json::json!({
        "binaryPresent": status.binary_present,
        "binaryPath": status.binary_path.display().to_string(),
        "build": Value::Null,
        "instanceId": Value::Null,
        "selfTest": status.self_test,
    })
}

/// 片段→任务索引：`<control_root>/clip-jobs/<track>-<clip>.json`。
fn clip_index_path(config: &OtcpConfig, track_id: &EntityId, clip_id: &EntityId) -> PathBuf {
    config.control_root.join("clip-jobs").join(format!(
        "{}-{}.json",
        track_id.to_canonical_string(),
        clip_id.to_canonical_string()
    ))
}

/// 写片段→任务索引（提交时；最新一次提交覆盖旧的）。
fn write_clip_index(
    config: &OtcpConfig,
    track_id: &EntityId,
    clip_id: &EntityId,
    job_id: &str,
) -> Result<(), OtcpError> {
    let path = clip_index_path(config, track_id, clip_id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            OtcpError::io(format!("建索引目录 {} 失败：{error}", parent.display()))
        })?;
    }
    fs::write(&path, serde_json::json!({ "job_id": job_id }).to_string())
        .map_err(|error| OtcpError::io(format!("写片段索引 {} 失败：{error}", path.display())))?;
    Ok(())
}

/// 读片段→任务索引；无索引 ⇒ `otcpNotesUnavailable`。
fn read_clip_index(
    config: &OtcpConfig,
    track_id: &EntityId,
    clip_id: &EntityId,
) -> Result<String, Fault> {
    let unavailable = || {
        fault_for(&OtcpError::with_data(
            "otcpNotesUnavailable",
            format!("片段 {clip_id}（音轨 {track_id}）没有校正任务收据"),
            serde_json::json!({
                "job_id": Value::Null,
                "content_id": clip_id.to_canonical_string(),
            }),
        ))
    };
    let text = fs::read_to_string(clip_index_path(config, track_id, clip_id))
        .map_err(|_| unavailable())?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| {
            value
                .get("job_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(unavailable)
}

/// 按 `contentId` 找收据：扫任务目录（上限 500 条），逐条比 `content_id`。
fn find_receipt_by_content(config: &OtcpConfig, content_id: &str) -> Result<JobReceipt, Fault> {
    let unavailable = || {
        fault_for(&OtcpError::with_data(
            "otcpNotesUnavailable",
            format!("内容 {content_id} 没有校正任务收据"),
            serde_json::json!({
                "job_id": Value::Null,
                "content_id": content_id,
            }),
        ))
    };
    let jobs_dir = config.control_root.join("jobs");
    let entries = fs::read_dir(&jobs_dir).map_err(|_| unavailable())?;
    for (scanned, entry) in entries.flatten().enumerate() {
        if scanned >= 500 {
            break;
        }
        let path = entry.path().join("receipt.json");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(receipt) = serde_json::from_str::<JobReceipt>(&text) else {
            continue;
        };
        if receipt.content_id.as_deref() == Some(content_id) {
            return Ok(receipt);
        }
    }
    Err(unavailable())
}

/// 交付提案的标题（唯一键：`job_id` 是 ULID，全局唯一）。
fn delivery_title(job_id: &str) -> String {
    format!("音高校正 {job_id}")
}

/// 已有同任务的提案吗（上一轮 `mark_delivered` 失败后的补记口径）。
fn find_existing_proposal(domain: &Domain, job_id: &str) -> Option<String> {
    let title = delivery_title(job_id);
    domain
        .proposals
        .values()
        .find(|proposal| proposal.title == title)
        .map(|proposal| proposal.id.to_canonical_string())
}

/// 提案的摘要投影（与首次交付的响应形状一致）；记录不在内存里时只回 id。
fn proposal_summary(domain: &Domain, proposal_id: &str) -> Value {
    use std::str::FromStr as _;
    EntityId::from_str(proposal_id)
        .ok()
        .and_then(|id| domain.proposals.get(&id))
        .map_or_else(
            || serde_json::json!({ "proposalId": proposal_id }),
            |record| record.summary(),
        )
}

/// GUI / headless 交付所需的片段、字节与标题。
pub struct OtcpDeliveryParts {
    /// `SetAsset + SetClipAsset` 两条 op（已模拟校验）。
    pub ops: Vec<Op>,
    /// 校正后的 WAV 字节。
    pub asset_bytes: Vec<u8>,
    /// 交付提交标题。
    pub title: String,
    /// 片段 id（响应与错误载荷用）。
    pub clip_id: EntityId,
    /// 音轨 id（响应与错误载荷用）。
    pub track_id: EntityId,
}

/// 读收据 → 校验片段仍在 / 资产未变 / 导出文件仍在 → 造交付 op 与字节。
pub fn delivery_parts(
    project: &yeban_model::YebanProjectV1,
    receipt: &JobReceipt,
) -> Result<OtcpDeliveryParts, Fault> {
    let track_id = EntityId::from_str(&receipt.track_id).map_err(|error| {
        fault_for(&OtcpError::protocol(format!(
            "收据音轨 id 损坏（{}）：{error}",
            receipt.track_id
        )))
    })?;
    let clip_id = EntityId::from_str(&receipt.clip_id).map_err(|error| {
        fault_for(&OtcpError::protocol(format!(
            "收据片段 id 损坏（{}）：{error}",
            receipt.clip_id
        )))
    })?;
    let gone = |detail: String| {
        fault_for(&OtcpError::with_data(
            "otcpContentGone",
            detail,
            serde_json::json!({
                "job_id": receipt.job_id,
                "content_id": clip_id.to_canonical_string(),
            }),
        ))
    };
    project
        .tracks
        .get(&track_id)
        .ok_or_else(|| gone(format!("音轨 {track_id} 已不在工程里，交付无法定位片段")))?;
    let clip = project
        .clip_pool
        .get(&clip_id)
        .ok_or_else(|| gone(format!("片段 {clip_id} 已不在工程里，交付无法换资产")))?;
    let ClipContent::Audio { asset: current, .. } = &clip.content else {
        return Err(gone(format!(
            "片段 {clip_id} 已不是音频片段，交付无法换资产"
        )));
    };
    let source = AssetHash::parse(&receipt.source_asset_hash).map_err(|error| {
        fault_for(&OtcpError::protocol(format!(
            "收据源资产哈希损坏（{}）：{error}",
            receipt.source_asset_hash
        )))
    })?;
    if *current != source {
        return Err(fault_for(&OtcpError::with_data(
            "otcpRevisionConflict",
            format!(
                "片段 {clip_id} 的资产自提交后已变（提交时 {source}，现为 {current}），交付拒绝"
            ),
            serde_json::json!({ "job_id": receipt.job_id }),
        )));
    }
    let export_path = receipt.export_path.clone().ok_or_else(|| {
        gone(format!(
            "任务 {} 已成功，但收据里没有导出路径",
            receipt.job_id
        ))
    })?;
    let asset_bytes =
        super::store::read_bounded(Path::new(&export_path), 512 * 1024 * 1024, &export_path)
            .map_err(|_| {
                gone(format!(
                    "任务 {} 已成功，但导出文件 {export_path} 已不在任务目录",
                    receipt.job_id
                ))
            })?;
    let new_hash = AssetHash::of_bytes(&asset_bytes);
    let new_meta = AssetMetadata {
        hash: new_hash.clone(),
        original_path: format!("otcp-corrected/{}.wav", receipt.job_id),
        byte_len: u64::try_from(asset_bytes.len()).unwrap_or(u64::MAX),
        media_kind: MediaKind::Audio,
        license: receipt.source_license.clone(),

        frames: None,
        sample_rate: None,
    };
    let ops = vec![
        Op::SetAsset {
            asset_hash: new_hash.clone(),
            old_asset: project.assets.get(&new_hash).cloned(),
            new_asset: new_meta,
        },
        Op::SetClipAsset {
            clip_id,
            old_asset: current.clone(),
            new_asset: new_hash,
        },
    ];
    let mut simulated = project.clone();
    Op::Batch {
        ops: ops.clone(),
        description: delivery_title(&receipt.job_id),
    }
    .apply(&mut simulated)
    .map_err(|failure| error::from_model("交付模拟", &failure))?;
    simulated
        .validate()
        .map_err(|failure| error::from_model("交付结果校验", &failure))?;
    Ok(OtcpDeliveryParts {
        ops,
        asset_bytes,
        title: delivery_title(&receipt.job_id),
        clip_id,
        track_id,
    })
}

/// 成功任务的 plan：干跑 ⇒ 只回数据；已交付 ⇒ 只回数据；否则建交付计划。
fn plan_succeeded_job(
    domain: &Domain,
    config: &OtcpConfig,
    receipt: &JobReceipt,
) -> Result<Plan, Fault> {
    let mut data = succeeded_data(config, receipt)?;
    if receipt.dry_run {
        if let Some(object) = data.as_object_mut() {
            object.insert(
                "note".to_owned(),
                Value::from("dryRun：只做音符预测，未导出、未交付"),
            );
        }
        return Ok(Plan::OtcpJob { data });
    }
    if let Some(proposal_id) = &receipt.delivered_proposal_id {
        if let Some(object) = data.as_object_mut() {
            object.insert("proposal".to_owned(), proposal_summary(domain, proposal_id));
            object.insert(
                "note".to_owned(),
                Value::from("已交付（重复轮询不再重复建提案）"),
            );
        }
        return Ok(Plan::OtcpJob { data });
    }
    if let Some(proposal_id) = find_existing_proposal(domain, &receipt.job_id) {
        let _ = mark_delivered(config, &receipt.job_id, &proposal_id);
        if let Some(object) = data.as_object_mut() {
            object.insert(
                "proposal".to_owned(),
                proposal_summary(domain, &proposal_id),
            );
            object.insert("note".to_owned(), Value::from("已交付（上一轮收据补记）"));
        }
        return Ok(Plan::OtcpJob { data });
    }
    let Ok(project) = require_active(domain) else {
        if let Some(object) = data.as_object_mut() {
            object.insert(
                "delivery".to_owned(),
                serde_json::json!({ "pending": true, "reason": "noActiveProject" }),
            );
            object.insert(
                "note".to_owned(),
                Value::from("任务已成功，但当前无活跃工程，交付待定；打开工程后重轮询即可交付"),
            );
        }
        return Ok(Plan::OtcpJob { data });
    };
    let delivery = delivery_parts(project, receipt)?;
    let OtcpDeliveryParts {
        ops,
        asset_bytes,
        title,
        clip_id,
        track_id,
    } = delivery;
    let base_commit = domain
        .active_head()
        .ok_or_else(|| Fault::conflict_msg("主分支没有头提交（提交图谱未初始化）"))?;
    let base_digest = super::store::digest_of_project(project)?;
    let draft = ProposalDraft {
        kind: super::proposal::kinds::OTCP_CORRECT,
        title,
        description: format!(
            "OTCP 音高校正：片段 {clip_id}（音轨 {track_id}）换校正后资产；旧资产保留（历史仍引用）"
        ),
        ops,
        base_commit,
        base_undone: domain.undo_display().undone,
        base_digest,
        base_transform_clip_ids: std::collections::BTreeSet::new(),
    };
    Ok(Plan::OtcpDeliver {
        draft: Box::new(draft),
        include_ops: false,
        warnings: vec![],
        auto_merge: receipt.auto_merge,
        merge_commit_message: None,
        asset_bytes,
        job_id: receipt.job_id.clone(),
    })
}
