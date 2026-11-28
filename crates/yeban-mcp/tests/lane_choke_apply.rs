//! T-FIX-661：带 SFZ 独占组的预制套到带 `lane_chains` 的轨时，套用期
//! 必须给出确定结果 —— 冲突不可调和时拒绝且工程不变；同组键已收进同一
//! 条链（或轨无逐件链）时既有路径回归绿。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 42/56 落不同 lane 链 ⇒ apply_preset 被拒、点名 off_by 与键、工程逐位不变 | `split_choke_group_is_rejected_and_project_unchanged` |
//! | ② | 同组键收进同一条链 ⇒ 只在套用期合并、apply 成功（choke 语义保留） | `choke_keys_in_one_chain_still_apply` |
//! | ③ | 无 `lane_chains` 的轨套同一预制 ⇒ 既有成功路径回归绿 | `track_without_lane_chains_still_applies` |
//!
//! 红对照（非空洞判据）在 `domain::preset::tests` 与 `yeban-render` 的
//! `choke_split_across_two_lane_chains_fails_at_render_source`：前者证明
//! 纯文本 `parse_text` 漏掉 include 里的独占组，后者证明渲染期守卫仍在。

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, LaneChainDef, YebanProjectV1};

const DRUM_PRESET: &str = "sys:karoryfer-big-rusty-drums:drums-punchy-room";

fn dispatcher_with_project(project: YebanProjectV1) -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            std::env::temp_dir().join(format!(
                "yeban-mcp-lane-choke-{}-{}",
                std::process::id(),
                EntityId::new().to_canonical_string()
            )),
            project,
            false,
        )
        .expect("注入规范工程");
    dispatcher
}

/// 走真实 `tools/call` 管线，不预设成败。
fn call_any(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{name}` 不得产出 JSON-RPC 层错误: {outcome:?}"
    );
    outcome.response.expect("响应").result.expect("result")
}

fn apply_preset(dispatcher: &mut Dispatcher, track: &str) -> Value {
    call_any(
        dispatcher,
        "yeban_apply_preset",
        json!({
            "trackId": track,
            "presetId": DRUM_PRESET,
            "categories": ["instrument"],
            "autoMerge": true,
        }),
    )
}

fn chain(keys: Vec<u8>, name: &str) -> LaneChainDef {
    LaneChainDef {
        keys,
        name: name.to_owned(),
        devices: Vec::new(),
        pan: None,
        gain_db: None,
    }
}

/// `filled_project()` 的 Bass 轨挂上给定逐件链，回 canonical track id。
fn project_with_chains(chains: Vec<LaneChainDef>) -> (YebanProjectV1, String) {
    let mut project = filled_project();
    let track = project
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .map(|track| track.id)
        .expect("filled_project 必须有 Bass 轨");
    project.tracks.get_mut(&track).expect("Bass").lane_chains = chains;
    project.validate().expect("逐件链夹具必须合法");
    (project, track.to_canonical_string())
}

/// ① 42（hats 链）与 56（splash 链）分属两条链 ⇒ 套用期就拒绝，工程逐位不变。
#[test]
fn split_choke_group_is_rejected_and_project_unchanged() {
    let (project, track) =
        project_with_chains(vec![chain(vec![42], "hats"), chain(vec![56], "splash")]);
    let mut dispatcher = dispatcher_with_project(project);
    let before = dispatcher.domain().active_project().expect("工程").clone();

    let result = apply_preset(&mut dispatcher, &track);
    assert_eq!(
        result["status"], "error",
        "跨链独占组必须在套用期被拒: {result}"
    );
    assert_eq!(
        result["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{result}"
    );
    let data = &result["error"]["data"];
    assert_eq!(data["reason"], "laneChokeConflict", "{result}");
    assert_eq!(data["presetId"], DRUM_PRESET, "{result}");
    assert_eq!(data["trackId"], track, "{result}");
    let detail = data["detail"].as_str().expect("detail 字符串");
    assert!(detail.contains("off_by=10"), "必须点名独占组号: {detail}");
    assert!(
        detail.contains("触发键 42") && detail.contains("受害键"),
        "必须点名触发键与受害键: {detail}"
    );
    assert!(
        data["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("lane_chains")),
        "必须给出补救办法: {result}"
    );
    let after = dispatcher.domain().active_project().expect("工程");
    assert_eq!(&before, after, "被拒时工程状态必须逐位不变");
}

/// ② 同一独占组的 42/56 收进一条链 ⇒ `adopt` 合并后不再冲突，套用成功。
#[test]
fn choke_keys_in_one_chain_still_apply() {
    let (project, track) = project_with_chains(vec![chain(vec![42, 56], "hats")]);
    let mut dispatcher = dispatcher_with_project(project);
    let result = apply_preset(&mut dispatcher, &track);
    assert_eq!(
        result["status"], "success",
        "同组键已并入一条链 ⇒ 套用期不得误拒: {result}"
    );
}

/// ③ 回归：无逐件链的轨套同一预制仍走既有成功路径（缺样本只告警）。
#[test]
fn track_without_lane_chains_still_applies() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let track = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .map(|track| track.id.to_canonical_string())
        .expect("Bass");
    let result = apply_preset(&mut dispatcher, &track);
    assert_eq!(
        result["status"], "success",
        "无 lane_chains 的轨必须走既有成功路径: {result}"
    );
}
