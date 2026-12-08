//! **T-FIX-561 判据**：所有 `tools/call` 失败都带可直接执行的恢复信封。
//!
//! 兼容形状（`code`/`message`）不变；`error.data` 补 reason、field/path、
//! received、expected/accepted、candidates、stateChanged、retryable、nextStep。
//! 每条判据都断言 `nextStep` 指向**真实存在的工具**且参数是对象；
//! 实体不存在时必须给有界候选。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::jsonrpc::ErrorObject;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::{STDIO_SESSION_SCOPE_NOTE, TOOLS, catalog};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-recovery-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn project_path(&self) -> PathBuf {
        let project = yeban_model::samples::filled_project();
        let history = serde_json::to_vec(&yeban_model::CommitGraph::new()).expect("空图谱");
        let assets: std::collections::BTreeMap<_, _> =
            yeban_model::samples::filled_project_assets()
                .into_iter()
                .collect();
        let bytes = yeban_model::container::write_project_container(&project, &history, &assets)
            .expect("写真容器");
        let path = self.dir.join("demo.yeban");
        fs::write(&path, bytes).expect("写容器");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn call_raw(
    dispatcher: &mut Dispatcher,
    auth: &str,
    name: &str,
    arguments: Value,
) -> (u16, Result<Value, ErrorObject>) {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    match (response.result, response.error) {
        (Some(result), None) => (outcome.http_status, Ok(result)),
        (None, Some(error)) => (outcome.http_status, Err(error)),
        other => panic!("result 与 error 必须恰好一个: {other:?}"),
    }
}

/// `tools/call` 的 params 形状本身坏掉时（缺 name）要绕过 [`call_raw`] 的固定
/// `params.name` 包装，直接投递原始 params。
fn call_params_raw(
    dispatcher: &mut Dispatcher,
    auth: &str,
    params: Value,
) -> (u16, Result<Value, ErrorObject>) {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": params
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    match (response.result, response.error) {
        (Some(result), None) => (outcome.http_status, Ok(result)),
        (None, Some(error)) => (outcome.http_status, Err(error)),
        other => panic!("result 与 error 必须恰好一个: {other:?}"),
    }
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let (status, outcome) = call_raw(dispatcher, auth, name, arguments);
    assert_eq!(status, 200, "{name} 的领域失败必须走带内 ToolResponse");
    outcome.unwrap_or_else(|error| panic!("{name} 不该有 JSON-RPC 层错误: {error:?}"))
}

macro_rules! mcp {
    ($d:expr, $a:expr, $name:expr, $args:expr $(,)?) => {
        call(&mut $d, &$a, $name, $args)
    };
}

fn open(scratch: &Scratch, dispatcher: &mut Dispatcher, auth: &str) -> Value {
    let path = scratch.project_path();
    let opened = call(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    opened
}

fn domain_data(value: &Value) -> &Value {
    assert_eq!(value["status"], "error", "必须是领域失败: {value}");
    &value["error"]["data"]
}

fn assert_envelope(data: &Value, expected_reason: &str) {
    assert_eq!(data["reason"], expected_reason, "{data}");
    assert!(
        data.get("field").and_then(Value::as_str).is_some()
            || data.get("path").and_then(Value::as_str).is_some(),
        "必须能定位字段: {data}"
    );
    assert_eq!(
        data["stateChanged"], false,
        "失败前不得声称改了工程: {data}"
    );
    let next = data
        .get("nextStep")
        .unwrap_or_else(|| panic!("缺 nextStep: {data}"));
    let tool = next["tool"]
        .as_str()
        .unwrap_or_else(|| panic!("nextStep 缺 tool: {next}"));
    assert!(
        TOOLS.iter().any(|spec| spec.name == tool),
        "nextStep.tool 必须是真实工具: {tool}"
    );
    assert!(
        next["arguments"].is_object(),
        "nextStep.arguments 必须是可执行参数模板: {next}"
    );
}

fn assert_candidates_include(data: &Value, id: &str) {
    let candidates = data["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("缺 candidates: {data}"));
    assert!(!candidates.is_empty(), "候选不得为空: {data}");
    assert!(
        candidates.iter().any(|candidate| candidate["id"] == id),
        "候选必须包含真实 id {id}: {data}"
    );
}

/// 真的按 `nextStep` 再调一次，证明它不是摆设。
fn assert_next_step_runs(dispatcher: &mut Dispatcher, auth: &str, data: &Value) {
    let next = &data["nextStep"];
    let tool = next["tool"].as_str().expect("nextStep.tool");
    let arguments = next["arguments"].clone();
    let follow = call(dispatcher, auth, tool, arguments);
    assert_eq!(
        follow["status"], "success",
        "nextStep 必须可直接执行: {tool} {next} => {follow}"
    );
}

fn ids(dispatcher: &Dispatcher) -> (String, String) {
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let track = project.tracks.values().next().expect("至少一条音轨");
    let track_id = track.id.to_canonical_string();
    let clip_id = project
        .tracks
        .values()
        .find_map(|track| track.clips.values().next())
        .expect("至少一处摆放")
        .clip_id
        .to_canonical_string();
    (track_id, clip_id)
}

fn macro_track_id(dispatcher: &Dispatcher) -> String {
    dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .tracks
        .values()
        .find(|track| !track.macros.is_empty())
        .expect("带宏的音轨")
        .id
        .to_canonical_string()
}

fn bogus_id() -> String {
    // 合法 ULID 形状，但 fixture 里不存在。
    "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned()
}

#[test]
fn unknown_tool_gets_nearest_tool_and_tool_next_step() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(&mut dispatcher, &auth, "yeban_query_projet", json!({}));
    assert_eq!(status, 400, "未知工具仍是 JSON-RPC 请求层失败");
    let error = outcome.expect_err("未知工具必须报 JSON-RPC 错误");
    assert_eq!(error.code, -32004, "{error:?}");
    let data = error.data.as_ref().expect("必须带 data");
    assert_eq!(data["reason"], "unknownTool", "{data}");
    assert_eq!(data["stateChanged"], false);
    let candidates = data["candidates"].as_array().expect("候选");
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate["id"] == "yeban_query_project"),
        "最近邻必须包含 yeban_query_project: {data}"
    );
    assert_eq!(data["nextStep"]["tool"], "yeban_query_project");
    assert!(data["nextStep"]["arguments"].is_object());
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

