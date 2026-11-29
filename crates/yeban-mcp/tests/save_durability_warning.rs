//! T-FIX-498：`yeban_save_project` 回执与 `host_save_project` 读数带持久化读数。
//!
//! 两条判据（都是**成功路径**的读数形状 —— 警告路径由 `store.rs` 的注入缝判据
//! `atomic_write_reports_warning_when_dir_sync_fails_but_file_is_committed` 覆盖，
//! 断电注入在测试里不构造）：
//! 1. 写盘分支：工具回执带 `"durabilityWarning": null`（刷目录成功时无警告），
//!    且 `host_save_project` 的 `durability_warning` 是 `None`。
//! 2. 跳过分支（内存与磁盘一致）：同样带 `"durabilityWarning": null`。
//!
//! 夹具：`filled_project()` 注入内存会话，工程路径 `<scratch>/proj/song.yeban`。
//! 会话 CAS 池同时捆 `filled_project_assets()`（与 `filled_project()` 同源）：
//! `filled_project()` 的 clip_pool 音频片段引用 kick 哈希，池里没有对应字节时
//! 存盘审计（T-FIX-500/665 的 `missing_audio_assets`）会把保存当悬空资产拒绝，
//! 判据在 durability 读数之前就红掉 —— 见 T-FIX-734 的同款夹具侧修复。

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;
use yeban_model::samples::{filled_project, filled_project_assets};

/// 一个临时目录，`Drop` 时删除自己。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-save-durability-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fresh_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn call_tool(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    response.result.unwrap_or_else(|| {
        panic!(
            "工具 {name} 必须成功: {}",
            serde_json::to_string(&response.error).unwrap_or_default()
        )
    })
}

/// ① 写盘分支：回执与宿主读数都带持久化读数（成功时为 null / None）。
#[test]
fn a_written_save_reports_a_null_durability_warning() {
    let scratch = Scratch::new("written");
    let project_path = scratch.join("proj/song.yeban");
    fs::create_dir_all(project_path.parent().expect("有父目录")).expect("建工程目录");

    let (mut dispatcher, auth) = fresh_dispatcher();
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            project_path.clone(),
            filled_project(),
            false,
            filled_project_assets(),
        )
        .expect("注入夹具工程");

    let saved = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    let data = &saved["data"];
    assert_eq!(data["saved"], true, "force 保存必须写盘: {saved}");
    assert!(
        data["durabilityWarning"].is_null(),
        "刷目录成功时回执的 durabilityWarning 必须是 null: {saved}"
    );

    // 宿主读数（GUI 侧走这条，不解析工具 JSON）。
    let outcome =
        yeban_mcp::domain::host_save_project(dispatcher.domain_mut(), &project_path, true)
            .expect("宿主保存必须成功");
    assert_eq!(
        outcome.durability_warning, None,
        "刷目录成功时宿主读数的 durability_warning 必须是 None: {outcome:?}"
    );
}

/// ② 跳过分支：没写盘 ⇒ 同样带 `"durabilityWarning": null`（不是缺字段）。
#[test]
fn a_skipped_save_reports_a_null_durability_warning() {
    let scratch = Scratch::new("skipped");
    let project_path = scratch.join("proj/song.yeban");
    fs::create_dir_all(project_path.parent().expect("有父目录")).expect("建工程目录");

    let (mut dispatcher, auth) = fresh_dispatcher();
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            project_path,
            filled_project(),
            false,
            filled_project_assets(),
        )
        .expect("注入夹具工程");

    let first = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    assert_eq!(first["data"]["saved"], true, "force 保存必须写盘: {first}");

    let second = call_tool(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    let data = &second["data"];
    assert_eq!(data["skipped"], true, "第二次保存必须跳过: {second}");
    assert!(
        data["durabilityWarning"].is_null(),
        "跳过分支的 durabilityWarning 也必须是 null（没写盘，没有警告）: {second}"
    );
}

