//! `[D56]` `yeban_export_diagnostics` 的实现 —— 把调试信息与相关文件采集并导出成 zip 诊断包。
use serde_json::{Map, Value, json};

use super::error::Fault;
use super::store;
use super::{ToolResponse, engine_state, require_active};

/// `plan` 的产物：已校验的输出目录 + 要在 `apply` 阶段采集的内容。
#[derive(Debug, Clone)]
pub struct DiagnosticsExport {
    /// 输出目录；`None` 表示用**系统临时目录**（不写当前目录，免得污染仓库）。
    pub out_dir: Option<std::path::PathBuf>,
    /// `includeProject`：默认 `false`（隐私决定）。`true` 时才把工程文档放进 `project/`。
    pub include_project: bool,
    /// 是否允许覆盖已存在的同名诊断包（默认 `false`：响亮拒绝 exportTargetExists）。
    pub overwrite: bool,
}

/// 读一个可选布尔入参（缺省 `false`；给了非布尔值就带内拒绝，不猜）。
fn bool_arg(arguments: &Map<String, Value>, key: &str) -> Result<bool, Fault> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(Fault::invalid_param_msg(format!("`{key}` 必须是布尔"))),
    }
}

/// 校验入参。**不**读取工程，因此无需 `require_active`。
pub fn plan(
    arguments: &Map<String, Value>,
    active_path: Option<&std::path::Path>,
    sandbox_project_path: Option<&std::path::Path>,
) -> Result<DiagnosticsExport, Fault> {
    let out_dir = match arguments.get("outDir") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let path = store::expand_tilde_path(std::path::Path::new(s))?;
            if path.is_file() {
                return Err(Fault::invalid_param_msg(
                    "`outDir` 指向一个已存在的**文件**；需要目录",
                ));
            }
            Some(path)
        }
        Some(_) => {
            return Err(Fault::invalid_param_msg("`outDir` 必须是字符串"));
        }
    };
    if let Some(out_dir) = &out_dir {
        store::guard_directory_output_with_sandbox(out_dir, active_path, sandbox_project_path)?;
    }
    let include_project = bool_arg(arguments, "includeProject")?;
    let overwrite = bool_arg(arguments, "overwrite")?;
    Ok(DiagnosticsExport {
        out_dir,
        include_project,
        overwrite,
    })
}

