//! `yeban_cleanup_unused_assets`（2016847）：未引用资产读数与清理。
//!
//! 判定单一定义在 `yeban_model::asset_audit`。清理走既有提交图谱：
//! 索引条目以 `Op::RemoveAsset` 提交（可撤销），池字节移入会话 retired
//! 暂存；撤销恢复索引时对账把字节移回池，保存只写池内字节。

use std::sync::Arc;

use serde_json::Value;
use yeban_model::asset_audit::{UnreferencedAsset, unreferenced_assets};
use yeban_model::{Op, OpOrigin};

use super::error::Fault;
use super::{Domain, Plan, arg_bool, no_active_project, undo_refusal_to_fault};
use crate::tools::{ToolCall, ToolResponse};
use crate::undo_session::{self, CommitRequest};

/// 当前会话的未引用资产清单（无活跃工程 ⇒ 空）。
#[must_use]
pub fn readout(domain: &Domain) -> Vec<UnreferencedAsset> {
    let Some(active) = domain.active.as_ref() else {
        return Vec::new();
    };
    unreferenced_assets(
        &active.project,
        Some(domain.graph()),
        active
            .assets
            .iter()
            .map(|(hash, bytes)| (hash, u64::try_from(bytes.len()).unwrap_or(u64::MAX))),
    )
}

/// 读数 JSON：`{count, totalBytes, items:[{hash,name,bytes,indexed}]}`。
#[must_use]
pub fn readout_value(items: &[UnreferencedAsset]) -> Value {
    serde_json::json!({
        "count": items.len(),
        "totalBytes": items.iter().map(|item| item.bytes).sum::<u64>(),
        "items": items.iter().map(|item| serde_json::json!({
            "hash": item.hash.to_string(),
            "name": item.name,
            "bytes": item.bytes,
            "indexed": item.indexed,
        })).collect::<Vec<_>>(),
    })
}

/// 只读规划：`confirm` 缺省 `false`（只列清单）；`true` 才清理。
pub fn plan(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    if domain.active.is_none() {
        return Err(no_active_project());
    }
    let confirm = arg_bool(call, "confirm", false);
    let dry_run = arg_bool(call, "dryRun", false);
    if confirm && dry_run {
        return Err(Fault::invalid_param_msg(
            "`confirm: true` and `dryRun: true` conflict; pass only one",
        ));
    }
    Ok(Plan::CleanupUnusedAssets {
        confirm,
        items: readout(domain),
    })
}

/// 施加：确认时提交 `RemoveAsset` 并把池字节移入 retired；未确认只回清单。
pub fn apply(
    domain: &mut Domain,
    confirm: bool,
    items: &[UnreferencedAsset],
) -> Result<ToolResponse, Fault> {
    let mut data = readout_value(items);
    let applied = confirm && !items.is_empty();
    if applied {
        let ops: Vec<Op> = {
            let active = domain.active.as_ref().ok_or_else(no_active_project)?;
            items
                .iter()
                .filter(|item| item.indexed)
                .filter_map(|item| {
                    active
                        .project
                        .assets
                        .get(&item.hash)
                        .map(|previous| Op::RemoveAsset {
                            asset_hash: item.hash.clone(),
                            previous_asset: previous.clone(),
                        })
                })
                .collect()
        };
        let mut commit = None;
        if !ops.is_empty() {
            let now_ms = domain.now_ms();
            let Domain {
                active,
                graph,
                undo,
                ..
            } = domain;
            let active = active.as_mut().ok_or_else(no_active_project)?;
            *active.cached_digest.borrow_mut() = None;
            *active.clip_digest_cache.borrow_mut() = super::store::ClipDigestCache::new();
            commit = Some(
                undo_session::commit(
                    graph.make_mut(),
                    &mut active.project,
                    undo,
                    CommitRequest {
                        now_ms,
                        origin: OpOrigin::McpEdit {
                            agent_name: super::AGENT_NAME.to_owned(),
                        },
                        message: format!("cleanup_unused_assets {} assets", items.len()),
                        ops,
                    },
                )
                .map_err(undo_refusal_to_fault)?,
            );
        }
        let active = domain.active.as_mut().ok_or_else(no_active_project)?;
        let mut removed = Vec::new();
        let mut failures = Vec::new();
        for item in items {
            match Arc::make_mut(&mut active.assets).remove(&item.hash) {
                Some(bytes) => {
                    active.assets_dirty = true;
                    active.verified_asset_hashes.remove(&item.hash);
                    active.retired_hashes.insert(item.hash.clone());
                    active.retired_assets.insert(item.hash.clone(), bytes);
                    removed.push(item.hash.to_string());
                }
                None => failures.push(serde_json::json!({
                    "hash": item.hash.to_string(),
                    "reason": "poolBytesMissing",
                })),
            }
        }
        if !removed.is_empty() {
            domain.mark_assets_changed();
        }
        if let Value::Object(map) = &mut data {
            map.insert("removed".to_owned(), Value::from(removed));
            map.insert("failures".to_owned(), Value::from(failures));
            if let Some(commit) = commit {
                map.insert(
                    "commit".to_owned(),
                    Value::from(commit.to_canonical_string()),
                );
            }
        }
    }
    if let Value::Object(map) = &mut data {
        map.insert("applied".to_owned(), Value::from(applied));
        map.insert("confirm".to_owned(), Value::from(confirm));
        // ISS-MYABIZF2-F25B8C：applied 删除靠 assets_dirty 标脏、保存时
        // 写容器才持久化；回执如实披露 dirty，调用方不必猜是否已落盘。
        map.insert("dirty".to_owned(), Value::from(domain.is_dirty()));
        map.insert("commitCount".to_owned(), Value::from(domain.commit_count()));
    }
    Ok(ToolResponse::success(data))
}