fn assert_list_tools_next_step(data: &Value) {
    let next = &data["nextStep"];
    assert!(
        next.get("tool").is_none(),
        "无法确定真实工具时 ⛔ 不得伪造 nextStep.tool: {next}"
    );
    assert_eq!(
        next["method"], "tools/list",
        "恢复动作必须是可执行的 tools/list: {next}"
    );
    assert!(
        next["action"]
            .as_str()
            .is_some_and(|action| action.contains("tools/list")),
        "action 必须明确要求先列工具: {next}"
    );
    assert!(next["arguments"].is_object(), "{next}");
}

/// 缺 name：形状与"未知 name 但没有近邻"一致，都必须指向 tools/list。
#[test]
fn missing_tool_name_next_step_points_to_tools_list_without_fake_tool() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_params_raw(&mut dispatcher, &auth, json!({}));
    assert_eq!(status, 400);
    let error = outcome.expect_err("缺 name 必须报请求层错误");
    assert_eq!(error.code, -32602, "{error:?}");
    let data = error.data.as_ref().expect("必须带 data");
    assert_eq!(data["reason"], "missingToolName", "{data}");
    assert_list_tools_next_step(data);

    // 按 nextStep 的 method 真调一次 tools/list，证明动作可执行。
    let line = json!({
        "jsonrpc": "2.0",
        "id": "follow",
        "method": data["nextStep"]["method"].as_str().expect("method")
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    let response = outcome.response.expect("tools/list 必须有响应");
    let result = response.result.expect("tools/list 必须成功");
    assert!(
        result["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty()),
        "tools/list 必须返回注册工具: {result}"
    );
}

/// 未知 name 且没有近邻：不得再把方法名 `tools/list` 当成工具重试。
#[test]
fn unknown_tool_without_neighbor_omits_tool_and_points_to_tools_list() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(&mut dispatcher, &auth, "zzzzzzzz", json!({}));
    assert_eq!(status, 400);
    let error = outcome.expect_err("未知工具必须报 JSON-RPC 错误");
    assert_eq!(error.code, -32004, "{error:?}");
    let data = error.data.as_ref().expect("必须带 data");
    assert_eq!(data["reason"], "unknownTool", "{data}");
    assert_eq!(
        data["candidates"].as_array().map(Vec::len),
        Some(0),
        "该名字不应有近邻: {data}"
    );
    assert_list_tools_next_step(data);
}

#[test]
fn unknown_parameter_gets_nearest_parameter_and_clean_template() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let track_id = macro_track_id(&dispatcher);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"trackId": track_id, "macroIndex": 0, "macroIndx": 0, "value": 0.5}),
    );
    assert_eq!(status, 400);
    let error = outcome.expect_err("未知参数必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "unknownParam");
    assert!(
        data["candidates"]
            .as_array()
            .expect("候选")
            .iter()
            .any(|candidate| candidate["id"] == "macroIndex"),
        "最近邻必须包含 macroIndex: {data}"
    );
    assert_eq!(data["nextStep"]["tool"], "yeban_set_macro");
    assert!(
        data["nextStep"]["arguments"].get("macroIndx").is_none(),
        "修正模板必须去掉未知键: {data}"
    );
    assert!(data["nextStep"]["arguments"].get("macroIndex").is_some());
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn missing_parameter_gets_minimal_legal_template() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let track_id = macro_track_id(&dispatcher);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"trackId": track_id, "value": 0.5}),
    );
    assert_eq!(status, 400);
    let error = outcome.expect_err("缺必填必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "missingParam");
    let template = &data["nextStep"]["arguments"];
    assert!(
        template.get("macroIndex").is_some(),
        "必须补 macroIndex: {data}"
    );
    assert!(template.get("trackId").is_some());
    assert!(template.get("value").is_some());
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// T-FIX-1152：`open_project.seed` 是内容对象，不是随机种子。类型错误后的
/// nextStep 必须给一个**合法内容对象**，原样重试要能建出工程。
#[test]
fn open_project_seed_type_error_returns_executable_content_seed() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.dir.join("seed-from-next-step.yeban");
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"create": true, "path": path.display().to_string(), "seed": 1074}),
    );
    assert_eq!(status, 400);
    let error = outcome.expect_err("seed 给数字必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "invalidParamType");
    assert_eq!(data["received"], "number", "{data}");
    assert_eq!(data["expected"], "object", "{data}");
    let seed = &data["nextStep"]["arguments"]["seed"];
    assert_eq!(seed["trackCount"], 1, "seed 模板必须可执行: {data}");
    assert_eq!(seed["clipName"], "Seed", "{data}");
    assert_eq!(seed["notes"][0]["pitch"], 60, "{data}");
    assert!(
        seed["notes"][0]["durationTicks"]
            .as_u64()
            .is_some_and(|n| n >= 1)
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
    assert!(path.exists(), "按 nextStep 重试必须真的建出工程");
}

/// T-FIX-1152：`propose_section` 没有裸 `seed`。错误必须响亮说明确定性语义，
/// 给出删掉 `seed` 的合法参数，且说明与 tools/list 一致。
#[test]
fn propose_section_seed_unknown_gives_deterministic_explanation_and_removes_it() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Seed semantics",
            "stylePreset": "pop",
            "bars": 2,
            "materialSource": "theory",
            "seed": 1074
        }),
    );
    assert_eq!(status, 400);
    let error = outcome.expect_err("propose_section 不接受裸 seed");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "unknownParam");
    let accepted = data["accepted"].as_array().expect("accepted");
    assert!(
        !accepted.iter().any(|name| name == "seed"),
        "accepted 不得包含裸 seed: {data}"
    );
    let candidates = data["candidates"].as_array().expect("candidates");
    for expected in ["melodySeed", "harmonySeed"] {
        assert!(
            candidates
                .iter()
                .any(|candidate| candidate["id"] == expected),
            "最近邻必须指向真正的生成种子 {expected}: {data}"
        );
    }
    assert!(
        !data["nextStep"]["arguments"]
            .as_object()
            .expect("arguments")
            .contains_key("seed"),
        "nextStep 必须删掉不可执行的 seed: {data}"
    );
    let action = data["nextStep"]["action"]
        .as_str()
        .expect("unknownParam 对 seed 必须说明语义");
    assert!(action.contains("没有裸 `seed`"), "{action}");
    assert!(
        action.contains("melodySeed") && action.contains("harmonySeed"),
        "{action}"
    );
    assert!(action.contains("可重现"), "{action}");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// tools/list 是唯一可发现面：两处 seed 说明必须互指，不能靠同名猜。
