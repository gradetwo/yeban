//! **#176 的判据**：`#174` 验收里剩下的两个高价值坑 ——
//! **② 提案不可发现/不可恢复**（新增 `yeban_list_proposals`）与
//! **⑥ 21 个工具全无 `outputSchema`**（主力工具各声明一份并被真实响应反校；
//! 广播面 = `output_schema::COVERED_TOOLS` 那一份清单，现含十四工具 ——
//! [#176 五工具] ＋ 提案类 `propose_section` / `edit_notes` / `set_macro` ＋
//! `reject_proposal` / `redo` / `edit_automation` ＋ T-FIX-1873 的
//! `open_project` / `save_project` / `close_project` / `query_project`）。
//!
//! ## 这个文件量什么、单位是什么
//!
//! | 判据 | 对象 | 单位 |
//! | :--- | :--- | :--- |
//! | [`list_proposals_is_discoverable_and_the_counts_move_with_it`] | `tools/list` 里的工具数 / `TOOL_COUNT` / 样本 `registry.count` / 契约 enum | **工具个数**（45） |
//! | [`a_pending_proposal_is_listed_and_disappears_after_merge`] | `yeban_list_proposals` 的 `openCount` | **提案条数**（1 → 0） |
//! | [`the_empty_state_is_an_empty_array_plus_one_sentence`] | 空态响应 | 1 个空数组 + 1 句逐字 `note` |
//! | [`ten_broadcast_tools_publish_an_output_schema_their_real_responses_satisfy`] | 前十个广播工具的真实 `data`（四个首屏工具另见下一条） | **10 份 schema**（`yeban_render_master` 两份互斥形状各跑 `validate`，其余九份跑 `validate_complete`） |
//! | [`the_validator_can_go_red_and_the_schema_is_not_idealised`] | 校验器 | 5 种注入（少 required / 错类型 / 声明字段缺席 / 违 `const` / 违 `enum`）各 1 条 |
//! | [`the_58_published_spellings_are_still_all_there`] | `insertDevice.device.params.items` | **拼写个数**（113） |
//!
//! 复跑读数：`cargo test -p yeban-mcp --test props_176 -- --nocapture`

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr as _;

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::{output_schema, payload, samples, tools};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MidiNote, RoutingEdge, RoutingKind,
    SampleRate, TrackKind, TrackV3, YebanProjectV1,
};

/// 注入规范样本工程的分发器（与 `tests/trap_175.rs` 同一形状）。
fn dispatcher() -> (Dispatcher, String, YebanProjectV1) {
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let project = yeban_model::samples::filled_project();
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-props-176.yeban"),
            project.clone(),
            false,
        )
        .expect("注入规范工程");
    (dispatcher, authorization, project)
}

/// 走 `tools/call` 并返回带内 `ToolResponse`（成功或领域失败）。
fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "props-176",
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

macro_rules! mcp {
    ($d:expr, $a:expr, $name:expr, $args:expr $(,)?) => {
        call(&mut $d, &$a, $name, $args)
    };
}

/// 注入**渲染夹具**工程的分发器（1 秒 / 一个音符）。
fn render_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-props-176-render.yeban"),
            render_project(),
            false,
        )
        .expect("注入渲染夹具工程");
    (dispatcher, authorization)
}

/// 工具签名要求的顶层 `(trackId, clipId)`（一条带摆放的音轨）。
fn track_and_clip(project: &YebanProjectV1) -> (EntityId, EntityId) {
    project
        .tracks
        .values()
        .find_map(|track| {
            track
                .clips
                .values()
                .next()
                .map(|placement| (track.id, placement.clip_id))
        })
        .expect("样本里必须有一条带摆放的音轨")
}

/// 造一个**最小**的提案（`setTempo`：不需要额外材料，只产生一条 `Op`）。
fn make_proposal(dispatcher: &mut Dispatcher, auth: &str, project: &YebanProjectV1) -> Value {
    let (track_id, clip_id) = track_and_clip(project);
    let response = call(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id.to_canonical_string(),
            "clipId": clip_id.to_canonical_string(),
            "ops": [{"kind": "setTempo", "bpm": 121.0}],
        }),
    );
    assert_eq!(response["status"], "success", "{response}");
    assert_eq!(response["data"]["pendingMerge"], true, "{response}");
    response
}