/// 对账 retired 暂存：索引恢复（撤销清理等）⇒ 字节回池；池已有 ⇒ 丢弃暂存副本。
pub fn reconcile_retired(domain: &mut Domain) {
    let Some(active) = domain.active.as_mut() else {
        return;
    };
    let mut changed = false;
    let restore: Vec<_> = active
        .retired_assets
        .keys()
        .filter(|hash| {
            active.project.assets.contains_key(*hash) && !active.assets.contains_key(*hash)
        })
        .cloned()
        .collect();
    for hash in restore {
        if let Some(bytes) = active.retired_assets.remove(&hash) {
            active.assets_dirty = true;
            active.verified_asset_hashes.insert(hash.clone());
            Arc::make_mut(&mut active.assets).insert(hash, bytes);
            changed = true;
        }
    }
    active
        .retired_assets
        .retain(|hash, _| !active.assets.contains_key(hash));
    // 重做清理：索引再次消失且哈希曾被清理 ⇒ 字节再次移出池。
    let re_retire: Vec<_> = active
        .retired_hashes
        .iter()
        .filter(|hash| {
            !active.project.assets.contains_key(*hash) && active.assets.contains_key(*hash)
        })
        .cloned()
        .collect();
    for hash in re_retire {
        if let Some(bytes) = Arc::make_mut(&mut active.assets).remove(&hash) {
            active.assets_dirty = true;
            active.verified_asset_hashes.remove(&hash);
            active.retired_assets.insert(hash, bytes);
            changed = true;
        }
    }
    if changed {
        domain.mark_assets_changed();
    }
}