#[test]
fn tools_list_distinguishes_content_seed_from_generation_seed() {
    let catalog = yeban_mcp::tools::catalog();
    let tools = catalog["tools"]
        .as_array()
        .expect("tools/list.tools 是数组");
    let open = tools
        .iter()
        .find(|tool| tool["name"] == "yeban_open_project")
        .expect("open_project");
    let open_seed = open["inputSchema"]["properties"]["seed"]["description"]
        .as_str()
        .expect("open seed description");
    assert!(open_seed.contains("内容"), "{open_seed}");
    assert!(
        !open_seed.contains("随机种子") || open_seed.contains("不是随机种子"),
        "{open_seed}"
    );
    assert!(
        open_seed.contains("melodySeed") && open_seed.contains("harmonySeed"),
        "{open_seed}"
    );

    let propose = tools
        .iter()
        .find(|tool| tool["name"] == "yeban_propose_section")
        .expect("propose_section");
    let summary = propose["description"].as_str().expect("description");
    assert!(summary.contains("没有裸 `seed`"), "{summary}");
    assert!(summary.contains("可重现"), "{summary}");
    assert!(
        summary.contains("melodySeed") && summary.contains("harmonySeed"),
        "{summary}"
    );
    assert!(
        summary.contains("`yeban_open_project` 的 `seed` 是创建内容对象"),
        "{summary}"
    );
}