/// 判据 ①：新工具**可发现**，且四处机械读数同步（`tools/list` / `TOOL_COUNT` /
/// 扩展清单 / 样本 registry）。`service-info` 这条通道**不存在** ⇒ 用真实存在的
/// 两个读面（`tools/list` 长度与 `samples::registry_sample().count`）。
#[test]
fn list_proposals_is_discoverable_and_the_counts_move_with_it() {
    let catalog = tools::catalog();
    let descriptors = catalog["tools"].as_array().expect("tools 必须是数组");
    let names: Vec<&str> = descriptors
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    assert!(
        names.contains(&"yeban_list_proposals"),
        "`tools/list` 里必须能找到 yeban_list_proposals: {names:?}"
    );
    let descriptor = descriptors
        .iter()
        .find(|tool| tool["name"] == "yeban_list_proposals")
        .expect("新工具的描述符");
    assert_eq!(
        descriptor["annotations"]["specId"], "MCP-TOOL-EXT-LIST-PROPOSALS",
        "扩展 ID 不得伪装成规范编号（MCP-TOOL-011）"
    );
    assert_eq!(
        descriptor["annotations"]["sideEffecting"], false,
        "只读工具"
    );
    assert_eq!(
        descriptor["annotations"]["requiredScope"], "app:admin",
        "{descriptor}"
    );
    for name in [tools::DRY_RUN_PARAM, tools::IDEMPOTENCY_KEY_PARAM, "kind"] {
        assert!(
            descriptor["inputSchema"]["properties"][name].is_object(),
            "inputSchema 必须声明 `{name}`: {}",
            descriptor["inputSchema"]
        );
    }
    // 不在 `output_schema::COVERED_TOOLS` 广播面里 ⇒ 不广播 outputSchema（⛔ 不拿空对象冒充）。
    assert!(
        descriptor.get("outputSchema").is_none(),
        "list_proposals 不在 outputSchema 清单里: {descriptor}"
    );
    // 描述里必须如实说清持久化口径（T-FIX-43 起未合并提案随工程落盘；
    // 此前这里钉的是"进程重启后这里为空"，那正是 T-FIX-43 修掉的行为）。
    let description = descriptor["description"].as_str().expect("description");
    assert!(
        description.contains("未合并提案随工程容器落盘"),
        "工具描述必须写明未合并提案随工程落盘: {description}"
    );
    assert!(
        description.contains("会恢复它们"),
        "工具描述必须写明重开后恢复未合并提案: {description}"
    );

    let registry = samples::registry_sample();
    println!(
        "### 计数读数\nTOOL_COUNT={} | tools/list={} | DOCUMENTED={} | EXTENSION={} | ExtensionToolArguments.$defs={} | registry.count={} | registry.tools={}",
        tools::TOOL_COUNT,
        descriptors.len(),
        tools::DOCUMENTED_TOOL_COUNT,
        tools::EXTENSION_TOOL_COUNT,
        tools::EXTENSION_NAMES.len(),
        registry["count"],
        registry["tools"].as_array().map_or(0, Vec::len),
    );
    assert_eq!(descriptors.len(), tools::TOOL_COUNT, "tools/list 长度");
    assert_eq!(
        tools::TOOL_COUNT,
        tools::DOCUMENTED_TOOL_COUNT + tools::EXTENSION_TOOL_COUNT
    );
    assert_eq!(
        tools::TOOL_COUNT,
        55,
        "10 个规范工具 + 45 个扩展 = 55（#176 新增 1 条、#290 新增场景启动 1 条、#345 新增 MIDI 导入 1 条、`ADR-0030` 新增分轨导出 1 条、审计 `N13` 新增会话乐器清单 1 条、插件宿主一期新增 `yeban_scan_plugins` 与 `yeban_load_plugin` 2 条、SVS 新增 `synthesize_singing` 与 `svs_job` 2 条、夜半原生预制新增 `yeban_list_presets` / `yeban_apply_preset` / `yeban_save_preset` / `yeban_preset_bypass` 4 条、songmap 新增 `get_song_overview` 1 条、ARA 宿主新增 `yeban_ara_bind` / `yeban_ara_query` / `yeban_ara_render` / `yeban_ara_unbind` 4 条、OTCP 新增 `yeban_correct_pitch` / `yeban_correct_pitch_job` / `yeban_correct_pitch_notes` 3 条、MoveTrack 新增 `yeban_move_track` 1 条、songmap 新增 `compare_song_snapshots` 1 条、自动相位对齐新增 `yeban_auto_align_tracks` 1 条、鼓机一期新增 `yeban_generate_drum_pattern` 1 条、T-FIX-1145 新增 `yeban_export_logic` / `yeban_export_als` 2 条、T-FIX-2004726 新增 `yeban_render_master_start` / `yeban_render_master_status` 2 条、冻结新增 `yeban_freeze_track` / `yeban_unfreeze_track` 2 条、T-FIX-2005996 新增 `yeban_export_musicxml` / `yeban_import_musicxml` 2 条、299b57f9c 新增 `yeban_audition_proposal` 1 条）"
    );
    assert_eq!(
        registry["count"],
        tools::TOOL_COUNT,
        "样本 registry 的 count"
    );
    assert_eq!(
        registry["tools"].as_array().expect("registry.tools").len(),
        tools::TOOL_COUNT
    );
    assert_eq!(
        tools::EXTENSION_NAMES.last().copied(),
        Some("yeban_unfreeze_track"),
        "扩展清单顺序 = 注册顺序（新工具追加在末尾）"
    );

    // 契约 enum 也是 55 个名字，且与注册表逐字相同（顺序一致）。
    let contract: Value = serde_json::from_str(
        &std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("schemas")
                .join("mcp-tools.schema.json"),
        )
        .expect("读契约"),
    )
    .expect("契约是合法 JSON");
    let enum_names: Vec<&str> = contract["definitions"]["ToolCall"]["properties"]["name"]["enum"]
        .as_array()
        .expect("name.enum")
        .iter()
        .map(|name| name.as_str().expect("字符串"))
        .collect();
    println!(
        "### 契约 enum 尾部\n{:?}",
        &enum_names[enum_names.len().saturating_sub(3)..]
    );
    assert_eq!(enum_names.len(), 55, "契约 enum 的工具个数");
    assert_eq!(enum_names, tools::tool_names(), "enum 顺序 = 注册表顺序");
}