/// T-FIX-1150：有未合并提案时，保存两条分支都要给 pending 读数；渲染必须
/// 响亮说明只含主分支；主分支无可闻内容时 nextStep 指向具体 proposal 的 merge。
#[test]
fn save_and_render_surface_pending_proposals() {
    let scratch = Scratch::new("pending");
    let project_path = scratch.join("proj/pending.yeban");
    fs::create_dir_all(project_path.parent().expect("有父目录")).expect("建工程目录");
    let (mut dispatcher, auth) = fresh_dispatcher();

    let opened = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": project_path.display().to_string(),
            "create": true,
            "title": "pending receipts",
            "seed": {
                "trackCount": 1,
                "clipName": "Empty",
                "notes": [],
            },
        }),
    );
    assert_eq!(opened["data"]["created"], true, "{opened}");

    let proposed = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Verse",
            "stylePreset": "pop",
            "materialSource": "theory",
            "bars": 2,
            "autoMerge": false,
        }),
    );
    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("提案 id")
        .to_owned();
    assert_eq!(
        proposed["data"]["projectUnchanged"], true,
        "提案不得先改主分支: {proposed}"
    );

    let saved = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    let saved_data = &saved["data"];
    assert_eq!(saved_data["saved"], true, "保存必须成功: {saved}");
    assert_eq!(saved_data["pendingProposals"]["count"], 1, "{saved}");
    assert_eq!(
        saved_data["pendingProposals"]["proposalIds"][0], proposal_id,
        "{saved}"
    );
    assert_eq!(
        saved_data["pendingProposals"]["mainBranchContentChangedBySave"], false,
        "保存不得声称提案内容进了主分支: {saved}"
    );

    let skipped = call_tool(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_eq!(
        skipped["data"]["skipped"], true,
        "第二次保存应跳过: {skipped}"
    );
    assert_eq!(
        skipped["data"]["pendingProposals"]["count"], 1,
        "跳过分支也必须带 pending 读数: {skipped}"
    );

    let render_path = scratch.join("pending-master.wav");
    let rendered = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": render_path.display().to_string(),
        }),
    );
    let render_data = &rendered["data"];
    assert_eq!(
        render_data["pendingProposals"]["count"], 1,
        "渲染回执必须带 pending 读数: {rendered}"
    );
    assert_eq!(
        render_data["pendingProposals"]["mainBranchContent"]["notes"], 0,
        "主分支没有排程音符: {rendered}"
    );
    assert_eq!(
        render_data["pendingProposals"]["mainBranchContent"]["audioClips"], 0,
        "主分支没有排程音频片段: {rendered}"
    );
    let warnings = render_data["warnings"].as_array().expect("warnings 是数组");
    let pending_warning = warnings
        .iter()
        .find(|warning| warning["kind"] == "pendingProposals")
        .expect("必须带 pendingProposals 警告");
    assert_eq!(pending_warning["blocking"], true, "{pending_warning}");
    assert_eq!(
        pending_warning["proposalIds"][0], proposal_id,
        "{pending_warning}"
    );
    assert_eq!(
        render_data["nextStep"]["tool"], "yeban_merge_proposal",
        "nextStep 必须指向真实合并工具: {rendered}"
    );
    assert_eq!(
        render_data["nextStep"]["arguments"]["proposalId"], proposal_id,
        "nextStep 必须点名具体提案: {rendered}"
    );

    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id}),
    );
    assert_eq!(merged["data"]["merged"], true, "提案必须合并: {merged}");
    let render_path_after = scratch.join("pending-master-after.wav");
    let after = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": render_path_after.display().to_string(),
        }),
    );
    assert_eq!(after["data"]["pendingProposals"], Value::Null, "{after}");
    assert!(
        after["data"]["warnings"]
            .as_array()
            .is_none_or(|warnings| !warnings.iter().any(|w| w["kind"] == "pendingProposals")),
        "合并后不得再报 pendingProposals: {after}"
    );
}