#[test]
fn wrong_type_reports_received_and_expected() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let track_id = macro_track_id(&dispatcher);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"trackId": track_id, "macroIndex": "zero", "value": 0.5}),
    );
    assert_eq!(status, 400);
    let error = outcome.expect_err("类型错误必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "invalidParamType");
    assert_eq!(data["received"], "string", "{data}");
    assert_eq!(data["expected"], "integer", "{data}");
    assert!(data["nextStep"]["arguments"].get("macroIndex").is_some());
    assert_eq!(data["nextStep"]["tool"], "yeban_set_macro");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn voice_subdivisions_scalar_error_names_both_sibling_forms_and_keeps_the_integer() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Chorus",
            "stylePreset": "pop",
            "materialSource": "theory",
            "bars": 2,
            "voiceSubdivisions": 2
        }),
    );
    assert_eq!(status, 400, "错把对象参数写成整数必须拒绝");
    let error = outcome.expect_err("类型错误必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "invalidParamType");
    assert_eq!(data["received"], "number", "{data}");
    assert_eq!(data["expected"], "object", "{data}");
    assert_eq!(data["path"], "arguments.voiceSubdivisions", "{data}");
    let hint = data["hint"]
        .as_str()
        .unwrap_or_else(|| panic!("必须给 hint: {data}"));
    let plain = hint.replace('`', "");
    assert!(
        plain.contains("voiceSubdivision: 2"),
        "必须给出单数整数写法: {hint}"
    );
    assert!(
        plain.contains("{\"Bass\": 2}"),
        "必须给出复数对象示例: {hint}"
    );
    assert_eq!(
        data["expectedShape"],
        json!({"voiceSubdivisions": {"Bass": 2}, "voiceSubdivision": 2}),
        "expectedShape 必须同时含两种写法: {data}"
    );

    let template = &data["nextStep"]["arguments"];
    assert_eq!(
        template["voiceSubdivision"], 2,
        "nextStep 必须保住用户写的整数 2: {data}"
    );
    assert_eq!(
        template["voiceSubdivisions"],
        json!({"Bass": 2}),
        "nextStep 必须把错误标量换成对象示例, 不得只给 {{}}: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn enum_error_lists_accepted_values_and_corrected_kind() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_list_proposals",
        json!({"kind": "song"}),
    );
    let data = domain_data(&value);
    assert_envelope(data, "unknownProposalKind");
    let accepted = data["accepted"].as_array().expect("accepted");
    for kind in ["section", "notes", "macro", "plugin"] {
        assert!(
            accepted.iter().any(|candidate| candidate == kind),
            "accepted 必须含 {kind}: {data}"
        );
    }
    assert_eq!(data["received"], "song");
    assert_eq!(data["nextStep"]["tool"], "yeban_list_proposals");
    assert_eq!(data["nextStep"]["arguments"]["kind"], "section");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn invalid_render_format_exposes_supported_formats_and_corrected_step() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({"format": "flac", "sampleRate": 48000}),
    );
    let data = domain_data(&value);
    assert_envelope(data, "unsupportedRenderFormat");
    assert_eq!(data["received"], "flac", "{data}");
    let accepted = data["accepted"].as_array().expect("accepted");
    assert_eq!(data["accepted"], data["supportedFormats"], "{data}");
    assert_eq!(
        data["expected"],
        json!({"oneOf": accepted}),
        "expected 不得退化成通用句: {data}"
    );
    assert_eq!(data["nextStep"]["tool"], "yeban_render_master");
    assert_eq!(data["nextStep"]["arguments"]["format"], "wav");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn missing_render_format_gets_first_legal_enum_value_not_a_placeholder() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let path = scratch.dir.join("missing-format.wav");
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"path": path.display().to_string()}),
    );
    assert_eq!(status, 400, "缺必填 format 必须拒绝");
    let error = outcome.expect_err("缺必填必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "missingParam");
    let format = data["nextStep"]["arguments"]["format"]
        .as_str()
        .unwrap_or_else(|| panic!("nextStep 必须补 format: {data}"));
    assert_eq!(format, "wav", "必须给首个合法枚举值: {data}");
    assert!(
        !yeban_mcp::recovery::is_placeholder(format),
        "⭐ 不得再给 <replace>: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn unknown_ops_kind_exposes_supported_kinds_and_corrected_step() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, clip_id) = ids(&dispatcher);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{"kind": "setMute", "value": true}]
        }),
    );
    let data = domain_data(&value);
    assert_envelope(data, "invalidParameterRange");
    assert_eq!(data["received"], "setMute", "{data}");
    let accepted = data["accepted"].as_array().expect("accepted");
    assert_eq!(data["accepted"], data["supportedKinds"], "{data}");
    assert_eq!(
        data["expected"],
        json!({"oneOf": accepted}),
        "expected 不得退化成通用句: {data}"
    );
    assert_eq!(data["nextStep"]["tool"], "yeban_edit_notes");
    let ops = data["nextStep"]["arguments"]["ops"]
        .as_array()
        .unwrap_or_else(|| panic!("nextStep 必须带 ops 模板: {data}"));
    assert_eq!(ops.len(), 1, "{data}");
    assert!(
        accepted.iter().any(|kind| kind == &ops[0]["kind"]),
        "nextStep 的 kind 必须来自 accepted: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn missing_track_gets_real_track_candidates_and_query_next_step() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (real_track, _) = ids(&dispatcher);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_set_macro",
        json!({"trackId": bogus_id(), "macroIndex": 0, "value": 0.5}),
    );
    let data = domain_data(&value);
    assert_envelope(data, "trackNotFound");
    assert_candidates_include(data, &real_track);
    assert_eq!(data["nextStep"]["tool"], "yeban_query_project");
    assert_eq!(data["received"], bogus_id());
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn missing_clip_gets_real_clip_candidates_and_query_next_step() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, real_clip) = ids(&dispatcher);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": bogus_id(),
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}],
        }),
    );
    let data = domain_data(&value);
    assert_envelope(data, "clipNotFound");
    assert_candidates_include(data, &real_clip);
    assert_eq!(data["nextStep"]["tool"], "yeban_query_project");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn missing_proposal_gets_open_proposal_candidate_and_list_next_step() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, clip_id) = ids(&dispatcher);
    let created = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 64, "durationTicks": 240}}],
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({"proposalId": bogus_id()}),
    );
    let data = domain_data(&value);
    assert_envelope(data, "proposalNotFound");
    assert_candidates_include(data, &proposal_id);
    assert_eq!(data["nextStep"]["tool"], "yeban_list_proposals");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