/// 判据 ②③：造一个**不 merge** 的提案 ⇒ 列表含它（`proposalId` 逐字）；
/// merge 之后 ⇒ 列表变空。两个读数都打印出来。
#[test]
fn a_pending_proposal_is_listed_and_disappears_after_merge() {
    let (mut dispatcher, auth, project) = dispatcher();

    let before = mcp!(dispatcher, auth, "yeban_list_proposals", json!({}));
    assert_eq!(before["status"], "success", "{before}");
    let before_open = before["data"]["openCount"].as_u64().expect("openCount");
    assert_eq!(before_open, 0, "初始没有提案: {before}");

    let created = make_proposal(&mut dispatcher, &auth, &project);
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    let listed = mcp!(dispatcher, auth, "yeban_list_proposals", json!({}));
    println!(
        "### merge 前\n{}",
        serde_json::to_string_pretty(&listed["data"]).expect("pretty")
    );
    assert_eq!(listed["status"], "success", "{listed}");
    assert_eq!(listed["data"]["openCount"], 1, "{listed}");
    assert_eq!(listed["data"]["totalCount"], 1, "{listed}");
    let proposals = listed["data"]["proposals"]
        .as_array()
        .expect("proposals 必须是数组");
    assert_eq!(proposals.len(), 1, "{listed}");
    let entry = &proposals[0];
    assert_eq!(
        entry["proposalId"], proposal_id,
        "列表里的 proposalId 必须与创建响应**逐字**相同"
    );
    assert_eq!(entry["status"], "open", "{entry}");
    assert_eq!(entry["kind"], "notes", "{entry}");
    assert_eq!(entry["opCount"], 1, "{entry}");
    assert_eq!(entry["opKinds"], json!(["SetTempo"]), "{entry}");
    assert_eq!(entry["index"], 1, "1 起始序号: {entry}");
    // ⭐ §0.6.0i 对账（审计 2026-10-29）：`Proposal.description` 此前**只存不报**
    // （summary/detail 两侧都没有这个键）⇒ 列表条目必须带它，且与创建回执逐字相同。
    assert!(
        entry.get("description").is_some(),
        "列表条目必须带 description: {entry}"
    );
    assert_eq!(
        entry["description"], created["data"]["proposal"]["description"],
        "列表里的 description 必须与创建响应**逐字**相同"
    );
    assert!(
        !entry["description"]
            .as_str()
            .expect("description")
            .is_empty(),
        "{entry}"
    );
    assert!(
        !entry["title"].as_str().expect("title").is_empty(),
        "{entry}"
    );
    assert_eq!(
        entry["branch"],
        format!("ai/proposal-{proposal_id}"),
        "分支名由 proposalId 派生: {entry}"
    );
    for field in ["baseCommit", "headCommit", "createdAt"] {
        assert!(!entry[field].is_null(), "`{field}` 必须有值: {entry}");
    }
    assert_eq!(entry["createdAt"], 1_760_000_000_000u64, "{entry}");

    let merged = mcp!(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "#176 判据"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(merged["data"]["merged"], true, "{merged}");

    let after = mcp!(dispatcher, auth, "yeban_list_proposals", json!({}));
    println!(
        "### merge 后\n{}",
        serde_json::to_string_pretty(&after["data"]).expect("pretty")
    );
    assert_eq!(after["status"], "success", "{after}");
    assert_eq!(
        after["data"]["openCount"], 0,
        "合并之后列表必须变空: {after}"
    );
    assert_eq!(after["data"]["proposals"], json!([]), "{after}");
    assert_eq!(
        after["data"]["totalCount"], 1,
        "记录**不删除**（可追溯），只是不再待合并: {after}"
    );
    println!(
        "### openCount 读数\nmerge 前 = {before_open} → 建提案后 = {} → merge 后 = {}",
        listed["data"]["openCount"], after["data"]["openCount"]
    );
}

/// 判据 ④：空态是**空数组 + 一句逐字说明**（⛔ 不报错）。
#[test]
fn the_empty_state_is_an_empty_array_plus_one_sentence() {
    let (mut dispatcher, auth, _project) = dispatcher();
    let response = mcp!(dispatcher, auth, "yeban_list_proposals", json!({}));
    println!(
        "### 空态（逐字）\n{}",
        serde_json::to_string_pretty(&response).expect("pretty")
    );
    assert_eq!(response["status"], "success", "空列表不是错误: {response}");
    assert_eq!(response["data"]["proposals"], json!([]), "{response}");
    assert_eq!(response["data"]["openCount"], 0, "{response}");
    assert_eq!(response["data"]["totalCount"], 0, "{response}");
    assert_eq!(
        response["data"]["note"], "当前没有未合并的提案。",
        "空态说明必须逐字: {response}"
    );
    assert_eq!(
        response["data"]["mergeTool"], "yeban_merge_proposal",
        "{response}"
    );

    // `kind` 过滤：非法取值响亮失败（⛔ 不静默返回全部）。
    let refused = mcp!(
        dispatcher,
        auth,
        "yeban_list_proposals",
        json!({"kind": "notez"}),
    );
    assert_eq!(refused["status"], "error", "{refused}");
    assert_eq!(
        refused["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{refused}"
    );
    // 合法过滤的空态也有自己的那句话（逐字不同）。
    let filtered = mcp!(
        dispatcher,
        auth,
        "yeban_list_proposals",
        json!({"kind": "section"}),
    );
    assert_eq!(filtered["status"], "success", "{filtered}");
    assert_eq!(
        filtered["data"]["note"], "当前没有未合并的 `section` 类提案。",
        "{filtered}"
    );
}

/// T-FIX-1873：首屏四个核心工具（open/save/close/query）的真实 `tools/call`
/// 响应必须通过各自的 `outputSchema`。这四份响应有分支字段（`alreadyOpen` /
/// `skipped` / sample-only 清理读数），因此用 [`validate`](output_schema::validate)
/// 核型与 `required`，不硬套 `validate_complete`。
#[test]
fn core_project_tools_publish_output_schemas_their_real_responses_satisfy() {
    let scratch = Scratch::new("core-project-output-schema");
    let (mut dispatcher, auth) = render_dispatcher();
    let target = scratch.join("core-tools.yeban");
    let target_text = target.display().to_string();

    // ① save（另存为 ⇒ 真写分支；不是 skipped 分支）
    let save = mcp!(
        dispatcher,
        auth,
        "yeban_save_project",
        json!({"path": target_text, "force": true}),
    );
    assert_eq!(save["status"], "success", "{save}");
    assert_eq!(save["data"]["saved"], true, "{save}");
    // ② close（刚保存过 ⇒ saveFirst:false 不丢弃脏编辑）
    let close = mcp!(
        dispatcher,
        auth,
        "yeban_close_project",
        json!({"saveFirst": false}),
    );
    assert_eq!(close["status"], "success", "{close}");
    // ③ open（普通打开分支）
    let open = mcp!(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({"path": target_text}),
    );
    assert_eq!(open["status"], "success", "{open}");
    // ③b open 的幂等分支（同一工程再次打开 ⇒ `alreadyOpen:true`，短形状）
    let open_again = mcp!(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({"path": target_text}),
    );
    assert_eq!(open_again["status"], "success", "{open_again}");
    assert_eq!(open_again["data"]["alreadyOpen"], true, "{open_again}");
    // ④ query
    let query = mcp!(dispatcher, auth, "yeban_query_project", json!({"limit": 5}),);
    assert_eq!(query["status"], "success", "{query}");
    // ④b save 的跳过落盘分支（内容没变 ⇒ `saved:false, skipped:true`）
    let save_skipped = mcp!(
        dispatcher,
        auth,
        "yeban_save_project",
        json!({"path": target_text}),
    );
    assert_eq!(save_skipped["status"], "success", "{save_skipped}");
    assert_eq!(save_skipped["data"]["skipped"], true, "{save_skipped}");

    let catalog = tools::catalog();
    for (name, response) in [
        ("yeban_save_project", &save),
        ("yeban_save_project", &save_skipped),
        ("yeban_close_project", &close),
        ("yeban_open_project", &open),
        ("yeban_open_project", &open_again),
        ("yeban_query_project", &query),
    ] {
        let schema = catalog["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("`{name}` 必须在 tools/list 里"))["outputSchema"]
            .clone();
        assert_ne!(schema, Value::Null, "`{name}` 必须广播 outputSchema");
        output_schema::validate(&schema, &response["data"]).unwrap_or_else(|violation| {
            panic!(
                "`{name}` 的真实响应违反自己的 outputSchema: {violation}\n{}",
                response["data"]
            )
        });
    }
}

/// 判据 ⑤⑥：广播面（[`COVERED_TOOLS`](output_schema::COVERED_TOOLS)）中前十个提案/渲染/查询引擎工具的
/// `outputSchema` **与真实响应一致** —— 校验器核 `required` ＋ 顶层 `type` ＋
/// 声明的字段名/类型（名单与长度由 `output_schema` 的单元测试钉住，本判据只跑形状）。
///
/// 真实响应全部来自 `tools/call`（不是手写夹具）；每个工具打印一条读数。
/// 提案类三工具（`propose_section` / `edit_notes` / `set_macro`）各跑**两种形状**：
/// 全字段（`autoMerge: true`，供 `validate_complete`）＋ 缺省（供 `validate`，
/// 见判据末尾）。`yeban_render_master` 也跑**两种形状**（逐轨贡献一份、区间一份，
/// 各供 `validate`，见判据末尾）—— 两形状互斥，单份响应恒过不了 `validate_complete`。
#[test]
fn ten_broadcast_tools_publish_an_output_schema_their_real_responses_satisfy() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track_id, clip_id) = track_and_clip(&project);

    // ① `yeban_edit_notes`（提案响应）
    let edit_notes = make_proposal(&mut dispatcher, &auth, &project);
    // ② `yeban_merge_proposal`（正常合并 → 全字段形状）
    let proposal_id = edit_notes["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merge = mcp!(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "#176 outputSchema"}),
    );
    assert_eq!(merge["status"], "success", "{merge}");
    // ③ `yeban_query_engine_state`（点名一条音轨 ⇒ `sends` 也在）
    let engine_state = mcp!(
        dispatcher,
        auth,
        "yeban_query_engine_state",
        json!({"trackId": track_id.to_canonical_string()}),
    );
    assert_eq!(engine_state["status"], "success", "{engine_state}");
    // ④ `yeban_render_master`（真的渲染一份 1 秒母带；独立夹具工程）
    let scratch = Scratch::new("output-schema");
    let (mut render_dispatcher, render_auth) = render_dispatcher();
    let rendered = call(
        &mut render_dispatcher,
        &render_auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48_000,
            "path": scratch.join("master.wav").display().to_string(),
            // ⭐ `ADR-0020`：这份响应要拿去跑 `validate_complete`（"声明的每个字段都必须
            // 出现"），所以打开逐轨贡献 —— 缺省 `false` 时响应里**没有**
            // `contributions` / `contributionsBasis` 两键，那是另一条合法形状。
            "contributions": true,
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    // ④b `yeban_render_master` 的**区间形状**（与 ④ 互斥的第二份成功形状）：
    // 逐轨贡献按全程口径逐轨各渲一次，与"只交付一个区间"没有合成语义 ⇒
    // `contributions` 与 `startTick` / `endTick` 同给会被响亮拒绝
    // （`domain/render.rs` 的区间×贡献互斥），因此没有任何一次响应能同时含
    // `contributions` / `contributionsBasis` 与 `renderRange`。这份响应跑
    // `validate`（见判据末尾的 render_master 两形状段），不跑 `validate_complete`。
    let rendered_range = call(
        &mut render_dispatcher,
        &render_auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48_000,
            "path": scratch.join("master-range.wav").display().to_string(),
            "startTick": 480,
            "endTick": 1440,
        }),
    );
    assert_eq!(rendered_range["status"], "success", "{rendered_range}");
    // ⑤ `yeban_undo`（撤销刚才那次合并）
    let undo = mcp!(dispatcher, auth, "yeban_undo", json!({"steps": 1}));
    assert_eq!(undo["status"], "success", "{undo}");
    // ⑤b `yeban_redo`（把 ⑤ 撤销掉的合并再打回来）—— ⚠ **必须紧跟在 `undo` 之后**：
    // 撤销之后再产生新提交会让 redo 栈失效，顺序放错就是一条**假红**。
    // 它的键集与 `undo` 逐字镜像（拼装点 `domain::apply_redo` 就是照 `apply_undo` 写的），
    // 因此这份响应同时是"两份 schema 同源"的正面对照。
    let redo = mcp!(dispatcher, auth, "yeban_redo", json!({"steps": 1}));
    assert_eq!(redo["status"], "success", "{redo}");
    assert_eq!(redo["data"]["redone"], true, "{redo}");
    assert_eq!(
        redo["data"]["commitModel"], "direct",
        "重做与撤销同属直接提交类: {redo}"
    );
    // ⑥ `yeban_propose_section`（[ADR-0029] `autoMerge: true` ⇒ 全字段形状：
    // 两份形状里出现的 12 个声明键**都在**，才能拿去跑 `validate_complete`；
    // 缺省形状另用 `validate` 反校，见判据末尾）。
    let section_arguments = |auto_merge: bool| {
        let mut arguments = json!({
            "sectionName": "#176 outputSchema",
            "stylePreset": payload::BASELINE_006_STYLE_PRESET,
            "bars": 2,
            "scale": "C minor",
        });
        if auto_merge {
            arguments["autoMerge"] = Value::from(true);
        }
        arguments
    };
    let propose = mcp!(
        dispatcher,
        auth,
        "yeban_propose_section",
        section_arguments(true),
    );
    assert_eq!(propose["status"], "success", "{propose}");
    let propose_default = mcp!(
        dispatcher,
        auth,
        "yeban_propose_section",
        section_arguments(false),
    );
    assert_eq!(propose_default["status"], "success", "{propose_default}");
    // ⑦ `yeban_edit_notes` 的**全字段形状**（[ADR-0029] `autoMerge: true`）——
    // 这份拿去跑 `validate_complete`；上面的缺省形状在判据末尾另用 `validate` 反校。
    let edit_notes_full = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id.to_canonical_string(),
            "clipId": clip_id.to_canonical_string(),
            "ops": [{"kind": "setTempo", "bpm": 123.0}],
            "autoMerge": true,
        }),
    );
    assert_eq!(edit_notes_full["status"], "success", "{edit_notes_full}");
    // ⑧ `yeban_set_macro`（[MCP-TOOL-005] 广播面扩展票）：与 ⑦/⑥ 同一拼装点
    // （`apply_propose`），两种形状同理 —— 全字段在此、缺省在末尾。
    let macro_track_id = project
        .tracks
        .values()
        .find(|track| !track.macros.is_empty())
        .expect("样本里必须有一条带宏的音轨")
        .id
        .to_canonical_string();
    let macro_arguments = |auto_merge: bool| {
        let mut arguments = json!({
            "trackId": macro_track_id.clone(),
            "macroIndex": 0,
            "value": if auto_merge { 0.7 } else { 0.3 },
        });
        if auto_merge {
            arguments["autoMerge"] = Value::from(true);
        }
        arguments
    };
    let set_macro = mcp!(dispatcher, auth, "yeban_set_macro", macro_arguments(true),);
    assert_eq!(set_macro["status"], "success", "{set_macro}");
    let set_macro_default = mcp!(dispatcher, auth, "yeban_set_macro", macro_arguments(false),);
    assert_eq!(
        set_macro_default["status"], "success",
        "{set_macro_default}"
    );

    // ⑨ `yeban_reject_proposal` 的**长形状**（真的拒绝一次）。⚠ 为它单开一份提案：
    // ⑥/⑦/⑧ 那几份的状态后面还要用，拿它们当样品会让判据之间互相踩。
    let rejectable = mcp!(
        dispatcher,
        auth,
        "yeban_propose_section",
        section_arguments(false),
    );
    assert_eq!(rejectable["status"], "success", "{rejectable}");
    let rejectable_id = rejectable["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("提案回执必须有 proposalId")
        .to_owned();
    let reject = mcp!(
        dispatcher,
        auth,
        "yeban_reject_proposal",
        json!({"proposalId": rejectable_id.clone(), "reason": "#176 反校用"}),
    );
    assert_eq!(reject["status"], "success", "{reject}");
    assert_eq!(reject["data"]["archived"], true, "{reject}");
    assert_eq!(
        reject["data"]["commitModel"], "none",
        "拒绝只动提案记录、不产生工程提交（`commit_model_of` 的 Reject 臂）: {reject}"
    );
    // 再拒一次 ⇒ **短形状**（只有 `rejected` / `alreadyRejected` / `proposal` 三共有键）。
    // 这份**必须**过 `validate`、**必须不过** `validate_complete` —— 它就是"两种成功形状"
    // 不是措辞而是形状的证明（与 `merge_proposal` 的幂等短形状同一口径）。
    let reject_again = mcp!(
        dispatcher,
        auth,
        "yeban_reject_proposal",
        json!({"proposalId": rejectable_id, "reason": "#176 反校用"}),
    );
    assert_eq!(reject_again["status"], "success", "{reject_again}");
    assert_eq!(
        reject_again["data"]["alreadyRejected"], true,
        "{reject_again}"
    );

    // ⑩ `yeban_edit_automation` 的**真做**形状（[MCP-TOOL-005] 扩面批）。
    // 给 `point` ⇒ 直接提交（`commitModel: direct`），并由真做路径在 `data()` 之外补插
    // `applied` / `commitCount`（`domain/automation.rs:843-847`）⇒ 这份拿去跑
    // `validate_complete`；只读预览（不给 `point`）另用 `validate` 反校，见判据末尾。
    let automation = mcp!(
        dispatcher,
        auth,
        "yeban_edit_automation",
        json!({
            "trackId": track_id.to_canonical_string(),
            "lane": "TrackVolume",
            "point": {"tick": 0, "value": 0.5, "curve": "Linear"},
        }),
    );
    assert_eq!(automation["status"], "success", "{automation}");
    assert_eq!(automation["data"]["applied"], true, "{automation}");
    let automation_preview = mcp!(
        dispatcher,
        auth,
        "yeban_edit_automation",
        json!({
            "trackId": track_id.to_canonical_string(),
            "lane": "TrackVolume",
        }),
    );
    assert_eq!(
        automation_preview["status"], "success",
        "{automation_preview}"
    );

    // ⑦b `yeban_edit_notes` 的**片段形状**（T-FIX-847）：`create: true` 新建片段 +
    // 加一个音符 + `placement.add` + `autoMerge: true` —— 这份真实响应**带**
    // `clip` / `placement` 两份条件读数。两键**刻意不进** `edit_notes` 的
    // outputSchema 声明：`validate_complete` 要求每个声明字段都出现，而 ⑦ 的
    // 工程级调用（`setTempo`）合法地不带这两键（T-FIX-741 的 tools_e2e 判据钉死
    // 纯音轨调用 `clip` 缺席）——声明它们会让 schema 与合法响应互相矛盾（本判据
    // 在 T-FIX-847 之前正红在这里：`$.clip: schema 声明了这个字段, 但这份真实
    // 响应里没有`）。片段形状与 ⑦ 的全字段形状都必须过 `validate_complete`，
    // 两头一起钉：哪头把两键的出现/缺席形状改坏，都会在本判据里响亮报出来。
    let clip_touching = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id.to_canonical_string(),
            "create": true,
            "clipId": "01J8ZQ00000000000000000099",
            "clipName": "#176 片段形状",
            "ops": [{"kind": "add", "note": {"pitch": 60, "startTick": 0, "durationTicks": 960}}],
            "placement": {"kind": "add", "startTick": 0},
            "autoMerge": true,
        }),
    );
    assert_eq!(clip_touching["status"], "success", "{clip_touching}");
    assert_eq!(
        clip_touching["data"]["clip"]["clipId"], "01J8ZQ00000000000000000099",
        "片段形状必须带 clip 读数且指向新建片段: {clip_touching}"
    );
    assert_eq!(
        clip_touching["data"]["placement"]["clipId"], "01J8ZQ00000000000000000099",
        "片段形状必须带 placement 读数且指向新建片段: {clip_touching}"
    );
    // T-FIX-1051：`create:true` 路径不能把真实新增的音报成空数组。除了下面
    // `validate_complete` 钉“键必现”，这里再钉“值真的是刚加的那个音”。
    let added = clip_touching["data"]["addedNotes"]
        .as_array()
        .unwrap_or_else(|| panic!("片段形状必须带 addedNotes 数组: {clip_touching}"));
    assert_eq!(added.len(), 1, "本次只加了一个音: {clip_touching}");
    assert_eq!(
        added[0]["pitch"], 60,
        "回显的必须是刚加的音: {clip_touching}"
    );
    assert_eq!(
        added[0]["startTick"], 0,
        "回显的必须是刚加的音: {clip_touching}"
    );
    let edit_notes_schema = tools::catalog()["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "yeban_edit_notes")
        .unwrap_or_else(|| panic!("`yeban_edit_notes` 必须在 tools/list 里"))["outputSchema"]
        .clone();
    output_schema::validate_complete(&edit_notes_schema, &clip_touching["data"]).unwrap_or_else(
        |violation| {
            panic!(
                "`yeban_edit_notes` 的片段形状真实响应违反自己的 schema: {violation}\n{}",
                clip_touching["data"]
            )
        },
    );

    // ⚠ `yeban_render_master` 不在此表（它跑两份互斥形状，各供 `validate`，见判据末尾）——
    // 此表只剩九工具，全跑 `validate_complete`。
    let responses: [(&str, &Value, &[&str]); 9] = [
        (
            "yeban_propose_section",
            &propose,
            &[
                "pendingMerge",
                "autoMerged",
                "merge",
                "proposal",
                "willCreate",
            ],
        ),
        (
            "yeban_edit_notes",
            &edit_notes_full,
            &[
                "pendingMerge",
                "autoMerged",
                "merge",
                "proposal",
                "warnings",
            ],
        ),
        (
            "yeban_set_macro",
            &set_macro,
            &[
                "pendingMerge",
                "autoMerged",
                "merge",
                "proposal",
                "willCreate",
            ],
        ),
        (
            "yeban_merge_proposal",
            &merge,
            &["appliedOps", "commit", "proposal"],
        ),
        (
            "yeban_query_engine_state",
            &engine_state,
            &["engine", "session", "stateSources", "track"],
        ),
        (
            "yeban_undo",
            &undo,
            &["before", "after", "undone", "cursorPersisted"],
        ),
        (
            "yeban_redo",
            &redo,
            &[
                "before",
                "after",
                "redone",
                "cursorPersisted",
                "undoneTotal",
            ],
        ),
        (
            "yeban_reject_proposal",
            &reject,
            &[
                "rejected",
                "alreadyRejected",
                "archived",
                "reason",
                "proposal",
            ],
        ),
        (
            "yeban_edit_automation",
            &automation,
            &[
                "applied",
                "readOnly",
                "written",
                "lane",
                "appliedInOfflineRender",
                "origin",
            ],
        ),
    ];
    for (name, response, spot_fields) in responses {
        assert_eq!(response["status"], "success", "{name}: {response}");
        let schema = tools::catalog()["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("`{name}` 必须在 tools/list 里"))["outputSchema"]
            .clone();
        assert!(
            !schema.is_null(),
            "`{name}` 必须在 `tools/list` 里广播 outputSchema"
        );
        let data = &response["data"];
        output_schema::validate_complete(&schema, data).unwrap_or_else(|violation| {
            panic!("`{name}` 的真实响应违反自己的 schema: {violation}\n{data}")
        });
        // 读数：声明的字段个数 / required 个数 / 抽查字段的逐字值。
        let required = schema["required"].as_array().map_or(0, Vec::len);
        println!(
            "### `{name}`\n  declared={} required={} spot={}",
            output_schema::declared_fields(&schema).len(),
            required,
            serde_json::to_string(
                &spot_fields
                    .iter()
                    .map(|field| (
                        (*field).to_owned(),
                        data.get(*field).cloned().unwrap_or(Value::Null)
                    ))
                    .collect::<BTreeMap<_, _>>()
            )
            .expect("spot"),
        );
        for field in spot_fields {
            assert!(
                data.get(*field).is_some(),
                "`{name}` 的响应必须含 `{field}`"
            );
        }
    }

    // `yeban_render_master` 的**两种成功形状**（各跑 `validate`，不跑 `validate_complete`）：
    // 逐轨贡献（④，全程口径）与区间渲染（④b）互斥 —— `contributions` 与
    // `startTick` / `endTick` 同给会被响亮拒绝（`domain/render.rs` 的区间×贡献互斥：
    // 逐轨贡献按全程口径逐轨各渲一次，与"只交付一个区间"没有合成语义），因此没有任何
    // 一次响应能同时含 `contributions` / `contributionsBasis` 与 `renderRange`；
    // 而 `validate_complete` 要求 properties 声明的每个字段都出现（与 `required` 无关），
    // 单份 spot 恒不可能通过。两份形状的字段分别由 `tests/render_master.rs` 的集成测试
    // 覆盖（区间逐字节等同、非法区间拒绝、响度施加于区间）。
    let render_schema = output_schema::for_tool("yeban_render_master").expect("schema");
    for (label, data, present, absent) in [
        (
            "逐轨贡献形状（contributions: true）",
            &rendered["data"],
            [
                "clippedSamples",
                "contributions",
                "contributionsBasis",
                "truePeakDbtp",
                "peak",
                "sha256",
            ]
            .as_slice(),
            ["renderRange"].as_slice(),
        ),
        (
            "区间形状（startTick: 480 / endTick: 1440）",
            &rendered_range["data"],
            [
                "clippedSamples",
                "renderRange",
                "truePeakDbtp",
                "peak",
                "sha256",
            ]
            .as_slice(),
            ["contributions", "contributionsBasis"].as_slice(),
        ),
    ] {
        output_schema::validate(&render_schema, data).unwrap_or_else(|violation| {
            panic!("`yeban_render_master` {label}违反自己的 schema: {violation}\n{data}")
        });
        for field in present {
            assert!(
                data.get(*field).is_some(),
                "`yeban_render_master` {label}必须含 `{field}`"
            );
        }
        for field in absent {
            assert!(
                data.get(*field).is_none(),
                "`yeban_render_master` {label}必须没有 `{field}`（与另一形状互斥）"
            );
        }
        println!("### `yeban_render_master` {label}（validate 通过）");
    }
    assert_eq!(
        rendered_range["data"]["renderRange"]["startTick"], 480,
        "{rendered_range}"
    );
    assert_eq!(
        rendered_range["data"]["renderRange"]["endTick"], 1440,
        "{rendered_range}"
    );

    // ⭐ s30 的非空核对：上面那份 `validate_complete` 对**空数组**是**空绿**的
    // （`items` 只在真有元素时被逐个核对），所以这三处**逐键名册**要能被真实响应跑到，
    // 必须先证明这三个数组在这一轮**各至少有一个元素**。单位 = 元素个数。
    for (label, array) in [
        (
            "yeban_query_engine_state.sends",
            &engine_state["data"]["sends"],
        ),
        ("yeban_render_master.sources", &rendered["data"]["sources"]),
        (
            "yeban_edit_automation.lane.points",
            &automation["data"]["lane"]["points"],
        ),
    ] {
        let elements = array
            .as_array()
            .unwrap_or_else(|| panic!("`{label}` 必须是数组: {array}"));
        assert!(
            !elements.is_empty(),
            "`{label}` 是空数组 ⇒ s30 的 `items` 名册没被真实响应核对过（空绿）"
        );
        println!("### s30 元素数 `{label}` = {}", elements.len());
    }

    // 两个逐字读数（判据 ⑦ 的例子）：提案语义与削波读数。
    println!(
        "### 逐字：edit_notes.pendingMerge = {}\n### 逐字：render_master.clippedSamples = {} / truePeakDbtp = {}",
        edit_notes["data"]["pendingMerge"],
        rendered["data"]["clippedSamples"],
        rendered["data"]["truePeakDbtp"]
    );
    assert_eq!(edit_notes["data"]["pendingMerge"], true);
    assert!(
        rendered["data"]["clippedSamples"].is_number(),
        "削波样本数必须是读数: {rendered}"
    );

    // `alreadyMerged` 的**短形状**也必须满足同一份 schema 的 `required`
    // （这是"两种成功形状"那条口径的可执行证据）。
    let again = mcp!(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "重复合并"}),
    );
    println!(
        "### alreadyMerged 的短形状（逐字）\n{}",
        serde_json::to_string_pretty(&again).expect("pretty")
    );
    assert_eq!(again["status"], "success", "{again}");
    assert_eq!(again["data"]["alreadyMerged"], true, "{again}");
    assert_eq!(again["data"]["appliedOps"], 0, "{again}");
    assert!(
        again["data"].get("commit").is_none(),
        "短形状**没有** commit: {again}"
    );
    let merge_schema = output_schema::for_tool("yeban_merge_proposal").expect("schema");
    output_schema::validate(&merge_schema, &again["data"])
        .expect("短形状必须满足同一份 schema 的 required");

    // 提案类三工具的**缺省形状**（无 `autoMerge`）同样必须满足 `required`，
    // 且声明的 `autoMerged` / `merge` 两键**不存在**（[ADR-0029] D3 的形状分支证据，
    // 与 `tests/auto_merge.rs` 的缺省形状钉同源）。
    for (name, data) in [
        ("yeban_propose_section", &propose_default["data"]),
        ("yeban_edit_notes", &edit_notes["data"]),
        ("yeban_set_macro", &set_macro_default["data"]),
    ] {
        let schema = output_schema::for_tool(name).expect("schema");
        output_schema::validate(&schema, data).unwrap_or_else(|violation| {
            panic!("`{name}` 缺省形状违反自己的 schema: {violation}\n{data}")
        });
        assert_eq!(data["pendingMerge"], true, "{data}");
        assert_eq!(data["mergeTool"], "yeban_merge_proposal", "{data}");
        assert_eq!(data["projectUnchanged"], true, "{data}");
        assert_eq!(data["commitModel"], "proposal", "{data}");
        assert!(
            data.get("autoMerged").is_none() && data.get("merge").is_none(),
            "缺省形状**没有** autoMerged/merge: {data}"
        );
        println!("### `{name}` 缺省形状（validate 通过；autoMerged/merge 缺席）");
    }

    // `yeban_reject_proposal` 的**短形状**（上面第二次拒绝）：`required` 三键都在 ⇒
    // 过 `validate`；但 `apply_reject` 的幂等分支只回三共有键（没有 `archived` /
    // `reason`）⇒ **必须不过** `validate_complete`。这条是"schema 描述两种形状"的
    // 反面证据：声明面比短形状宽，而契约没有把宽声明说成"每次都有"。
    let reject_schema = output_schema::for_tool("yeban_reject_proposal").expect("schema");
    output_schema::validate(&reject_schema, &reject_again["data"]).unwrap_or_else(|violation| {
        panic!(
            "`yeban_reject_proposal` 短形状违反 required: {violation}\n{}",
            reject_again["data"]
        )
    });
    let violation = output_schema::validate_complete(&reject_schema, &reject_again["data"])
        .expect_err("短形状**没有** archived/reason ⇒ validate_complete 必须变红");
    assert_eq!(violation.path, "$.archived", "{violation}");
    println!(
        "### `yeban_reject_proposal` 短形状（validate 通过；validate_complete 红在 {}）",
        violation.path
    );

    // `yeban_edit_automation` 的**只读预览**（不给 `point`）：唯一那条成功出口在 `if`
    // 块**之外**无条件补插 `applied` / `commitCount`（`domain/automation.rs:843-847`）
    // ⇒ 预览也是全字段形状，`validate_complete` **必须过**（若把这两键说成"真做才有"
    // 就是一条假红，故此处按实测口径钉）。与真做的形状差别只在 `written: null`。
    let automation_schema = output_schema::for_tool("yeban_edit_automation").expect("schema");
    output_schema::validate_complete(&automation_schema, &automation_preview["data"])
        .unwrap_or_else(|violation| {
            panic!(
                "`yeban_edit_automation` 预览违反自己的 schema: {violation}\n{}",
                automation_preview["data"]
            )
        });
    assert_eq!(
        automation_preview["data"]["readOnly"], true,
        "{automation_preview}"
    );
    assert_eq!(
        automation_preview["data"]["written"],
        Value::Null,
        "预览不改一位 ⇒ written 是 null: {automation_preview}"
    );
    println!(
        "### `yeban_edit_automation` 预览（validate_complete 通过；written=null, applied={}）",
        automation_preview["data"]["applied"]
    );
}

