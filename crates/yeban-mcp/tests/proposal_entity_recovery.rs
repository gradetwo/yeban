//! ⭐ T-FIX-1737（ISS-MX1TWK7J-C7C667）判据：提案未合并时对提案内实体操作
//! 报 `ENTITY_NOT_FOUND`，恢复信封必须指向 `yeban_merge_proposal` 并列出 proposalId；
//! `edit_notes` 提案回执的 `willCreate.tracks` 必须回填提案内轨身份。
//!
//! 复现：addTrack ×3（不给 autoMerge）⇒ pendingMerge:true ⇒ 对其中一条轨 insertDevice
//! ⇒ ENTITY_NOT_FOUND（轨只活在 `ai/proposal-*` 分支）。按旧 nextStep「先读当前工程」
//! 重试必失败；新 nextStep 直接可合并，合并后重试成功。

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            std::path::PathBuf::from("/tmp/yeban-t1737.yeban"),
            yeban_model::samples::filled_project(),
            false,
        )
        .expect("注入规范工程");
    (dispatcher, authorization)
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t1737",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    assert!(
        response.error.is_none(),
        "{name} 不该有 JSON-RPC 层错误: {:?}",
        response.error
    );
    response.result.expect("必须有 result")
}

fn device(device_id: EntityId) -> Value {
    json!({
        "deviceId": device_id.to_canonical_string(),
        "name": "EQ",
        "kind": "InternalEffect",
        "bypassed": false,
        "latencySamples": 0,
        "params": [{"name": "eq_low_gain", "value": 6.0, "unit": "dB"}],
    })
}

#[test]
fn proposal_entity_not_found_next_step_merges_then_retry_succeeds() {
    let (mut dispatcher, auth) = dispatcher();
    let ids = [EntityId::new(), EntityId::new(), EntityId::new()];
    let ops: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            json!({
                "kind": "addTrack",
                "trackId": id.to_canonical_string(),
                "name": format!("T1737-{i}"),
                "trackKind": "Midi",
            })
        })
        .collect();

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"ops": ops}),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(created["data"]["pendingMerge"], true, "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    // 判据 ②：willCreate.tracks 回填提案内三条新轨身份，opKinds 反映真实操作种类。
    let tracks = created["data"]["willCreate"]["tracks"]
        .as_array()
        .expect("willCreate.tracks 必须存在");
    assert_eq!(
        tracks.len(),
        3,
        "三条 addTrack 必须在 willCreate.tracks: {created}"
    );
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(
            tracks[i]["id"].as_str(),
            Some(id.to_canonical_string().as_str()),
            "第 {i} 条轨身份必须回填"
        );
        assert_eq!(
            tracks[i]["name"].as_str(),
            Some(format!("T1737-{i}").as_str())
        );
    }
    let kinds = created["data"]["willCreate"]["opKinds"]
        .as_array()
        .expect("opKinds");
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| kind.as_str() == Some("AddTrack"))
            .count(),
        3,
        "opKinds 必须如实反映三条 AddTrack: {kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .find(|kind| kind.as_str() == Some("Batch"))
            .is_none(),
        "opKinds 不许只剩 Batch 包装: {kinds:?}"
    );

    // 对提案内轨插设备 ⇒ ENTITY_NOT_FOUND（轨不在当前工程）。
    let device_id = EntityId::new();
    let arguments = json!({
        "ops": [{
            "kind": "insertDevice",
            "trackId": ids[0].to_canonical_string(),
            "device": device(device_id),
        }],
    });
    let failure = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        arguments.clone(),
    );
    assert_eq!(failure["status"], "error", "{failure}");
    assert_eq!(
        failure["error"]["code"], "ENTITY_NOT_FOUND",
        "提案内轨应报 ENTITY_NOT_FOUND: {failure}"
    );
    let next = &failure["error"]["data"]["nextStep"];
    assert_eq!(
        next["tool"].as_str(),
        Some("yeban_merge_proposal"),
        "nextStep 必须直接指向合并工具: {next}"
    );
    assert_eq!(
        next["arguments"]["proposalId"].as_str(),
        Some(proposal_id.as_str()),
        "nextStep 必须带 proposalId: {next}"
    );
    assert!(
        next["action"]
            .as_str()
            .is_some_and(|action| action.contains("proposalId")),
        "action 必须点名 proposalId: {next}"
    );
    let listed = next["proposalIds"].as_array().expect("proposalIds 清单");
    assert!(
        listed
            .iter()
            .any(|entry| entry["proposalId"].as_str() == Some(proposal_id.as_str())),
        "proposalIds 必须列出该提案: {next}"
    );

    // 照 nextStep 一次恢复：合并提案（commitMessage 可缺省）⇒ 重试 insertDevice 成功。
    let merged = call(
        &mut dispatcher,
        &auth,
        next["tool"].as_str().expect("tool"),
        next["arguments"].clone(),
    );
    assert_eq!(
        merged["status"], "success",
        "按 nextStep 合并必须成功: {merged}"
    );
    let retried = call(&mut dispatcher, &auth, "yeban_edit_notes", arguments);
    assert_eq!(
        retried["status"], "success",
        "合并后重试必须成功: {retried}"
    );
}