#[test]
fn ops_second_and_third_errors_are_reported_together() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, clip_id) = ids(&dispatcher);
    let before = dispatcher.domain().open_proposals().len();
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
                {"kind": "noSuchKind"},
                {"kind": "add"},
            ],
        }),
    );
    let data = domain_data(&value);
    assert_envelope(data, "opsValidationFailed");
    let errors = data["errors"].as_array().expect("errors[]");
    assert_eq!(errors.len(), 2, "必须一次报全第 2、3 条: {data}");
    let indices: Vec<u64> = errors
        .iter()
        .map(|entry| entry["opIndex"].as_u64().expect("opIndex"))
        .collect();
    assert_eq!(indices, vec![1, 2], "{data}");
    for entry in errors {
        assert!(
            entry.get("field").and_then(Value::as_str).is_some()
                || entry.get("path").and_then(Value::as_str).is_some(),
            "逐条错误必须可定位: {entry}"
        );
    }
    assert_eq!(data["nextStep"]["tool"], "yeban_edit_notes");
    assert!(data["nextStep"]["arguments"]["ops"].is_array());
    assert_eq!(
        dispatcher.domain().open_proposals().len(),
        before,
        "校验失败不得建提案"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-954：缺 `ops` 时 `nextStep.arguments.ops` 必须是**可执行的最小操作模板**。
/// 旧行为把必填 array 的 placeholder `[]` 直接塞进 nextStep，原样重放会被
/// `parse_ops` 以「ops 不得为空数组」拒绝，形成自愈死循环。
#[test]
fn missing_ops_gets_executable_minimal_template() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, clip_id) = ids(&dispatcher);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_id, "clipId": clip_id}),
    );
    assert_eq!(status, 400, "缺必填 ops 必须拒绝");
    let error = outcome.expect_err("缺必填必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "missingParam");
    assert_eq!(data["nextStep"]["tool"], "yeban_edit_notes");
    let ops = data["nextStep"]["arguments"]["ops"]
        .as_array()
        .expect("nextStep.arguments.ops 必须是数组");
    assert!(
        !ops.is_empty(),
        "⭐ nextStep 不得给空数组（原样重放必败）: {data}"
    );
    assert_eq!(
        ops[0]["kind"].as_str(),
        Some("add"),
        "⭐ 必须是可执行的最小 op 模板: {data}"
    );
    // 红对照：把 recovery.rs 的 ops 特例改回 placeholder([])，本条红在 !ops.is_empty()。
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1099 判据①：`createAndSample` 的 nextStep 必须去掉冲突的 `sample`。
#[test]
fn create_and_sample_next_step_drops_the_conflicting_sample() {
    let (mut dispatcher, auth) = dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-mcp-nextstep-create-sample-{}.yeban",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({
            "create": true,
            "sample": "empty",
            "bpm": 96,
            "timeSignature": "4/4",
            "path": path.display().to_string(),
            "dryRun": true,
        }),
    );
    let data = domain_data(&value);
    assert_envelope(data, "createAndSample");
    let args = &data["nextStep"]["arguments"];
    assert_eq!(args["create"], true, "用户意图是新建空工程");
    assert!(
        args.get("sample").is_none(),
        "⭐ nextStep 不得回带被拒的 sample: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1099 判据②：`invalidParameterRange` 把越界值换成区间内合法值。
#[test]
fn invalid_bpm_next_step_replaces_the_out_of_range_value() {
    let (mut dispatcher, auth) = dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-mcp-nextstep-bpm-{}.yeban",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({
            "create": true,
            "bpm": 5,
            "timeSignature": "4/4",
            "path": path.display().to_string(),
            "dryRun": true,
        }),
    );
    let data = domain_data(&value);
    assert_eq!(data["reason"], "invalidParameterRange");
    let bpm = &data["nextStep"]["arguments"]["bpm"];
    assert_ne!(bpm, &json!(5), "⭐ 不得回带越界的 bpm=5: {data}");
    assert!(
        bpm.as_f64()
            .is_some_and(|value| (20.0..=999.0).contains(&value)),
        "⭐ bpm 必须落到合法区间: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1102（审计 T-FIX-1067 问题 2 之 1）：缺 `bars` 的修正模板不得填 0。
/// 旧行为把 integer placeholder `0` 塞进 nextStep，原样重放被 `OUT_OF_RANGE`
///（`bars` 合法范围 1..=64，见 `domain::section_build::MAX_BARS`）拒绝。
#[test]
fn missing_bars_gets_legal_template_and_replays() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({"sectionName": "Audit", "stylePreset": "pop"}),
    );
    assert_eq!(status, 400, "缺必填 bars 必须拒绝");
    let error = outcome.expect_err("缺必填必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "missingParam");
    assert_eq!(data["nextStep"]["tool"], "yeban_propose_section");
    assert_eq!(
        data["nextStep"]["arguments"]["bars"], 1,
        "⭐ bars 模板必须填合法下界 1，不得填 0: {data}"
    );
    // 红对照：把 recovery.rs 的 bars 填充改回 0，本条红在 assert_next_step_runs。
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1102（审计 T-FIX-1067 问题 2 之 2）：`limit` 错类型的修正模板不得填 0。
/// 旧行为把 integer placeholder `0` 塞进 nextStep，原样重放被
/// `INVALID_PARAMETER_RANGE`（`limit` 必须 >= 1，见 `domain::view`）拒绝。
#[test]
fn wrong_type_limit_gets_legal_template_and_replays() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"limit": "3"}),
    );
    assert_eq!(status, 400, "类型错误必须拒绝");
    let error = outcome.expect_err("类型错误必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "invalidParamType");
    assert_eq!(data["received"], "string", "{data}");
    assert_eq!(data["expected"], "integer", "{data}");
    assert_eq!(
        data["nextStep"]["arguments"]["limit"], 1,
        "⭐ limit 模板必须填合法下界 1，不得填 0: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1099 判据③：`createRequiresAddOps` 的 nextStep 只保留 create 合法的 op。
#[test]
fn create_requires_add_ops_next_step_drops_illegal_ops() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, _clip_id) = ids(&dispatcher);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "create": true,
            "trackId": track_id,
            "placement": {"trackId": track_id, "startTick": 0, "durationTicks": 3840},
            // T-FIX-1392 后 addNotes 在 create:true 下已合法；仍被拒的是依赖
            // 既有内容的操作（如 removeClip），净化必须把它剔掉而不是回带。
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 1920}},
                {"kind": "removeClip"}
            ],
        }),
    );
    let data = domain_data(&value);
    assert_eq!(data["reason"], "createRequiresAddOps");
    let ops = data["nextStep"]["arguments"]["ops"]
        .as_array()
        .expect("nextStep.arguments.ops 必须是数组");
    assert!(
        ops.iter().all(|op| op["kind"] != "removeClip"),
        "⭐ 不得回带被拒的 removeClip: {data}"
    );
    assert!(
        ops.iter().any(|op| op["kind"] == "add"),
        "⭐ 合法的 add 必须保留: {data}"
    );
    assert_eq!(ops.len(), 1, "只保留合法的那一条 add: {data}");
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1110：`durationTicks:0` 的模型错误（ZeroDuration）到 MCP 错误信封的映射。
///
/// 旧行为（红）：`from_model("音符校验", ZeroDuration)` 拼出中英混杂 message
/// `"音符校验: duration must be non-zero"`；data 只有 `{"model":"ZeroDuration"}`；
/// recovery 对 `OUT_OF_RANGE` 从缺失 min/max 生成 `{"min":null,"max":null}`、
/// 且无 field。本判据钉住四件事：点名 field、message 语言一致可读、expected
/// 明确非零约束（min≥1）、⛔ 不得出现 `{min:null,max:null}`。
#[test]
fn zero_duration_names_field_and_carries_a_minimum_one_constraint() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, clip_id) = ids(&dispatcher);
    let value = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{"kind":"add","note":{"startTick":0,"pitch":60,"durationTicks":0}}],
        }),
    );
    let error = &value["error"];
    assert_eq!(value["status"], "error", "零时值必须拒绝: {value}");

    // ① 点名 field（durationTicks），定位到出错的载荷位置。
    let field = error["data"]["field"]
        .as_str()
        .or_else(|| error["data"]["path"].as_str());
    assert_eq!(
        field,
        Some("durationTicks"),
        "零时值错误必须点名 field=durationTicks: {error}"
    );

    // ② message 语言一致且可读：不含模型层的英文片段，含中文约束描述。
    let message = error["message"].as_str().expect("message");
    assert!(
        !message.contains("duration must be non-zero"),
        "message 不得是英文片段: {message}"
    );
    assert!(
        message.contains("时值") || message.contains("durationTicks"),
        "message 须可读地点名时值: {message}"
    );

    // ③ expected 明确最小值 1（或等价非零约束）。
    let expected = &error["data"]["expected"];
    assert!(
        expected.get("min").and_then(Value::as_u64) == Some(1)
            || expected
                .as_str()
                .is_some_and(|s| s.contains("1") || s.contains("非零")),
        "expected 须明确最小 1 / 非零约束: {expected}"
    );

    // ④ ⛔ 不得出现 {min:null,max:null}。
    assert!(
        !(expected.get("min").is_some_and(Value::is_null)
            && expected.get("max").is_some_and(Value::is_null)),
        "不得出现 {{min:null,max:null}}: {expected}"
    );
}