/// 判据 ⑥ 的反面：校验器**能变红**，且 schema 不是"理想形状" —— 五种注入各一条
/// （少 `required` / 错类型 / 声明字段缺席 / 违 `const` / 违 `enum`）。
///
/// 注入④⑤ 是本批判据的**新增理由**：`const` / `enum` 在过去只是装饰，
/// `edit_notes` 里那句"`autoMerged` 恒为 `true`"的**自相矛盾**因此 CI 看不见
/// （全字段形状里它是 `true`、缺省形状里该键**不存在**）。
#[test]
fn the_validator_can_go_red_and_the_schema_is_not_idealised() {
    let schema = output_schema::for_tool("yeban_undo").expect("schema");
    let good = json!({
        // ⭐ `ADR-0032`：`commitModel` 进了 required ⇒ 手写夹具必须带上它，
        // 且取值与 `undo` 的真实自述一致（`direct`）。
        "commitModel": "direct",
        "undone": true,
        "requestedSteps": 1,
        "steps": 1,
        "undoneTotal": 1,
        "opKinds": [],
        "branch": "main",
        "projectDigest": "digest",
        "cursorPersisted": false,
        "before": {
            "branch": "main", "branchPresent": true, "head": null, "commitCount": 0, "branchCount": 1,
            "undone": 0, "undoable": 0, "canUndo": false, "canRedo": false,
            "historyOps": 0, "historyEstimatedBytes": 0,
            "historyMaxCommits": 1024, "historyPrunedTotal": 0
        },
        "after": {
            "branch": "main", "branchPresent": true, "head": null, "commitCount": 0, "branchCount": 1,
            "undone": 1, "undoable": 1, "canUndo": true, "canRedo": false,
            "historyOps": 1, "historyEstimatedBytes": 0,
            "historyMaxCommits": 1024, "historyPrunedTotal": 0
        }
    });
    output_schema::validate_complete(&schema, &good).expect("合法响应必须通过");

    let mut missing = good.clone();
    missing
        .as_object_mut()
        .expect("对象")
        .remove("cursorPersisted");
    let violation = output_schema::validate(&schema, &missing).expect_err("少 required 必须红");
    println!("### 注入①：少 required\n{violation}");
    assert_eq!(violation.path, "$.cursorPersisted");

    let mut wrong = good.clone();
    wrong["steps"] = Value::from("one");
    let violation = output_schema::validate(&schema, &wrong).expect_err("类型不对必须红");
    println!("### 注入②：类型不对\n{violation}");
    assert_eq!(violation.path, "$.steps");

    // ③ 声明的字段缺席：用**另一种成功形状**的那份 schema（`sends` 只在点名音轨时出现，
    //    因此它**不在** required 里）—— `validate` 放行，`validate_complete` 必须红。
    let engine_schema = output_schema::for_tool("yeban_query_engine_state").expect("schema");
    // ⚠ `session` / `engine` 必须**写全**（照 `domain::engine_state` 的 `session_value` /
    // `engine_value` 现读）：s29 起校验器递归进嵌套对象，`{}` 占位在"只看顶层"时代是安全的，
    // 现在会被嵌套 `required` 直接拒掉（与 `output_schema.rs` 里那份同名夹具同一个理由）。
    let without_sends = json!({
        "commitModel": "none",
        "session": {
            "playheadTicks": 0,
            "isPlaying": false,
            "transportState": "stopped",
            "ticksPerBeat": 960,
            "playheadBar": 0,
            "playheadBarOffsetTicks": 0,
            "taskCount": 0,
            "pluginPids": [],
            "openWindowCount": 0,
            "undoCursor": 0,
            "timecode": "001.01.000",
            "branch": "main",
            "branchPresent": true,
            "historyOps": 0,
            "historyEstimatedBytes": 0,
            "historyMaxCommits": 1024,
            "historyPrunedTotal": 0
        },
        "engine": {
            "sampleRate": 48_000,
            "sampleRateSource": "project.audio_config.sample_rate",
            "bufferFrames": null,
            "bufferSource": "unavailable",
            "mirrorPresent": false,
            "readingsRevision": 0,
            "sceneLaunchesApplied": null,
            "sceneLaunchesAppliedSource": "unavailable"
        },
        "track": null,
        // ⭐ s35：`stateSources` 收成十三键名册 ⇒ 这份夹具跟着写全
        // （十三个值逐字取自 `domain::engine_state::snapshot` 那段 `json!`）。
        "stateSources": {
            "playhead": "yeban_model::SessionRuntimeState",
            "sampleRate": "project.audio_config.sample_rate",
            "bufferFrames": "host injected EngineReadings mirror",
            "devices": "project.tracks[].devices",
            "inserts": "project.tracks[].devices (recognised against crate::effect_params)",
            "sends": "project.routing_graph.edges where kind == SendToAux",
            "undoCursor": "undo_session::UndoState::display().undoable (applied op count; same value as yeban_undo before.undoable) [#177]",
            "timecode": "BarGrid::timecode_at(session.playhead_ticks) — 与顶栏同一口径 (T-FIX-2005299)",
            "branch": "undo_session::UndoDisplay.branch — 无分支时为 null (T-FIX-2005299)",
            "branchPresent": "undo_session::UndoDisplay.branch_present — 图谱里是否真有该分支 (T-FIX-2005299)",
            "readingsRevision": "host injected EngineReadings mirror (monotonic)",
            "sceneLaunchesApplied": "host injected EngineStats::scene_launches_applied (None = this engine generation cannot read it)",
            "historyOps": "yeban_model::CommitGraph::history_stats().ops (T-FIX-2002225)",
            "historyEstimatedBytes": "yeban_model::CommitGraph::history_stats().estimated_bytes, shallow estimate (T-FIX-2002225)",
            "historyMaxCommits": "yeban_model::CommitGraph::history_stats().max_commits, 0 = unbounded (T-FIX-2002225)",
            "historyPrunedTotal": "yeban_model::CommitGraph::history_stats().pruned_total (T-FIX-2002225)"
        }
    });
    output_schema::validate(&engine_schema, &without_sends).expect("sends 不是 required");
    let violation = output_schema::validate_complete(&engine_schema, &without_sends)
        .expect_err("声明了就必须出现");
    println!("### 注入③：声明字段缺席\n{violation}");
    assert_eq!(violation.path, "$.sends");

    // ④ `const` 不符必须红 —— **这条判据的存在本身就是一个真实缺陷换来的**：
    //    `edit_notes` 曾声明 `pendingMerge: {const: true}`，而它 `autoMerge: true` 的真实
    //    响应里该键是 `false`。校验器当时只核 `type` ⇒ 那份 schema **与自己的实现互相
    //    矛盾却全绿**。现在 `const` 被真的核对，同样的矛盾会在 CI 里变红。
    let mut against_const = good.clone();
    against_const["cursorPersisted"] = Value::from(true);
    let violation = output_schema::validate(&schema, &against_const)
        .expect_err("const 不符必须红（声明了恒值就要核到值）");
    println!("### 注入④：const 不符\n{violation}");
    assert_eq!(violation.path, "$.cursorPersisted");

    // ⑤ `enum` 不符必须红 —— `commitModel` 的取值表来自 `domain::COMMIT_MODEL_VALUES`
    //    （唯一一份清单），声明里写的就是它；发一个表外的值必须是"违反自己的 schema"。
    let mut outside_enum = good.clone();
    outside_enum["commitModel"] = Value::from("notACommitModel");
    let violation = output_schema::validate(&schema, &outside_enum).expect_err("enum 不符必须红");
    println!("### 注入⑤：enum 不符\n{violation}");
    assert_eq!(violation.path, "$.commitModel");
}