/// 执行导出。**这是唯一产生副作用的地方**（写一个独立 zip，不改工程状态 ⇒ `side_effect = ReadOnly`）。
pub fn apply(
    domain: &mut super::Domain,
    planned: &DiagnosticsExport,
) -> Result<ToolResponse, Fault> {
    let out_dir = match &planned.out_dir {
        Some(p) => p.clone(),
        None => std::env::temp_dir(),
    };
    store::guard_directory_output_with_sandbox(
        &out_dir,
        domain.active_path(),
        domain.export_sandbox_project_path(),
    )?;
    if !out_dir.is_dir() {
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| Fault::io_msg(format!("创建输出目录失败 {}: {e}", out_dir.display())))?;
    }

    let state_json: Option<String> = match require_active(domain) {
        Ok(project) => {
            let undo_display = domain.undo_display();
            let snapshot = engine_state::snapshot(
                project,
                engine_state::SessionInputs {
                    session: domain.session(),
                    undo: &undo_display,
                    undo_cursor: undo_display.undoable,
                    history: &domain.graph().history_stats(),
                    state_revision: domain.state_revision(),
                },
                engine_state::HostReadings {
                    mirror: domain.engine_readings(),
                    scene_launches_applied: domain.scene_launches_applied(),
                    pdc: domain.pdc_readings(),
                },
                None,
                engine_state::ReadingsCursor {
                    revision: domain.readings_revision(),
                    tail: domain.readings_tail(),
                    since: None,
                },
                false,
            );
            snapshot
                .ok()
                .and_then(|value| serde_json::to_string(&value).ok())
        }
        Err(_) => None,
    };

    let collected = yeban_diagnostics::collect_local_bundle(Vec::new(), Vec::new());
    let project_files: Vec<(String, Vec<u8>)> = if planned.include_project {
        let project = require_active(domain).map_err(|_| {
            Fault::invalid_param_msg(
                "`includeProject=true` 但当前没有活跃工程；本次未写出任何诊断包",
            )
        })?;
        let bytes = serde_json::to_vec(project).map_err(|e| {
            Fault::io_msg(format!(
                "`includeProject=true` 但工程文档序列化失败（{e}）；本次未写出任何诊断包"
            ))
        })?;
        vec![("project.json".to_owned(), bytes)]
    } else {
        Vec::new()
    };

    // 缺失音频资产披露恒随包（与 preflight 同一 `missingAudioAssets` 形状），
    // 不受 includeProject 隐私开关影响；无活跃工程时如实为空清单 + 计数 0。
    let missing_audio_assets: Vec<Value> = match require_active(domain) {
        Ok(project) => {
            let assets = domain.asset_snapshot();
            let missing: Vec<_> = store::missing_audio_assets(project, &assets)
                .into_iter()
                .collect();
            store::missing_audio_assets_json(project, &missing)
        }
        Err(_) => Vec::new(),
    };
    let disclosure = serde_json::to_vec(&json!({
        "missingAudioAssets": missing_audio_assets,
        "missingAudioAssetCount": missing_audio_assets.len(),
    }))
    .map_err(|e| {
        Fault::io_msg(format!(
            "缺失资产披露序列化失败（{e}）；本次未写出任何诊断包"
        ))
    })?;
    let disclosures = vec![("missing-audio-assets.json".to_owned(), disclosure)];

    let inputs = yeban_diagnostics::BundleInputs {
        state_json: state_json.as_deref(),
        config_json: Some(&collected.config_json),
        logs: &collected.logs,
        crashes: &collected.crashes,
        project: &project_files,
        disclosures: &disclosures,
    };
    let policy = yeban_diagnostics::ExportPolicy {
        overwrite: planned.overwrite,
    };
    let report =
        yeban_diagnostics::export_diagnostics(&out_dir, inputs, policy).map_err(|e| match e {
            yeban_diagnostics::DiagError::TargetExists(path) => Fault::conflict(
                format!("同名诊断包已存在，拒绝覆盖：{}", path.display()),
                serde_json::json!({
                    "reason": "exportTargetExists",
                    "path": path.display().to_string(),
                    "overwrite": planned.overwrite,
                    "hint": "确认要替换该诊断包后传入 overwrite=true；或换一个输出目录。",
                }),
            ),
            other => Fault::io_msg(format!("导出诊断包失败: {other}")),
        })?;

    let entries: Vec<Value> = report
        .entries
        .iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                "bytes": entry.bytes,
                "sha256": entry.sha256,
            })
        })
        .collect();

    let project_included = report
        .entries
        .iter()
        .any(|entry| entry.name.starts_with("project/"));

    let plugins_not_executed: Vec<String> = match require_active(domain) {
        Ok(project) => {
            let mut list = Vec::new();
            for track in project.tracks.values() {
                if track.id == project.master_bus_track_id {
                    for d in &track.devices {
                        if !d.bypassed
                            && matches!(
                                d.kind,
                                yeban_model::DeviceKind::ExternalInstrument
                                    | yeban_model::DeviceKind::ExternalEffect
                            )
                        {
                            list.push(yeban_render::plugin_hosting::not_executed_label(
                                &track.name,
                                &d.name,
                                d.kind,
                                "master-bus-external-plugin-unhosted",
                            ));
                        }
                    }
                    continue;
                }
                for unhosted in
                    yeban_render::plugin_hosting::unhosted_external_devices_for_chain(track)
                {
                    list.push(yeban_render::plugin_hosting::not_executed_label(
                        &track.name,
                        &unhosted.name,
                        unhosted.kind,
                        unhosted.reason,
                    ));
                }
            }
            list
        }
        Err(_) => Vec::new(),
    };

    Ok(ToolResponse::success(json!({
        "path": report.path.display().to_string(),
        "bytes": report.bytes,
        "sha256": report.sha256,
        "entries": entries,
        "projectIncluded": project_included,
        "pluginsNotExecuted": plugins_not_executed,
        "missingAudioAssets": missing_audio_assets,
        "missingAudioAssetCount": missing_audio_assets.len(),
        "overwritten": report.overwritten,
    })))
}