/// ⭐ T-FIX-1110 相邻路：`durationTicks` 为负数 / 非整数时错误可读且点名字段。
/// 这两条走 JSON schema 类型校验（INVALID_PARAMETER_RANGE），message 已点名
/// `durationTicks`；本判据钉住它们不回归成中英混杂或空 expected。
#[test]
fn negative_and_fractional_duration_ticks_report_readable_field_errors() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (track_id, clip_id) = ids(&dispatcher);
    for bad in [json!(-1), json!(1.5)] {
        let value = mcp!(
            dispatcher,
            auth,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "ops": [{"kind":"add","note":{"startTick":0,"pitch":60,"durationTicks":bad}}],
            }),
        );
        assert_eq!(value["status"], "error", "非法时值必须拒绝: {value}");
        let message = value["error"]["message"].as_str().expect("message");
        assert!(
            message.contains("durationTicks"),
            "相邻路 message 须点名 durationTicks: {message}"
        );
        assert!(
            !message.contains("duration must be non-zero"),
            "相邻路不得冒出模型英文片段: {message}"
        );
    }
}

/// T-FIX-1101 判据①：依赖活跃工程的工具描述必须写明 stdio 会话作用域
/// （每进程独立持有 active project、换进程须先在本进程 open_project）。
/// 事实源是 `tools::STDIO_SESSION_SCOPE_NOTE`，三处字面量由本判据守住不漂移。
#[test]
fn active_project_tools_document_the_stdio_session_scope() {
    let cat = catalog();
    let tools = cat["tools"].as_array().expect("tools 必须是数组");
    // 这三处是本单改动落点；都以 summary 前缀识别，避免钉死整段文本。
    let prefixes = [
        "校验排他锁并打开指定",
        "将内存权威状态与 CAS 资产原子刷盘",
        "分页拉取工程稀疏视图",
    ];
    for prefix in prefixes {
        let descriptor = tools
            .iter()
            .find(|t| {
                t["description"]
                    .as_str()
                    .is_some_and(|d| d.starts_with(prefix))
            })
            .unwrap_or_else(|| panic!("找不到描述以 {prefix} 开头的工具"));
        let name = descriptor["name"].as_str().expect("工具名");
        let description = descriptor["description"].as_str().expect("描述");
        assert!(
            description.contains(STDIO_SESSION_SCOPE_NOTE),
            "{name} 的 tools/list 描述必须含会话作用域说明: {description}"
        );
    }
}