/// 判据 ⑦：`#156` 的 **84 个拼写**（47 规范 + 37 别名）一个不少（两侧）。
///
/// ⚠ 沿革：`#156` 当时的读数是 **81**（45 规范 + 36 别名）；**round-robin / tape_asym
/// 片**给磁带组加了一条规范拼写 `tape_asym`（别名 `saturation_asym`）⇒ **＋1 规范、
/// ＋1 别名 = 83**；**立体声卷积**给卷积组加一条规范拼写 `conv_ir_stereo`（无别名）⇒ **＋1 规范、＋0 别名 = 84**（读数由本判据现算，⛔ 不是抄来的数字）。
/// ⭐ **`P6` 插入式限制器**新增第九组 `limiter`，5 条规范拼写、**0 别名**
/// （`limiter_threshold_db` / `limiter_ceiling_db` / `limiter_release_ms` /
/// `limiter_lookahead` / `limiter_true_peak`）⇒ **52 规范 + 37 别名 = 89**。
/// ⭐ **夜半原生预制线**：通道条 `#341/#342/#343/#344/#346` 十条（低切 `hpf_hz` /
/// 宽度 `strip_width` / mono-maker `mono_below_hz` / M/S 中频 `ms_mid_*` /
/// 动态 EQ `deq_*`，各 1 别名）⇒ **＋10 规范、＋10 别名 = 109**（62 + 47）。
/// ⭐ **手动相位对齐第一层**：新增 `sampleDelay` 组，2 条规范拼写
/// （`sample_delay_samples` / `sample_delay_invert`，各 1 别名）⇒ **＋2 规范、＋2 别名 = 113**（64 + 49）。
/// ⭐ **C-1**：新增 `clipper` 组，5 条规范拼写、0 别名 ⇒ **118**（69 + 49）。
/// ⭐ **D3/D4 接线**：新增 `transient` 组（2 条）与 `crusher` 组（3 条），均 0 别名 ⇒ **123**（74 + 49）。
/// ⭐ **混响 P1＋D5（2026-11-19 main 上重钉）**：reverb 组新增 `reverb_kind`／`reverb_decay_s`
/// （＋别名 `reverb_decay`）⇒ ＋2 规范、＋1 别名；noise 组新增 5 条规范、0 别名 ⇒ **131**（81 + 50）。
/// ⭐ **P7 wow/flutter（2026-11-19）**：tape 组新增 5 条规范拼写
/// （`tape_wow_rate_hz`／`tape_wow_depth_ms`／`tape_flutter_rate_hz`／
/// `tape_flutter_depth_ms`／`tape_seed`，各 1 别名）⇒ **＋5 规范、＋5 别名 = 141**（86 + 55）。
/// ⭐ **第二中频段（T-FIX-2005119，2026-12-04）**：EQ 组新增 `eq_mid2_gain`／`eq_mid2_freq`／
/// `eq_mid2_q`（各 1 别名 `mid2_gain`／`mid2_freq`／`mid2_q`）⇒ **＋3 规范、＋3 别名 = 147**（89 + 58）。
/// ⛔ 故意不给裸 `threshold_db` 之类别名：它已经被压缩器占着，同名会让"写进设备的是
/// 谁的阈值"变成猜的。
#[test]
fn the_58_published_spellings_are_still_all_there() {
    use yeban_mcp::{effect_params, op_schema};
    let names = effect_params::recognised_names();
    assert_eq!(names.len(), 147, "89 规范 + 58 别名");
    assert_eq!(
        effect_params::EFFECT_GROUPS
            .iter()
            .map(|group| group.params.len())
            .sum::<usize>(),
        89
    );
    let items = op_schema::ops_items();
    let insert = items["oneOf"]
        .as_array()
        .expect("oneOf")
        .iter()
        .find(|branch| branch["title"] == "insertDevice")
        .expect("insertDevice 分支");
    let branches = insert["properties"]["device"]["properties"]["params"]["items"]["oneOf"]
        .as_array()
        .expect("device.params.items.oneOf");
    // 分支 = 效果器参数 89（`EFFECT_GROUPS` 15 组，见 `effect_params.rs`）
    // ＋ 模态乐器参数 13（`op_schema.rs` 的 `modal_param_schema_branches`，
    // 源头是 `yeban_model::builtin_instrument::BUILTIN_MODAL_PARAMS` 13 个名字，
    // 每个分支的 `name.enum` 恰 1 项）⇒ 102；公告拼写 147＋13＝160。
    assert_eq!(branches.len(), 102);
    let published: usize = branches
        .iter()
        .map(|branch| {
            branch["properties"]["name"]["enum"]
                .as_array()
                .expect("name.enum")
                .len()
        })
        .sum();
    assert_eq!(published, 160, "公告面的拼写个数");
    assert!(effect_params::recognise("eq_low_gain").is_some());
    assert!(effect_params::recognise("eq_low_gian").is_none());
    assert_eq!(
        effect_params::similar_spellings("eq_low_gian")
            .first()
            .map(|item| item.canonical),
        Some("eq_low_gain")
    );
    assert_eq!(effect_params::TYPO_MAX_DISTANCE, 2);
    println!(
        "### 拼写读数\nrecognised={} published={published}",
        names.len()
    );
}