/// 宿主（GUI）提交含 `RemoveAsset` 时同步把池字节移入 retired（与 MCP 清理同口径）。
pub fn retire_removed_assets(domain: &mut Domain, ops: &[Op]) {
    let Some(active) = domain.active.as_mut() else {
        return;
    };
    let mut changed = false;
    for op in ops {
        if let Op::RemoveAsset { asset_hash, .. } = op
            && let Some(bytes) = Arc::make_mut(&mut active.assets).remove(asset_hash)
        {
            active.assets_dirty = true;
            active.verified_asset_hashes.remove(asset_hash);
            active.retired_hashes.insert(asset_hash.clone());
            active.retired_assets.insert(asset_hash.clone(), bytes);
            changed = true;
        }
    }
    if changed {
        domain.mark_assets_changed();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use yeban_model::project::{
        AssetMetadata, ClipContent, ClipPoolEntry, MediaKind, YebanProjectV1,
    };
    use yeban_model::{AssetHash, EntityId};

    use super::super::{Domain, SessionSeed, execute};
    use crate::tools::ToolCall;

    fn meta(hash: &AssetHash, name: &str, bytes: u64) -> AssetMetadata {
        AssetMetadata {
            hash: hash.clone(),
            original_path: name.to_owned(),
            byte_len: bytes,
            media_kind: MediaKind::Audio,
            license: "unknown".to_owned(),
            frames: None,
            sample_rate: None,
        }
    }

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            tool: crate::tools::tool(name).expect("registered tool"),
            arguments: args.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn cleanup_lists_then_removes_unreferenced_and_undo_restores() {
        let used = AssetHash::of_bytes(b"used-bytes");
        let unused = AssetHash::of_bytes(b"unused-bytes!");
        let orphan = AssetHash::of_bytes(b"orphan");
        let mut project = YebanProjectV1::default();
        project
            .assets
            .insert(used.clone(), meta(&used, "used.wav", 10));
        project
            .assets
            .insert(unused.clone(), meta(&unused, "unused.wav", 13));
        let clip_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "used".to_owned(),
                content: ClipContent::Audio {
                    asset: used.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: 0.0,
                },
            },
        );
        let mut assets = BTreeMap::new();
        assets.insert(used.clone(), b"used-bytes".to_vec());
        assets.insert(unused.clone(), b"unused-bytes!".to_vec());
        assets.insert(orphan.clone(), b"orphan".to_vec());
        let mut domain = Domain::new();
        domain
            .reset_history(SessionSeed {
                path: std::env::temp_dir()
                    .join(format!("yeban-cleanup-test-{}.yeban", std::process::id())),
                path_is_save_target: true,
                read_only: false,
                project,
                digest: "test".to_owned(),
                lock: None,
                history: None,
                assets,
                proposals: BTreeMap::new(),
                ephemeral_sample_copy: false,
                load_notes: Vec::new(),
                proposals_segment_missing: false,
            })
            .expect("seed session");

        // 缺省只列清单，不删。
        let listed = execute(
            &mut domain,
            &call("yeban_cleanup_unused_assets", serde_json::json!({})),
        )
        .expect("list");
        let data = &listed["data"];
        assert_eq!(data["applied"], false);
        assert_eq!(data["count"], 2);
        assert_eq!(data["totalBytes"], 19);
        assert!(domain.active.as_ref().unwrap().assets.contains_key(&unused));

        // query 读数同口径。
        let query = execute(
            &mut domain,
            &call("yeban_query_project", serde_json::json!({})),
        )
        .expect("query");
        assert_eq!(query["data"]["unreferencedAssets"]["count"], 2);

        // confirm:true 清理：未引用移出池+索引，引用资产不动。
        let cleaned = execute(
            &mut domain,
            &call(
                "yeban_cleanup_unused_assets",
                serde_json::json!({"confirm": true}),
            ),
        )
        .expect("cleanup");
        assert_eq!(cleaned["data"]["applied"], true);
        let active = domain.active.as_ref().unwrap();
        assert!(active.assets.contains_key(&used));
        assert!(!active.assets.contains_key(&unused));
        assert!(!active.assets.contains_key(&orphan));
        assert!(active.project.assets.contains_key(&used));
        assert!(!active.project.assets.contains_key(&unused));

        // 撤销清理：索引与字节都回来。
        let undone =
            execute(&mut domain, &call("yeban_undo", serde_json::json!({}))).expect("undo");
        assert_eq!(undone["data"]["undone"], true);
        let active = domain.active.as_ref().unwrap();
        assert!(active.project.assets.contains_key(&unused));
        assert!(active.assets.contains_key(&unused));

        // 重做：再次移除。
        execute(&mut domain, &call("yeban_redo", serde_json::json!({}))).expect("redo");
        let active = domain.active.as_ref().unwrap();
        assert!(!active.project.assets.contains_key(&unused));
        assert!(!active.assets.contains_key(&unused));
        assert!(active.assets.contains_key(&used));

        // 保存后重开：被删资产不在容器里，引用资产完好，读数为 0。
        let path = domain.active.as_ref().unwrap().path.clone();
        execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("save");
        let bytes = std::fs::read(&path).expect("saved file");
        let archive = yeban_model::container::read_project_container(
            &bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .expect("reopen container");
        let saved: Vec<_> = archive
            .assets
            .iter()
            .map(|(hash, _)| hash.clone())
            .collect();
        assert_eq!(saved, vec![used.clone()]);
        assert!(archive.project.assets.contains_key(&used));
        assert!(!archive.project.assets.contains_key(&unused));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
    }

    #[test]
    fn cleanup_on_clean_project_marks_dirty_and_persists_after_save() {
        // ISS-MYABIZF2-F25B8C: an applied deletion on a clean project must
        // mark the session dirty so the next save writes the container
        // instead of skipping as unchanged (asset resurrecting on reopen).
        let orphan = AssetHash::of_bytes(b"clean-orphan");
        let mut assets = BTreeMap::new();
        assets.insert(orphan.clone(), b"clean-orphan".to_vec());
        let path = std::env::temp_dir().join(format!(
            "yeban-cleanup-clean-persist-{}.yeban",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
        let mut domain = Domain::new();
        domain
            .reset_history(SessionSeed {
                path: path.clone(),
                path_is_save_target: true,
                read_only: false,
                project: YebanProjectV1::default(),
                digest: "test".to_owned(),
                lock: None,
                history: None,
                assets,
                proposals: BTreeMap::new(),
                ephemeral_sample_copy: false,
                load_notes: Vec::new(),
                proposals_segment_missing: false,
            })
            .expect("seed session");
        execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("initial save");
        assert!(!domain.is_dirty(), "project must be clean before cleanup");

        let cleaned = execute(
            &mut domain,
            &call(
                "yeban_cleanup_unused_assets",
                serde_json::json!({"confirm": true}),
            ),
        )
        .expect("cleanup");
        assert_eq!(cleaned["data"]["applied"], true, "{cleaned}");
        assert_eq!(cleaned["data"]["dirty"], true, "{cleaned}");
        assert!(domain.is_dirty(), "applied cleanup must mark dirty");

        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("save after cleanup");
        assert_eq!(saved["data"]["skipped"], false, "{saved}");
        let bytes = std::fs::read(&path).expect("saved file");
        let archive = yeban_model::container::read_project_container(
            &bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .expect("reopen container");
        assert!(
            archive.assets.iter().all(|(hash, _)| hash != &orphan),
            "deleted asset resurrected in container"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
    }

    #[test]
    fn confirm_and_dry_run_conflict_is_rejected() {
        let mut domain = Domain::new();
        let path = std::env::temp_dir().join(format!(
            "yeban-cleanup-conflict-{}.yeban",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
        execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({"path": path, "create": true, "title": "conflict"}),
            ),
        )
        .expect("create");
        let resp = execute(
            &mut domain,
            &call(
                "yeban_cleanup_unused_assets",
                serde_json::json!({"confirm": true, "dryRun": true}),
            ),
        )
        .expect("domain error envelope");
        assert_eq!(resp["status"], "error", "{resp}");
        assert_eq!(resp["error"]["code"], "INVALID_PARAMETER_RANGE", "{resp}");
        assert!(
            resp["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("conflict")),
            "{resp}"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
    }

    #[test]
    fn put_asset_marks_assets_dirty_and_forces_save_write() {
        let mut domain = Domain::new();
        let path = std::env::temp_dir().join(format!(
            "yeban-cleanup-assets-dirty-{}.yeban",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
        execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({"path": path, "create": true, "title": "dirty"}),
            ),
        )
        .expect("create");
        let extra = domain.put_asset(b"new-audio-bytes".to_vec()).expect("put");
        assert!(domain.is_dirty(), "put_asset must mark session dirty");
        assert!(domain.unsaved_document_edits());
        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("save");
        assert_eq!(saved["data"]["skipped"], false, "{saved}");
        assert!(!domain.is_dirty(), "save must clear assets_dirty");
        let bytes = std::fs::read(&path).expect("read saved");
        let archive = yeban_model::container::read_project_container(
            &bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .expect("read container");
        assert!(archive.assets.iter().any(|(h, _)| h == &extra));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
    }
}