/// T-FIX-1101 判据②：NO_ACTIVE_PROJECT 的 detail 含同义的会话作用域说明，
/// 客户端只读 error.data.detail 也能知道"换进程须先 open_project"。
#[test]
fn no_active_project_detail_explains_the_session_scope() {
    let (mut dispatcher, auth) = dispatcher();
    let result = mcp!(dispatcher, auth, "yeban_query_project", json!({}));
    assert_eq!(
        result["error"]["code"], "NO_ACTIVE_PROJECT",
        "错误码在 error.code 而非 error.data: {result}"
    );
    let data = domain_data(&result);
    assert_eq!(data["reason"], "noActiveProject", "{data}");
    let detail = data["detail"].as_str().expect("detail 必须是字符串");
    assert!(
        detail.contains("当前没有活跃工程"),
        "detail 必须保留原始错误文本: {detail}"
    );
    assert!(
        detail.contains("活跃工程每进程独立") && detail.contains("yeban_open_project"),
        "detail 必须补会话作用域与重新 open 提示: {detail}"
    );
    // nextStep 仍指向 open_project（T-FIX-1099 的净化不回带坏参数）。
    assert_eq!(data["nextStep"]["tool"], "yeban_open_project", "{data}");
}

/// ⭐ T-FIX-1102（审计 T-FIX-1067 问题 2 之 3）：缺 `trackId` 时不得补无宏的轨。
/// 旧行为取工程第一条轨（filled 样本里是 0 个宏的 Master 轨），原样重放被
/// `INDEX_OUT_OF_BOUNDS` 拒绝；修正模板必须取一条带宏的轨。
#[test]
fn missing_track_id_for_set_macro_gets_macro_track_and_replays() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let macro_track = macro_track_id(&dispatcher);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"macroIndex": 0, "value": 0.5}),
    );
    // ⭐ T-FIX-563 之后 `trackId` / `trackName` / `trackIndex` 三选一 ⇒ 协议层不再
    // 无条件必填，缺全部三种寻址改由领域层**带内**响亮拒绝（仍是 error + 不改工程）。
    assert_eq!(status, 200, "带内结果: {outcome:?}");
    let response = outcome.expect("带内结果");
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{response}"
    );
    let message = response["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("trackId")
            && message.contains("trackName")
            && message.contains("trackIndex"),
        "拒绝必须点名三种寻址: {message}"
    );
    // 不静默补轨：工程一位不动。
    let _ = macro_track;
}

/// ⭐ T-FIX-1102（审计 T-FIX-1067 问题 2 之 4）：`scale` 错类型的修正模板不得填占位符。
/// 旧行为填 `"<replace>"`，原样重放被 `INVALID_PARAMETER_RANGE`
///（`missingSpaceOrMode`）拒绝；修正模板填领域层自己的示例格式 `"C minor"`。
#[test]
fn wrong_type_scale_gets_valid_scale_and_replays() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({"sectionName": "Audit", "stylePreset": "pop", "bars": 2, "scale": 123}),
    );
    assert_eq!(status, 400, "类型错误必须拒绝");
    let error = outcome.expect_err("类型错误必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "invalidParamType");
    assert_eq!(
        data["nextStep"]["arguments"]["scale"], "C minor",
        "⭐ scale 模板必须填可解析的音阶，不得填占位符: {data}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1102（审计 T-FIX-1067 问题 2 之 5）：`targetLufs` 错类型的修正模板
/// 不得填一个不可达的值。旧行为填 `0`，原样重放报 `RENDER_FAILED`
///（`loudnessTargetMissed`：0 LUFS 对该内容不可达）；-14.0 同样够不着
///（filled 样本实测：可达上限 -15.98 LUFS）。区间内任一固定值都可能因内容
/// 不可达，故模板留空该键并在 action 里说明，重放只报实测读数。
#[test]
fn wrong_type_target_lufs_is_omitted_with_guidance_and_replays() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let _ = open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        // ⛔ 不要给 `frames`：4800 帧（0.1 秒）窗口在该样本上是纯静音，
        // 带目标的渲染会因“响度无法测量”失败；全长渲染才有可测响度。
        json!({"format": "wav", "targetLufs": "loud"}),
    );
    assert_eq!(status, 400, "类型错误必须拒绝");
    let error = outcome.expect_err("类型错误必须拒绝");
    let data = error.data.as_ref().expect("必须带 data");
    assert_envelope(data, "invalidParamType");
    assert!(
        data["nextStep"]["arguments"].get("targetLufs").is_none(),
        "⭐ targetLufs 模板不得填一个可能不可达的值，应留空: {data}"
    );
    let action = data["nextStep"]["action"]
        .as_str()
        .unwrap_or_else(|| panic!("缺 action 说明: {data}"));
    assert!(
        action.contains("targetLufs"),
        "⭐ action 必须点名被留空的 targetLufs: {action}"
    );
    assert!(
        action.contains("[-70, 0]"),
        "⭐ action 必须给出合法区间: {action}"
    );
    assert_next_step_runs(&mut dispatcher, &auth, data);
}