// ---------------------------------------------------------------------------
// 渲染夹具（与 `tests/render_master.rs` 同构的最小工程：1 秒 / 一个音符）
// ---------------------------------------------------------------------------

fn id(seed: u32) -> EntityId {
    let text = format!("01J8ZR{:0>16}{seed:04}", 0);
    assert_eq!(text.len(), 26, "ULID 必须 26 字符");
    EntityId::from_str(&text).expect("合法 Crockford Base32 ULID")
}

/// 一个临时目录，`Drop` 时删除（绝不污染仓库）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-props-176-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// "Master + 一条 MIDI 轨 → Master"的工程（判断渲染响应形状只需要它）。
fn render_project() -> YebanProjectV1 {
    let master = id(1);
    let lead = id(2);
    let clip = id(10);
    let placement = id(20);
    let note = id(30);
    let edge = id(40);
    let mut project = YebanProjectV1 {
        id: id(999),
        title: "props-176 render fixture".to_owned(),
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let mut track = TrackV3 {
        id: lead,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: yeban_model::LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(note, MidiNote::new(note, 0, 69, 1_920));
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "Clip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    project.tracks.insert(lead, track);
    project.routing_graph.nodes = vec![lead, master];
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: lead,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
        .validate()
        .unwrap_or_else(|error| panic!("夹具工程必须合法: {error}"));
    project
}