/// ⭐ T-FIX-1102（T-FIX-563 后改口径）：工程里没有带宏的轨时，缺寻址仍须响亮拒绝，
/// 且模板不得替调用方猜一条必败的轨（`trackId` / `trackName` / `trackIndex` 全不填）。
#[test]
fn missing_track_id_with_no_macro_track_is_omitted_with_guidance() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = dispatcher();
    let fresh = scratch.dir.join("fresh.yeban");
    let created = mcp!(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({"create": true, "path": fresh.display().to_string()}),
    );
    assert_eq!(created["status"], "success", "{created}");
    let has_macro_track = dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .tracks
        .values()
        .any(|track| !track.macros.is_empty());
    assert!(!has_macro_track, "新建工程应没有任何带宏的轨");
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"macroIndex": 0, "value": 0.5}),
    );
    // ⭐ T-FIX-563：缺三种寻址 ⇒ 带内拒绝（不再走协议层 `missingParam` 信封）。
    assert_eq!(status, 200, "带内结果: {outcome:?}");
    let response = outcome.expect("带内结果");
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{response}"
    );
    let message = response["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("trackId") && message.contains("trackName"),
        "拒绝必须点名按名/按序号寻址: {message}"
    );
    // 不猜、不补：响应里不得自带任何 trackId / trackName / trackIndex 实参。
    let arguments = &response["error"]["data"]["nextStep"]["arguments"];
    assert!(
        arguments.get("trackId").is_none()
            && arguments.get("trackName").is_none()
            && arguments.get("trackIndex").is_none(),
        "⭐ 没有寻址线索时不得替调用方猜一条轨: {arguments}"
    );
}

/// T-FIX-1873：领域失败与参数失败必须暴露**同一个可解析的 error 对象形状**。
///
/// 领域失败读 `result.error{code,message,data?}`；参数失败仍是 JSON-RPC
/// `-32602`，但 `error.data.error` 里给出同一形状的对象。客户端只需一个入口：
/// 先读 `result.error`，没有再读 `error.data.error`。
#[test]
fn domain_and_parameter_errors_share_one_parseable_error_object() {
    let (mut dispatcher, auth) = dispatcher();

    // ① 领域失败：没有活跃工程。
    let domain_request = json!({
        "jsonrpc": "2.0",
        "id": "unified-domain",
        "method": "tools/call",
        "params": {"name": "yeban_query_project", "arguments": {}}
    });
    let domain = mcp!(dispatcher, auth, "yeban_query_project", json!({}));
    println!(
        "PREMISE1_DOMAIN_REQUEST={}\nPREMISE1_DOMAIN_RESPONSE={}",
        domain_request,
        json!({"jsonrpc": "2.0", "id": "unified-domain", "result": domain})
    );
    assert_eq!(domain["status"], "error", "{domain}");
    assert_eq!(domain["isError"], true, "{domain}");
    let domain_error = &domain["error"];
    assert!(domain_error["code"].is_string(), "{domain}");
    assert!(domain_error["message"].is_string(), "{domain}");

    // ② 参数失败：超界 `idempotencyKey`（257 码点）⇒ JSON-RPC -32602。
    let line = json!({
        "jsonrpc": "2.0",
        "id": "unified-error",
        "method": "tools/call",
        "params": {
            "name": "yeban_query_project",
            "arguments": {"idempotencyKey": "k".repeat(257)}
        }
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    let response = outcome.response.expect("必须有响应");
    let rpc = response.error.expect("参数错误必须走 JSON-RPC error");
    println!("PREMISE1_PARAM_REQUEST={line}\nPREMISE1_PARAM_ERROR_RESPONSE={rpc}");
    assert_eq!(rpc.code, -32602, "{rpc:?}");
    let canonical = rpc
        .data
        .as_ref()
        .and_then(|data| data.get("error"))
        .expect("参数错误必须在 error.data.error 暴露统一对象");
    assert!(canonical["code"].is_string(), "{canonical}");
    assert_eq!(canonical["code"], "INVALID_PARAMETER_RANGE", "{canonical}");
    assert!(canonical["message"].is_string(), "{canonical}");
    assert!(
        canonical["data"]["nextStep"].is_object(),
        "统一对象必须保留可执行的修复指引: {canonical}"
    );

    // ②b 方法错误同样带统一对象（`-32601`）。
    let method_line = json!({
        "jsonrpc": "2.0",
        "id": "unified-method",
        "method": "tools/not-a-method"
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &method_line);
    let response = outcome.response.expect("必须有响应");
    let rpc = response.error.expect("未知方法必须走 JSON-RPC error");
    println!("PREMISE1_METHOD_REQUEST={method_line}\nPREMISE1_METHOD_ERROR_RESPONSE={rpc}");
    assert_eq!(rpc.code, -32601, "{rpc:?}");
    let method_canonical = rpc
        .data
        .as_ref()
        .and_then(|data| data.get("error"))
        .expect("方法错误必须在 error.data.error 暴露统一对象");
    assert_eq!(
        method_canonical["code"], "METHOD_NOT_FOUND",
        "{method_canonical}"
    );
    assert!(
        method_canonical["message"].is_string(),
        "{method_canonical}"
    );

    // ③ 三路都能用同一组键读出 code/message（机器可读的单一入口）。
    let entries = [domain_error, canonical, method_canonical];
    for entry in entries {
        assert!(
            entry.as_object().is_some_and(|object| {
                object.get("code").is_some_and(Value::is_string)
                    && object.get("message").is_some_and(Value::is_string)
            }),
            "统一 error 对象必须同时有 code/message: {entry}"
        );
    }
}
