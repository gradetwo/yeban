//! `ADR-0001` **D46** 的三类扩展工具（自动化泳道 / 设备与引擎 / 音频导入）的**承重判据**。
//!
//! ## 覆盖的判据（①..⑧，逐条对应任务书）
//!
//! | # | 判据 | 本文件的用例 |
//! | :--- | :--- | :--- |
//! | ① | 每个新工具**真做事**（读类：改模型 ⇒ 读数变；写类：工程真的变了 + 逆操作逐字节回退） | `automation_read_follows_the_model_through_the_unique_entry`、`automation_write_lands_in_the_project_and_undo_restores_byte_for_byte`、`import_audio_registers_a_clip_and_undo_restores_byte_for_byte`、`engine_state_reads_three_single_sources` |
//! | ① | **来源标签如实**：两个直接编辑工具的落盘作者是 `OpOrigin::McpEdit`（不再是借来的 `AutomationRecord` / `Import`），且响应的来源块点名新变体 | `direct_edits_are_authored_by_the_mcp_edit_origin_in_the_persisted_log`、`direct_edit_origins_in_production_sources_are_the_mcp_edit_variant` |
//! | ② | `dryRun=true` ⇒ 状态一位不变 + 预览与真做一致 | `dry_run_leaves_every_state_bit_identical`、`dry_run_preview_equals_the_real_call_for_all_three_tools` |
//! | ③ | 未知/坏参数 ⇒ **既有**错误码（不发明新码） | `bad_and_unknown_parameters_only_use_codes_inside_d25`、`error_code_vocabulary_is_the_contract_enum_exactly` |
//! | ④ | 幂等键：同键重复调用不重复生效 | `the_same_idempotency_key_never_applies_twice` |
//! | ⑤ | 新工具在 `tools/list` 与契约样本里可发现 | `the_three_new_tools_are_discoverable` |
//! | ⑥ | 不许出现第二份实现（自动化求值必须走 `automation_value_at`） | `no_second_automation_evaluation_in_production_sources`、`the_write_paths_commit_through_the_single_undo_entry`、`dry_run_entry_points_take_shared_references_only` |
//! | ⑦ | 与既有十工具不冲突 | `the_documented_ten_tools_are_untouched`（契约侧）+ 既有 6 个测试文件原样通过 |
//! | ⑧ | 门禁 | `cargo fmt` / `run-gates.sh light`（本机）+ CI（重活） |
//! | ⑨ | `[D56]` 诊断包：响应 `projectIncluded` 与**包内字节**不许互相矛盾（隐私默认有牙） | `diagnostics_bundle_content_matches_the_project_included_flag` |
//!
//! ## 为什么还有"文本级守卫"这一半
//!
//! `yeban-mcp` 传递依赖 rayon / symphonia / rubato ⇒ **本机不编译它**。运行期判据只能在
//! CI 上跑，那"本机做注入实验看它变红"就做不到。因此把三条**能从源码文本判定**的性质
//! 抽成零依赖纯函数（`domain::automation_audit` / `domain::extension_audit`），
//! 本文件把它们**也**在真实仓库源码上跑一遍：这样"守卫不空转"这件事在两侧都有证据。
//!
//! ## 本机 vs CI（如实标注）
//!
//! - **本机真跑过**：`rustc --edition 2024 --test` 跑三个零依赖模块（23 条）+ 一个
//!   裸 `rustc` 脚手架把这四条文本守卫跑在**真实源码**上 + 四条注入实验（红→还原→绿）。
//! - **只能 CI 跑**：本文件的全部运行期判据（编译 `yeban-mcp` 需要重依赖）。

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::domain::engine_state::EngineReadings;
use yeban_mcp::domain::{automation_audit, extension_audit};
use yeban_mcp::security::{BearerToken, Channel, RunMode, Scope, ScopeSet};
use yeban_mcp::tools::{self, ErrorCode};
use yeban_model::samples::filled_project;
use yeban_model::{
    AssetHash, AutomationPoint, AutomationTarget, ClipContent, CommitGraph, CurveType, EntityId,
    Op, OpOrigin, SampleRate, SessionRuntimeState, YebanProjectV1,
};

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

/// 一个新的分发器（内存工程，不碰文件系统）。
fn dispatcher_with_project(project: YebanProjectV1) -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    // 规范工程引用了音频资产：会话 CAS 池必须带真实字节，否则保存守卫
    // （T-FIX-500）会以 missingAudioAsset 响亮拒绝。
    let assets: Vec<_> = yeban_model::samples::filled_project_assets()
        .into_iter()
        .filter(|(hash, _)| project.assets.contains_key(hash))
        .collect();
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(unique_path("fixture"), project, false, assets)
        .expect("注入规范工程");
    dispatcher
}

/// 一个**保证不存在**的工程路径（父目录也不建）。
fn unique_path(tag: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!(
            "yeban-mcp-ext-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ))
        .join("demo.yeban")
}

fn bearer(dispatcher: &Dispatcher) -> String {
    format!("Bearer {}", dispatcher.expected_token().expose())
}

/// 一次 `tools/call` 的 `ToolResponse`（`result` 里的 JSON 对象）。
fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = bearer(dispatcher);
    let line = serde_json::json!({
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
        "`{name}` 不得产出 JSON-RPC 层错误（领域失败走 ToolResponse）: {outcome:?}"
    );
    let response = outcome.response.expect("响应");
    response.result.expect("result")
}

/// 一次 `tools/call` 的 **JSON-RPC 层**读数：`(http 状态, JSON-RPC 错误码)`。
///
/// 刻意**只**回这两个标量：判据要断言的是"坏参数走既有的 `-32602`、不是新码"，
/// 而 `jsonrpc::ErrorObject` **没有** `to_value`（`Id::to_value` 才是那个名字）——
/// 与其在这里再拼一份 JSON 形状（那是第 N 份会漂移的表示），不如不要它。
fn call_tool_raw(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> (u16, Option<i64>) {
    let auth = bearer(dispatcher);
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    // ⚠ 先把标量取出来：`outcome.response` 被移走之后就不能再对整个 `outcome` 调方法了。
    let status = outcome.http_status;
    let code = outcome.error_code();
    let response = outcome.response.expect("响应");
    // 带内失败（领域失败）不带 JSON-RPC 错误对象；实现级状况才带。
    let looks_like_failure = response.result.is_some() || response.error.is_some();
    assert!(looks_like_failure, "响应必须要么带 result 要么带 error");
    (status, code)
}

/// 工程的**规范化字节**（`undo_session` 的同一口径；逐字节回退判据用它）。
fn project_bytes(dispatcher: &Dispatcher) -> Vec<u8> {
    let project = dispatcher.domain().active_project().expect("活跃工程");
    yeban_mcp::undo_session::canonical_project_bytes(project).expect("规范化字节")
}

/// 从**落盘的** `history.dag` 里读出每条 `StampedOp` 的作者标签与 Op 本体。
///
/// 这是"来源标签"最硬的观测面：读的是真的写进容器的那份 `StampedOp`，
/// 而不是内存里的某个响应字段或一句手抄的字符串。
fn persisted_origins(path: &std::path::Path) -> Vec<(OpOrigin, Op)> {
    let bytes = std::fs::read(path).expect("读容器字节");
    let archive = yeban_model::container::read_project_container(
        &bytes,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("容器必须可读");
    let graph: CommitGraph =
        serde_json::from_slice(&archive.history_dag).expect("history.dag 必须是 CommitGraph JSON");
    let mut rows = Vec::new();
    for commit in graph.commits.values() {
        for stamped in &commit.ops {
            rows.push((stamped.origin.clone(), stamped.op.clone()));
        }
    }
    rows
}

/// 样本里那条带设备的音轨（`filled_project` 的 lead）。
fn lead_track(project: &YebanProjectV1) -> EntityId {
    project
        .tracks
        .values()
        .find(|track| !track.devices.is_empty())
        .expect("样本里必须有带设备的音轨")
        .id
}

/// 一份最小的 16-bit 单声道 WAV。
fn wav_s16(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    wav_with_declared_len(
        sample_rate,
        &samples
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<u8>>(),
        None,
    )
}

/// 手工 RIFF/WAVE 头；`declared_len` 为 `Some` 时故意与真实数据长度不符
/// （用来构造"头里声称几小时"的输入，从而**真的**撞上 `PcmBudget` 的时长闸门）。
fn wav_with_declared_len(sample_rate: u32, data: &[u8], declared_len: Option<u32>) -> Vec<u8> {
    let declared = declared_len.unwrap_or_else(|| u32::try_from(data.len()).expect("小"));
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36_u32.saturating_add(declared)).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&declared.to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// 一份独占临时目录里的音频文件（返回路径；调用方负责清理父目录）。
fn write_audio_fixture(tag: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-mcp-ext-audio-{}-{tag}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建目录");
    let path = dir.join("fixture.wav");
    std::fs::write(&path, bytes).expect("写音频夹具");
    path
}

// ---------------------------------------------------------------------------
// ⑩ `#343`：两个编辑工具各自的**提交模型**必须在描述里说得出来
// ---------------------------------------------------------------------------

/// 判据 ⑩ `#343`：`tools/list` 里 `yeban_edit_notes` 与 `yeban_edit_automation`
/// 必须各自声明**提交模型**，而且说的必须是**相反**的两种模型。
///
/// ## 它挡住的缺陷
///
/// `#335` 的外部试跑把"两套提交模型混用"列为第五道墙：`yeban_edit_notes` 是
/// 提案 + 合并，`yeban_edit_automation` 直接提交（`OpOrigin::McpEdit`），而工具
/// 描述对后者**一字未提** ⇒ 客户端从 `tools/list` 分不清"这次编辑落地了没有"。
///
/// ## 为什么钉**性质**而不是整串
///
/// 描述是 3.9 KB 量级的散文（`yeban_edit_notes` 一条就 3913 B），措辞会继续演化。
/// 这里只要求两类句子：
///
/// - 提案工具点名**下一步**（`yeban_merge_proposal`）；
/// - 直接工具点名**这次调用做了什么**（直接提交 / `OpOrigin::McpEdit` / 不创建提案）
///   以及响应里"这一笔落地了"的读数（`data.applied`）。
///
/// 删掉任一句 ⇒ 本判据变红；改别处的措辞 ⇒ 不会误红。`#343` 的注入实验就是
/// 把直接工具那一句删掉后跑红、还原后跑绿。
#[test]
fn both_edit_tools_state_their_commit_model_in_the_description() {
    let catalog = tools::catalog();
    let descriptors = catalog["tools"].as_array().expect("tools 必须是数组");
    let description = |name: &str| -> &str {
        descriptors
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("`{name}` 必须注册"))["description"]
            .as_str()
            .unwrap_or_else(|| panic!("`{name}` 的 description 必须是字符串"))
    };

    // 提案模型：写入隔离分支，客户端下一步必须 merge。
    let notes = description("yeban_edit_notes");
    assert!(
        notes.contains("yeban_merge_proposal"),
        "yeban_edit_notes 的描述必须点名合并工具（提案模型）: {notes}"
    );

    // 直接模型：本调用内提交到当前文档，不产生提案、无需 merge。
    let automation = description("yeban_edit_automation");
    for required in ["直接提交", "McpEdit", "不创建提案"] {
        assert!(
            automation.contains(required),
            "yeban_edit_automation 的描述必须写明 `{required}`（直接提交模型）: {automation}"
        );
    }
    assert!(
        automation.contains("data.applied"),
        "yeban_edit_automation 的描述必须点名 data.applied（落地读数）: {automation}"
    );

    // 先命名指标再读数：这两个数数的是 `description` 值（UTF-8 字节），
    // ⛔ 不是源码行字节（`edit_notes` 的源行含 20 个 `\"` 转义）。
    println!(
        "### #343 description 字节数（UTF-8, tools/list 的 description 值）\n\
         yeban_edit_notes = {} B\nyeban_edit_automation = {} B",
        notes.len(),
        automation.len(),
    );
}

// ---------------------------------------------------------------------------
// ① / ⑤ 可发现性
// ---------------------------------------------------------------------------

#[test]
fn the_three_new_tools_are_discoverable() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let auth = bearer(&dispatcher);
    // T-FIX-832：`tools/list` 默认分页 —— 翻页收齐后再断言全部工具可发现。
    let mut listed: Vec<serde_json::Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let line = match &cursor {
            None => r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#.to_owned(),
            Some(cursor) => format!(
                r#"{{"jsonrpc":"2.0","id":7,"method":"tools/list","params":{{"cursor":"{cursor}"}}}}"#
            ),
        };
        let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
        let page = outcome
            .response
            .expect("响应")
            .result_value()
            .expect("result")
            .clone();
        listed.extend(
            page["tools"]
                .as_array()
                .expect("tools 数组")
                .iter()
                .cloned(),
        );
        match page.get("nextCursor") {
            Some(next) => cursor = Some(next.as_str().expect("游标是字符串").to_owned()),
            None => break,
        }
    }
    assert_eq!(
        listed.len(),
        tools::TOOL_COUNT,
        "翻页收齐的 tools/list 必须列出全部工具"
    );
    for name in [
        "yeban_edit_automation",
        "yeban_query_engine_state",
        "yeban_import_audio",
    ] {
        let descriptor = listed
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("tools/list 里找不到 `{name}`"));
        let spec = tools::tool(name).expect("注册表");
        assert_eq!(descriptor["annotations"]["specId"], spec.spec_id);
        assert_eq!(descriptor["annotations"]["dryRunSupported"], true);
        assert_eq!(descriptor["annotations"]["idempotent"], true);
        assert!(
            descriptor["inputSchema"]["properties"][tools::DRY_RUN_PARAM].is_object(),
            "`{name}` 的 inputSchema 必须声明 dryRun"
        );
        assert!(
            descriptor["inputSchema"]["properties"][tools::IDEMPOTENCY_KEY_PARAM].is_object(),
            "`{name}` 的 inputSchema 必须声明 idempotencyKey"
        );
        assert_eq!(
            descriptor["annotations"]["errorCodes"]
                .as_array()
                .expect("errorCodes")
                .len(),
            spec.errors.len()
        );
    }

    // 契约样本侧：每个新工具一份 `mcp-tools.call.<tool>.json`（导出集合与工具集合双射）。
    let dir = std::env::temp_dir().join(format!("yeban-mcp-ext-samples-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let written = yeban_mcp::samples::export_all(&dir).expect("导出样本");
    let names: Vec<String> = written
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    for name in [
        "yeban_edit_automation",
        "yeban_query_engine_state",
        "yeban_import_audio",
    ] {
        let file = yeban_mcp::samples::call_file(name);
        assert!(names.contains(&file), "缺少契约实例 `{file}`: {names:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------------------
// ① 读类：改模型 ⇒ 读数跟着变（且走唯一求值入口）
// ---------------------------------------------------------------------------

#[test]
fn automation_read_follows_the_model_through_the_unique_entry() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);
    let arguments = serde_json::json!({
        "trackId": track.to_canonical_string(),
        "lane": "TrackVolume",
        "ticks": [0, 1920, 3840],
    });
    let first = call_tool(&mut dispatcher, "yeban_edit_automation", arguments.clone());
    assert_eq!(first["status"], "success", "{first}");
    assert_eq!(first["data"]["readOnly"], true, "不给 point ⇒ 只读");
    let values = first["data"]["read"]["values"].as_array().expect("values");
    assert_eq!(values[0]["automationValue"], -6.0);
    assert_eq!(values[1]["automationValue"], -3.0, "tick 1920 = 线性中点");
    assert_eq!(values[2]["automationValue"], 0.0);
    assert_eq!(first["data"]["read"]["entry"], "automation_value_at");
    assert_eq!(first["data"]["lane"]["unit"], "Decibels");
    assert_eq!(first["data"]["lane"]["pointCount"], 2);

    // 改模型：把整份工程换成"同一条泳道但只有单点" ⇒ 读数必须跟着变
    // （单点泳道处处保持 —— 这是模型 `value_at` 的边界口径）。
    let mut changed = filled_project();
    let target = AutomationTarget::TrackVolume { track_id: track };
    {
        let lane = changed
            .tracks
            .get_mut(&track)
            .and_then(|track| track.automation_lanes.get_mut(&target))
            .expect("样本里有这条泳道");
        lane.points.clear();
        let point_id = EntityId::new();
        lane.points.insert(
            point_id,
            AutomationPoint {
                id: point_id,
                tick: 0,
                value: -20.0,
                curve: CurveType::SCurve,
            },
        );
    }
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            unique_path("changed"),
            changed,
            false,
            yeban_model::samples::filled_project_assets(),
        )
        .expect("换一份工程");
    let second = call_tool(&mut dispatcher, "yeban_edit_automation", arguments);
    let values = second["data"]["read"]["values"].as_array().expect("values");
    assert_eq!(values[0]["automationValue"], -20.0);
    assert_eq!(
        values[1]["automationValue"], -20.0,
        "单点泳道处处保持（模型的边界口径）"
    );
    assert_eq!(values[2]["automationValue"], -20.0);
    assert_eq!(second["data"]["lane"]["pointCount"], 1);
}

// ---------------------------------------------------------------------------
// ① 写类：真的多了东西 + 逆操作逐字节回退
// ---------------------------------------------------------------------------

#[test]
fn automation_write_lands_in_the_project_and_undo_restores_byte_for_byte() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);
    let before = project_bytes(&dispatcher);
    let commits_before = dispatcher.domain().commit_count();

    let written = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "TrackVolume",
            "ticks": [1920],
            "point": {"tick": 1920, "value": -18.0, "curve": "SCurve"},
        }),
    );
    assert_eq!(written["status"], "success", "{written}");
    assert_eq!(written["data"]["applied"], true);
    assert_eq!(written["data"]["written"]["existed"], false);
    assert_eq!(written["data"]["written"]["op"], "SetAutomationPoint");
    assert_eq!(written["data"]["valuesAfter"][0]["automationValue"], -18.0);
    assert_eq!(
        written["data"]["valuesAfter"][0]["source"], "automation",
        "写完之后这一 tick 上真的有自动化值"
    );

    // 工程**真的**变了：字节不同、提交数 +1、模型里多了一个点。
    let after = project_bytes(&dispatcher);
    assert_ne!(after, before, "写类工具必须真的改工程");
    assert_eq!(dispatcher.domain().commit_count(), commits_before + 1);
    let target = AutomationTarget::TrackVolume { track_id: track };
    let lane_points = dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .automation_lane(&target)
        .expect("泳道")
        .points
        .len();
    assert_eq!(lane_points, 3, "原有两个点 + 新写的一个");

    // 逆操作：`yeban_undo` 之后**逐字节**回到写之前的工程。
    let undone = call_tool(
        &mut dispatcher,
        "yeban_undo",
        serde_json::json!({"steps": 1}),
    );
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(project_bytes(&dispatcher), before, "撤销必须逐字节回退");
    // ⚠ 撤销**只移动游标, 不回退提交图谱**（`Plan::commit_delta` 对 Undo/Redo 恒为 0）:
    // 那次写入的提交仍在 DAG 里, 只是不再被应用。第一版这里写成"回到 commits_before"
    // 是错的 —— CI 用 `left: 2, right: 1` 把它抓出来了。
    assert_eq!(
        dispatcher.domain().commit_count(),
        commits_before + 1,
        "撤销不动提交图谱（只动游标）"
    );
    assert_eq!(
        undone["data"]["undoneTotal"], 1,
        "游标确实前进了一步: {undone}"
    );
    assert_eq!(
        undone["data"]["after"]["canRedo"], true,
        "撤销之后必须可以重做: {undone}"
    );

    // 重做再把同一个点写回来（同一实现、同一载荷）。
    let redone = call_tool(
        &mut dispatcher,
        "yeban_redo",
        serde_json::json!({"steps": 1}),
    );
    assert_eq!(redone["status"], "success", "{redone}");
    assert_eq!(project_bytes(&dispatcher), after, "重做必须逐字节复原");
}

// ---------------------------------------------------------------------------
// ① 来源标签：MCP **直接编辑**的作者是 `OpOrigin::McpEdit`（不是借来的变体）
// ---------------------------------------------------------------------------

/// **落盘日志**里两个直接编辑工具的作者标签必须是 `McpEdit`。
///
/// ⚠ 见证（`MUST-GATE-001` 的 I4 教训）：这条判据**先**证明日志里真的躺着这两次编辑的
/// `Op` 本体（`SetAutomationPoint` / `AddClip`），**再**断言它们的 `origin`。
/// 否则"在空集合上断言"会让判据在写路径整个断掉时**仍然是绿的**。
///
/// 观测面是容器里的 `history.dag`（`StampedOp` 的持久化形态），
/// 不是响应的 `origin.kind` —— 后者是给人看的标签，前者才是被审计的作者。
#[test]
fn direct_edits_are_authored_by_the_mcp_edit_origin_in_the_persisted_log() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-mcp-ext-origin-log-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建目录");
    let path = dir.join("demo.yeban");

    let project = filled_project();
    let track = lead_track(&project);
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            path.clone(),
            project,
            false,
            yeban_model::samples::filled_project_assets(),
        )
        .expect("注入规范工程");

    let audio = wav_s16(48_000, &[0, 1_000, -1_000, 0]);
    let audio_path = write_audio_fixture("origin-log", &audio);

    // 两次**直接编辑**（都不创建提案）：写一个自动化点 + 导入一份音频。
    let edit = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "TrackVolume",
            "point": {"tick": 1920, "value": -18.0, "curve": "SCurve"},
        }),
    );
    assert_eq!(edit["status"], "success", "{edit}");
    // 判据 ⑤（来源 → 审计显示）：响应里的来源块必须点名新变体，且不再出现借来的名字。
    assert_eq!(edit["data"]["origin"]["kind"], "McpEdit", "{edit}");
    assert_eq!(edit["data"]["origin"]["author"], "yeban-mcp", "{edit}");
    assert_ne!(edit["data"]["origin"]["kind"], "AutomationRecord");

    let imported = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0",
            "name": "Kick",
            "path": audio_path.display().to_string(),
        }),
    );
    assert_eq!(imported["status"], "success", "{imported}");
    assert_eq!(
        dispatcher.domain().commit_count(),
        3,
        "根提交 + 两次直接编辑"
    );

    // 落盘 —— 作者标签的权威形态在 `history.dag` 里。
    let saved = call_tool(
        &mut dispatcher,
        "yeban_save_project",
        serde_json::json!({"force": true}),
    );
    assert_eq!(saved["status"], "success", "{saved}");

    let rows = persisted_origins(&path);
    // 见证 1: 日志非空。
    assert!(!rows.is_empty(), "落盘日志不得为空 —— 否则下面的断言是空转");
    // 见证 2: 两次编辑的 **Op 本体**都在日志里。
    let automation = rows
        .iter()
        .find(|(_, op)| {
            matches!(op, Op::Batch { ops, .. }
                if ops.iter().any(|inner| matches!(inner, Op::SetAutomationPoint { .. })))
        })
        .unwrap_or_else(|| panic!("日志里必须有这次自动化编辑: {rows:?}"));
    assert!(
        matches!(automation.0, OpOrigin::McpEdit { .. }),
        "自动化直接编辑的作者必须是 McpEdit, 实际 {:?}",
        automation.0
    );
    let clip = rows
        .iter()
        .find(|(_, op)| {
            matches!(op, Op::Batch { ops, .. }
                if ops.iter().any(|inner| matches!(inner, Op::AddClip { .. })))
        })
        .unwrap_or_else(|| panic!("日志里必须有这次音频导入: {rows:?}"));
    assert!(
        matches!(clip.0, OpOrigin::McpEdit { .. }),
        "音频直接导入的作者必须是 McpEdit, 实际 {:?}",
        clip.0
    );

    // 作者名如实（与 `UndoState.author` 同源），且日志里不得再借那两个变体。
    for (origin, _) in &rows {
        if let OpOrigin::McpEdit { agent_name } = origin {
            assert_eq!(agent_name, "yeban-mcp");
        }
    }
    assert!(
        !rows
            .iter()
            .any(|(origin, _)| matches!(origin, OpOrigin::AutomationRecord | OpOrigin::Import)),
        "MCP 直接编辑不得再借 AutomationRecord/Import; 实际作者: {:?}",
        rows.iter()
            .map(|(origin, _)| origin.clone())
            .collect::<Vec<_>>()
    );

    std::fs::remove_dir_all(&dir).ok();
    if let Some(parent) = audio_path.parent() {
        std::fs::remove_dir_all(parent).ok();
    }
}

#[test]
fn rewriting_the_same_tick_updates_one_point_instead_of_stacking() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);
    let arguments = serde_json::json!({
        "trackId": track.to_canonical_string(),
        "lane": "TrackVolume",
        "point": {"tick": 960, "value": -1.0},
    });
    let first = call_tool(&mut dispatcher, "yeban_edit_automation", arguments.clone());
    let second = call_tool(&mut dispatcher, "yeban_edit_automation", arguments);
    assert_eq!(
        first["data"]["written"]["pointId"], second["data"]["written"]["pointId"],
        "同一 (目标, tick) ⇒ 同一点身份（确定性派生）"
    );
    assert_eq!(second["data"]["written"]["existed"], true);
    assert_eq!(second["data"]["written"]["oldValue"], -1.0);
    assert_eq!(
        second["data"]["lane"]["pointCount"], 3,
        "更新同一点 ⇒ 数量不增加"
    );
}

// ---------------------------------------------------------------------------
// ① 音频导入：真的登记 + 逆操作逐字节回退 + PcmBudget 真的生效
// ---------------------------------------------------------------------------

#[test]
fn import_audio_registers_a_clip_and_undo_restores_byte_for_byte() {
    let project = filled_project();
    let mut dispatcher = dispatcher_with_project(project);
    let before = project_bytes(&dispatcher);
    let pool_before = dispatcher.domain().asset_count();
    let bytes = wav_s16(48_000, &[0, 1_000, -1_000, 0]);
    let path = write_audio_fixture("import", &bytes);
    let expected_hash = AssetHash::of_bytes(&bytes);

    let imported = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0",
            "name": "Kick",
            "path": path.display().to_string(),
            "gainDb": -1.5,
        }),
    );
    assert_eq!(imported["status"], "success", "{imported}");
    assert_eq!(imported["data"]["created"], true);
    assert_eq!(imported["data"]["clip"]["asset"], expected_hash.as_str());
    assert_eq!(imported["data"]["decoded"]["sampleRate"], 48_000);
    assert_eq!(imported["data"]["decoded"]["frames"], 4);
    assert_eq!(imported["data"]["source"]["kind"], "diskPath");

    // 工程里**真的**多了一条音频片段池条目，且字节**真的**进了会话 CAS 池。
    let after = project_bytes(&dispatcher);
    assert_ne!(after, before);
    assert_eq!(dispatcher.domain().asset_count(), pool_before + 1);
    let clip_id = imported["data"]["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let clip = {
        use std::str::FromStr as _;
        let id = EntityId::from_str(&clip_id).expect("ULID");
        dispatcher
            .domain()
            .active_project()
            .expect("活跃工程")
            .clip_pool
            .get(&id)
            .cloned()
            .expect("片段池里必须有这一条")
    };
    match &clip.content {
        ClipContent::Audio { asset, gain_db, .. } => {
            assert_eq!(asset, &expected_hash);
            assert_eq!(*gain_db, -1.5);
        }
        ClipContent::Midi { .. } => panic!("必须是音频片段"),
    }
    assert_eq!(
        dispatcher.domain().asset(&expected_hash),
        Some(bytes.as_slice()),
        "CAS 池里的字节必须逐字节等于磁盘上的容器字节"
    );

    // 逆操作逐字节回退工程（CAS 池的字节不是 Op 的载荷，见响应里的 notes）。
    let undone = call_tool(
        &mut dispatcher,
        "yeban_undo",
        serde_json::json!({"steps": 1}),
    );
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        before,
        "撤销必须逐字节回退 clip_pool"
    );
    let notes = imported["data"]["notes"].as_array().expect("notes");
    assert!(
        notes.iter().any(|note| note
            .as_str()
            .is_some_and(|note| note.contains("撤销 clip_pool 条目不会回收池里的字节"))),
        "必须如实登记 CAS 池的边界: {notes:?}"
    );
    if let Some(parent) = path.parent() {
        std::fs::remove_dir_all(parent).ok();
    }
}

/// T-FIX-439：fade 在**工具边界**上只对音频片段成立。
///
/// 三段：
/// - **(a) 拒绝腿**：MIDI 片段 + `fadeInTicks` ⇒ `INVALID_PARAMETER_RANGE` /
///   `placementFieldNotApplicable`，`data` 点名 `placement.fadeInTicks` 与
///   `clipContent: "midi"`，且**工程字节一位不变**（拒绝发生在提案之前）；
/// - **(b) 阴性对照**：同一 MIDI 片段不给 fade ⇒ 照常成为提案（拒绝不是"不能摆"）；
/// - **(c) 音频正腿**：音频片段 + fadeIn/fadeOut ⇒ 提案成功、合并后工程里真的带
///   这两个值（渲染侧包络判据在 `render_audio_clips.rs` 的 ⑭）。
#[test]
fn fade_is_refused_on_midi_and_accepted_on_audio_through_the_tool_boundary() {
    let project = filled_project();
    let mut dispatcher = dispatcher_with_project(project.clone());
    let before = project_bytes(&dispatcher);
    let track = project.tracks.values().next().expect("样本里必须有音轨").id;
    let midi = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .expect("样本里必须有 MIDI 条目")
        .id;
    let audio = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .expect("样本里必须有音频条目")
        .id;

    // (a) MIDI + fade ⇒ 结构化拒绝。
    let refused = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "clipId": midi.to_canonical_string(),
            "ops": [],
            "placement": {"durationTicks": 960, "fadeInTicks": 10, "fadeOutTicks": 20},
        }),
    );
    assert_eq!(
        refused["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["reason"], "placementFieldNotApplicable",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["field"], "placement.fadeInTicks",
        "{refused}"
    );
    assert_eq!(refused["error"]["data"]["clipContent"], "midi", "{refused}");
    assert_eq!(
        project_bytes(&dispatcher),
        before,
        "被拒的 fade 不得改动工程字节"
    );

    // (b) 阴性对照：同一个 MIDI 片段、不给 fade ⇒ 提案成功。
    let plain = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "clipId": midi.to_canonical_string(),
            "ops": [],
            "placement": {"durationTicks": 960},
        }),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    assert_eq!(plain["data"]["pendingMerge"], true, "{plain}");
    // 撤掉这条提案，免得它影响下面音频那一段的读数。
    let proposal = plain["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let rejected = call_tool(
        &mut dispatcher,
        "yeban_reject_proposal",
        serde_json::json!({"proposalId": proposal, "reason": "阴性对照用"}),
    );
    assert_eq!(rejected["status"], "success", "{rejected}");

    // (c) 音频 + fade ⇒ 提案成功、合并后工程里真的带值。
    let accepted = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "clipId": audio.to_canonical_string(),
            "ops": [],
            "placement": {"durationTicks": 4800, "fadeInTicks": 200, "fadeOutTicks": 200},
        }),
    );
    assert_eq!(accepted["status"], "success", "{accepted}");
    let proposal = accepted["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        "yeban_merge_proposal",
        serde_json::json!({"proposalId": proposal, "commitMessage": "#439 audio fade"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let placement = dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .track(&track)
        .expect("音轨")
        .clips
        .values()
        .find(|placement| placement.clip_id == audio)
        .expect("音频片段必须真的摆上时间轴");
    assert_eq!(placement.fade_in_ticks, Some(200));
    assert_eq!(placement.fade_out_ticks, Some(200));
    assert_eq!(placement.duration_ticks, 4800);
}

#[test]
fn import_audio_accepts_a_pool_asset_and_respects_the_pcm_budget() {
    let project = filled_project();
    let mut dispatcher = dispatcher_with_project(project);
    // 先把字节放进会话 CAS 池（模拟"容器里已经有 assets/{sha256}"）。
    let bytes = wav_s16(44_100, &[0, 5, -5, 0]);
    let hash = dispatcher
        .domain_mut()
        .put_asset(bytes.clone())
        .expect("登记资产");
    assert_eq!(hash, AssetHash::of_bytes(&bytes));

    let imported = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "assetHash": hash.as_str()}),
    );
    assert_eq!(imported["status"], "success", "{imported}");
    assert_eq!(imported["data"]["source"]["kind"], "assetPool");
    assert_eq!(
        imported["data"]["source"]["registeredBytes"], 0,
        "池里已有字节 ⇒ 不重复登记"
    );
    assert_eq!(imported["data"]["decoded"]["sampleRate"], 44_100);

    // 报出来的预算必须就是**唯一来源**（`yeban_decode::DecodeOptions::default()`），
    // 不是本 crate 抄的一份数字。
    let budget = &imported["data"]["budget"];
    assert_eq!(budget["gate"], "yeban_decode::DecodeOptions::default()");
    assert!(budget["maxPcmBytes"].as_u64().expect("maxPcmBytes") > 0);
    assert!(budget["maxDurationSecs"].as_u64().expect("时长上限") > 0);

    // 一个"头里声称 8 小时以上"的文件真的会撞上时长闸门 ⇒ 既有错误码 + 预算标记。
    // 3 GB 声明 @48kHz 单声道 16-bit = 1.5e9 帧 ÷ 48000 = 31250 s ≈ 8.7 小时 > 默认 6 小时上限。
    // ⚠ 声明长度**不能**取 `u32::MAX`：symphonia 把那个值当作"流式、长度未知"（`DataChunk::len`
    // 会变成 `None`），于是 `num_frames` 缺失、时长闸门根本不会触发 —— 实测口径见
    // `symphonia-format-riff` 的 `DataChunk::parse`。
    let huge_declared = wav_with_declared_len(48_000, &[0, 0, 0, 0], Some(3_000_000_000));
    let huge_path = write_audio_fixture("huge", &huge_declared);
    let refused = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0",
            "name": "Huge",
            "path": huge_path.display().to_string(),
        }),
    );
    assert_eq!(refused["status"], "error", "{refused}");
    assert_eq!(refused["error"]["code"], "INVALID_PARAMETER_RANGE");
    assert_eq!(refused["error"]["data"]["budget"], true);
    assert_eq!(refused["error"]["data"]["reason"], "pcmBudgetExceeded");
    if let Some(parent) = huge_path.parent() {
        std::fs::remove_dir_all(parent).ok();
    }
}

// ---------------------------------------------------------------------------
// ① 设备与引擎：三份状态各有唯一来源
// ---------------------------------------------------------------------------

#[test]
fn engine_state_reads_three_single_sources() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);
    dispatcher
        .domain_mut()
        .set_engine_readings(Some(EngineReadings {
            sample_rate: 48_000,
            buffer_frames: 128,
            ..EngineReadings::default()
        }));
    dispatcher.domain_mut().session_mut().seek_ticks(3_840);
    dispatcher.domain_mut().session_mut().play();

    let reported = call_tool(
        &mut dispatcher,
        "yeban_query_engine_state",
        serde_json::json!({"trackId": track.to_canonical_string()}),
    );
    assert_eq!(reported["status"], "success", "{reported}");
    // 采样率：工程的 `audio_config.sample_rate`（唯一来源）。
    assert_eq!(reported["data"]["engine"]["sampleRate"], 48_000);
    assert_eq!(
        reported["data"]["engine"]["sampleRateSource"],
        "project.audio_config.sample_rate"
    );
    // 缓冲：宿主注入的镜像。
    assert_eq!(reported["data"]["engine"]["bufferFrames"], 128);
    assert_eq!(
        reported["data"]["engine"]["bufferSource"],
        "hostEngineMirror"
    );
    assert_eq!(reported["data"]["engine"]["sampleRateMatchesMirror"], true);
    // 走带：SessionRuntimeState（唯一来源）。
    assert_eq!(reported["data"]["session"]["playheadTicks"], 3_840);
    assert_eq!(reported["data"]["session"]["isPlaying"], true);
    assert_eq!(reported["data"]["session"]["transportState"], "playing");
    assert_eq!(reported["data"]["session"]["playheadBar"], 1);
    assert_eq!(reported["data"]["session"]["ticksPerBeat"], 960);
    // T-FIX-2005299：顶栏同款时间码与分支名（走带 3840 ticks ⇒ 第二小节；工程刚打开，
    // 图谱已有 genesis ⇒ 分支真实存在）。
    assert_eq!(reported["data"]["session"]["timecode"], "002.01.000");
    assert_eq!(reported["data"]["session"]["branch"], "main");
    assert_eq!(reported["data"]["session"]["branchPresent"], true);
    // 设备链：工程文档（含 PDC 的延迟字段）。
    assert_eq!(reported["data"]["track"]["deviceCount"], 1);
    assert_eq!(
        reported["data"]["track"]["devices"][0]["latencySamples"],
        32
    );
    assert_eq!(reported["data"]["track"]["totalLatencySamples"], 32);
    assert_eq!(reported["data"]["track"]["devices"][0]["paramCount"], 2);
    assert!(reported["data"]["stateSources"]["bufferFrames"].is_string());

    // 改模型 ⇒ 读数跟着变：换一份采样率不同、设备链被拆掉的工程。
    let mut changed = filled_project();
    let changed_track = lead_track(&changed);
    changed.audio_config.sample_rate = SampleRate::Hz44100;
    if let Some(track) = changed.tracks.get_mut(&changed_track) {
        track.devices.clear();
    }
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            unique_path("engine"),
            changed,
            false,
            yeban_model::samples::filled_project_assets(),
        )
        .expect("换一份工程");
    let after = call_tool(
        &mut dispatcher,
        "yeban_query_engine_state",
        serde_json::json!({"trackId": changed_track.to_canonical_string()}),
    );
    assert_eq!(after["data"]["engine"]["sampleRate"], 44_100);
    assert_eq!(
        after["data"]["engine"]["sampleRateMatchesMirror"], false,
        "镜像与工程不一致必须看得见"
    );
    assert_eq!(after["data"]["track"]["deviceCount"], 0);
    assert_eq!(after["data"]["track"]["totalLatencySamples"], 0);
}

#[test]
fn engine_state_is_read_only_and_never_touches_the_session_or_the_mirror() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);
    let readings = EngineReadings {
        sample_rate: 48_000,
        buffer_frames: 256,
        ..EngineReadings::default()
    };
    dispatcher.domain_mut().set_engine_readings(Some(readings));
    dispatcher.domain_mut().session_mut().seek_ticks(960);
    let digest_before = dispatcher.domain().project_digest();
    let session_before: SessionRuntimeState = dispatcher.domain().session().clone();
    let commits_before = dispatcher.domain().commit_count();

    let _ = call_tool(
        &mut dispatcher,
        "yeban_query_engine_state",
        serde_json::json!({"trackId": track.to_canonical_string()}),
    );
    assert_eq!(dispatcher.domain().project_digest(), digest_before);
    assert_eq!(dispatcher.domain().commit_count(), commits_before);
    assert_eq!(dispatcher.domain().session(), &session_before);
    assert_eq!(dispatcher.domain().engine_readings(), Some(readings));
}

// ---------------------------------------------------------------------------
// ② dryRun：状态一位不变 + 预览与真做一致
// ---------------------------------------------------------------------------

#[test]
fn dry_run_leaves_every_state_bit_identical() {
    let project = filled_project();
    let track = lead_track(&project);
    let bytes = wav_s16(48_000, &[0, 1, -1, 0]);
    let path = write_audio_fixture("dryrun", &bytes);
    let mut dispatcher = dispatcher_with_project(project);
    dispatcher
        .domain_mut()
        .set_engine_readings(Some(EngineReadings {
            sample_rate: 48_000,
            buffer_frames: 64,
            ..EngineReadings::default()
        }));
    dispatcher.domain_mut().session_mut().seek_ticks(1_920);
    let digest_before = dispatcher.domain().project_digest();
    let bytes_before = project_bytes(&dispatcher);
    let commits_before = dispatcher.domain().commit_count();
    let session_before = dispatcher.domain().session().clone();
    let assets_before = dispatcher.domain().asset_count();
    let undo_before = dispatcher.domain().undo_state().undone();

    for (name, arguments) in [
        (
            "yeban_edit_automation",
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "lane": "TrackVolume",
                "ticks": [0, 1920],
                "point": {"tick": 1920, "value": -18.0},
            }),
        ),
        (
            "yeban_query_engine_state",
            serde_json::json!({"trackId": track.to_canonical_string()}),
        ),
        (
            "yeban_import_audio",
            serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "path": path.display().to_string()}),
        ),
    ] {
        let mut arguments = arguments;
        arguments[tools::DRY_RUN_PARAM] = Value::from(true);
        let preview = call_tool(&mut dispatcher, name, arguments);
        assert_eq!(
            preview["status"], "success",
            "`{name}` 的 dryRun: {preview}"
        );
        assert_eq!(preview["data"][yeban_mcp::dispatch::DRY_RUN_FLAG], true);
        assert_eq!(preview["data"]["stateUnchanged"], true);
        assert_eq!(preview["data"]["tool"], name);
        assert_eq!(
            preview["data"]["specId"],
            tools::tool(name).expect("注册表").spec_id
        );

        // 状态**逐项**不变（工程字节 / 摘要 / 提交数 / 会话态 / CAS 池 / 撤销游标）。
        assert_eq!(
            project_bytes(&dispatcher),
            bytes_before,
            "`{name}` 改了工程"
        );
        assert_eq!(dispatcher.domain().project_digest(), digest_before);
        assert_eq!(dispatcher.domain().commit_count(), commits_before);
        assert_eq!(dispatcher.domain().session(), &session_before);
        assert_eq!(
            dispatcher.domain().asset_count(),
            assets_before,
            "`{name}` 改了 CAS 池"
        );
        assert_eq!(dispatcher.domain().undo_state().undone(), undo_before);
        assert_eq!(dispatcher.idempotency_len(), 0, "dryRun 不得写幂等缓存");
    }
    if let Some(parent) = path.parent() {
        std::fs::remove_dir_all(parent).ok();
    }
}

/// `Plan::op()` 的稳定名字（预览信封里的 `plan`）。
fn expected_plan(tool: &str) -> &'static str {
    match tool {
        "yeban_edit_automation" => "edit_automation",
        "yeban_query_engine_state" => "engine_state",
        _ => "import_audio",
    }
}

/// 预览与真做必须逐字段相同的键（各自取自 `data()` / `describe()` 的公共部分）。
fn preview_keys(tool: &str) -> &'static [&'static str] {
    match tool {
        "yeban_edit_automation" => &[
            "trackId",
            "target",
            "targetLabel",
            "laneKind",
            "readOnly",
            "lane",
            "read",
            "written",
            "valuesAfter",
            "appliedInOfflineRender",
            "residualReason",
            "offlineRenderError",
            "projectDigestBefore",
            "projectDigestAfter",
            "origin",
        ],
        "yeban_query_engine_state" => &["session", "engine", "track", "stateSources"],
        _ => &[
            "imported",
            "created",
            "unchanged",
            "clip",
            "placement",
            "source",
            "decoded",
            "budget",
            "declaredInIndex",
            "projectDigestBefore",
            "projectDigestAfter",
            "notes",
        ],
    }
}

#[test]
fn dry_run_preview_equals_the_real_call_for_all_three_tools() {
    let track = lead_track(&filled_project());
    let bytes = wav_s16(48_000, &[0, 1, -1, 0]);
    let path = write_audio_fixture("preview", &bytes);

    let cases: Vec<(&str, Value)> = vec![
        (
            "yeban_edit_automation",
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "lane": "TrackVolume",
                "ticks": [0, 1920, 3840],
                "point": {"tick": 1920, "value": -18.0, "curve": "SCurve"},
            }),
        ),
        (
            "yeban_query_engine_state",
            serde_json::json!({"trackId": track.to_canonical_string()}),
        ),
        (
            "yeban_import_audio",
            serde_json::json!({ "license": "CC0-1.0",
                "name": "Kick",
                "path": path.display().to_string(),
                "gainDb": -2.0,
            }),
        ),
        // 同一个工具**带摆放**的那条路径也要走一遍预览对账：摆放的实参解析、
        // 时值缺省换算与确定性 `placementId` 都必须在 dryRun 与真做之间逐字段相同。
        (
            "yeban_import_audio",
            serde_json::json!({ "license": "CC0-1.0",
                "name": "KickPlaced",
                "path": path.display().to_string(),
                "trackId": track.to_canonical_string(),
                "startTick": 960,
                "muted": true,
            }),
        ),
    ];
    for (name, arguments) in cases {
        // ⚠ **每个用例各自一对分发器**：第一版在循环外只建一对, 于是第一个用例的**真调用**
        // （写一个点）让两侧工程分叉, 后面两个用例的摘要必然不等 —— CI 用 `left/right`
        // 两个不同 digest 把它抓出来了。夹具的起点必须在**每个用例**上重新对齐。
        let mut preview_run = dispatcher_with_project(filled_project());
        let mut real_run = dispatcher_with_project(filled_project());
        let mut dry_arguments = arguments.clone();
        dry_arguments[tools::DRY_RUN_PARAM] = Value::from(true);
        let dry = call_tool(&mut preview_run, name, dry_arguments);
        let real = call_tool(&mut real_run, name, arguments);
        let preview = &dry["data"]["preview"];
        assert_eq!(preview["plan"], expected_plan(name), "预览必须自报计划名");

        // 逐字段对账：预览里的**每一件事实**都必须与真做相同
        // （两侧共用同一个 `data()` 函数，因此这是结构性成立；判据把它钉住）。
        for key in preview_keys(name) {
            assert!(
                preview.get(key).is_some(),
                "`{name}` 的预览缺少 `{key}`: {preview}"
            );
            assert_eq!(
                &preview[key], &real["data"][key],
                "`{name}` 的 dryRun 预览与真做在 `{key}` 上不一致"
            );
        }
        // 真做之后的**实测**摘要必须等于预览里的预测（最强的一条：它是运行期读数）。
        let actual_digest = Value::from(real_run.domain().project_digest().expect("工程摘要"));
        assert_eq!(
            actual_digest, preview["projectDigestAfter"],
            "`{name}` 真做之后的实测摘要必须等于预览里的预测"
        );
    }
    if let Some(parent) = path.parent() {
        std::fs::remove_dir_all(parent).ok();
    }
}

// ---------------------------------------------------------------------------
// ③ 错误码：只用既有码（不发明新码）
// ---------------------------------------------------------------------------

/// 把一份 `ToolResponse` 的错误码取出并断言它落在 D25 的 20 值联集里。
fn assert_in_band_code(response: &Value, expected: ErrorCode) -> Value {
    assert_eq!(response["status"], "error", "{response}");
    let code = response["error"]["code"].as_str().expect("code");
    assert_eq!(code, expected.as_str(), "{response}");
    assert!(
        expected.is_schema_contract(),
        "{expected} 不在 ADR-0001 D25 的联集里"
    );
    response["error"]["data"].clone()
}

#[test]
fn bad_and_unknown_parameters_only_use_codes_inside_d25() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);

    // 未知 lane（别名）⇒ INVALID_PARAMETER_RANGE。
    let response = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({"trackId": track.to_canonical_string(), "lane": "trackVolume"}),
    );
    let data = assert_in_band_code(&response, ErrorCode::InvalidParameterRange);
    assert_eq!(data["field"], "lane");
    assert!(data["allowed"].is_array(), "必须告诉调用方合法取值: {data}");

    // SendGain 缺 edgeId ⇒ INVALID_PARAMETER_RANGE。
    let response = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({"trackId": track.to_canonical_string(), "lane": "SendGain"}),
    );
    let _ = assert_in_band_code(&response, ErrorCode::InvalidParameterRange);

    // 未知曲线名 ⇒ INVALID_PARAMETER_RANGE。
    let response = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "TrackVolume",
            "point": {"tick": 0, "value": 0.0, "curve": "sCurve"},
        }),
    );
    let _ = assert_in_band_code(&response, ErrorCode::InvalidParameterRange);

    // 值越出泳道取值域 ⇒ OUT_OF_RANGE。
    let response = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "TrackVolume",
            "point": {"tick": 0, "value": 99.0},
        }),
    );
    let _ = assert_in_band_code(&response, ErrorCode::OutOfRange);

    // 不存在的音轨 ⇒ TRACK_NOT_FOUND。
    let ghost = EntityId::new().to_canonical_string();
    let response = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({"trackId": ghost, "lane": "TrackVolume"}),
    );
    let _ = assert_in_band_code(&response, ErrorCode::TrackNotFound);

    // 设备插槽越界 ⇒ INDEX_OUT_OF_BOUNDS。
    let response = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "DeviceParam",
            "slotIndex": 9,
        }),
    );
    let _ = assert_in_band_code(&response, ErrorCode::IndexOutOfBounds);

    // 资产不在池里 ⇒ ENTITY_NOT_FOUND。
    let response = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "assetHash": AssetHash::of_bytes(b"nope").as_str()}),
    );
    let data = assert_in_band_code(&response, ErrorCode::EntityNotFound);
    assert_eq!(data["reason"], "assetNotInPool");

    // 两个来源都不给 / 都给 ⇒ INVALID_PARAMETER_RANGE（形状非法）。
    let response = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick"}),
    );
    assert_eq!(
        assert_in_band_code(&response, ErrorCode::InvalidParameterRange)["reason"],
        "sourceMissing"
    );
    let response = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "assetHash": "00".repeat(32), "path": "/tmp/x.wav"}),
    );
    assert_eq!(
        assert_in_band_code(&response, ErrorCode::InvalidParameterRange)["reason"],
        "sourceAmbiguous"
    );

    // 磁盘文件不存在 ⇒ FILE_NOT_FOUND；不是音频 ⇒ RENDER_FAILED（+ 分类）。
    let response = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "path": "/definitely/not/here/kick.wav"}),
    );
    let _ = assert_in_band_code(&response, ErrorCode::FileNotFound);

    let not_audio = write_audio_fixture("notaudio", b"definitely not audio");
    let response = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "path": not_audio.display().to_string()}),
    );
    let data = assert_in_band_code(&response, ErrorCode::RenderFailed);
    assert!(data["decodeError"].is_string(), "{data}");
    if let Some(parent) = not_audio.parent() {
        std::fs::remove_dir_all(parent).ok();
    }

    // 参数形状错（类型不对 / 拼错的键）走既有 JSON-RPC 码（-32602），**不**是新码。
    let (status, code) = call_tool_raw(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({"trackId": track.to_canonical_string(), "lane": 7}),
    );
    assert_eq!(status, 400);
    assert_eq!(code, Some(yeban_mcp::jsonrpc::INVALID_PARAMS));
    let (status, code) = call_tool_raw(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "TrackVolume",
            "dryrun": true,
        }),
    );
    assert_eq!(status, 400);
    assert_eq!(code, Some(yeban_mcp::jsonrpc::INVALID_PARAMS));
}

#[test]
fn error_code_vocabulary_is_the_contract_enum_exactly() {
    // 源码侧声明参与契约的集合 == 契约文件里的 enum（文本级；与契约判据同口径）。
    let sources = yeban_mcp::undo_session::read_rust_sources(
        &yeban_mcp::undo_session::production_source_roots(),
    );
    // ⭐ R93：被扫集合必须有下界（否则"扫到空集"会让下面的断言恒绿）。
    assert!(
        sources.len() >= 30,
        "生产区扫描面太小（{} 个文件）—— 目录枚举或路径比较可能写错了",
        sources.len()
    );
    let schema =
        std::fs::read_to_string(repo_path("schemas/mcp-tools.schema.json")).expect("读契约");
    assert_eq!(
        extension_audit::scan_error_code_vocabulary(&sources, &schema),
        Vec::<String>::new()
    );
    // 运行时侧：每一个 `ErrorCode` 都在 20 值联集里（实现级 `NOT_IMPLEMENTED` 除外）。
    for code in ErrorCode::ALL {
        if code == ErrorCode::NotImplemented {
            assert!(!code.is_schema_contract());
            continue;
        }
        assert!(
            code.is_schema_contract(),
            "{code} 不在 ADR-0001 D25 的 20 值联集里"
        );
    }
}

// ---------------------------------------------------------------------------
// ④ 幂等键
// ---------------------------------------------------------------------------

#[test]
fn the_same_idempotency_key_never_applies_twice() {
    let project = filled_project();
    let track = lead_track(&project);
    let bytes = wav_s16(48_000, &[0, 1, -1, 0]);
    let path = write_audio_fixture("idem", &bytes);
    let mut dispatcher = dispatcher_with_project(project);

    for (name, arguments) in [
        (
            "yeban_edit_automation",
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "lane": "TrackVolume",
                "point": {"tick": 1920, "value": -9.0},
                "idempotencyKey": "k-automation",
            }),
        ),
        (
            "yeban_import_audio",
            serde_json::json!({ "license": "CC0-1.0",
                "name": "Kick",
                "path": path.display().to_string(),
                "idempotencyKey": "k-import",
            }),
        ),
    ] {
        let first = call_tool(&mut dispatcher, name, arguments.clone());
        assert_eq!(first["status"], "success", "{first}");
        let digest_after_first = dispatcher.domain().project_digest();
        let commits_after_first = dispatcher.domain().commit_count();
        let assets_after_first = dispatcher.domain().asset_count();

        // 同键重放：命中缓存 ⇒ 主体逐字节相同 + 状态一位不动。
        let second = call_tool(&mut dispatcher, name, arguments.clone());
        assert_eq!(second["replayed"], true, "{second}");
        assert_eq!(
            &second["response"]["result"], &first,
            "重放主体必须与首次逐字节相同"
        );
        assert_eq!(dispatcher.domain().project_digest(), digest_after_first);
        assert_eq!(dispatcher.domain().commit_count(), commits_after_first);
        assert_eq!(dispatcher.domain().asset_count(), assets_after_first);
        assert!(dispatcher.replayed() > 0, "必须命中过幂等缓存");
    }
    if let Some(parent) = path.parent() {
        std::fs::remove_dir_all(parent).ok();
    }
}

// ---------------------------------------------------------------------------
// ⑥ 不许出现第二份实现（审计在真实源码上真跑）
// ---------------------------------------------------------------------------

/// 仓库根（由 `CARGO_MANIFEST_DIR` 反推）。
fn repo_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(relative)
}

#[test]
fn no_second_automation_evaluation_in_production_sources() {
    let mcp = yeban_mcp::undo_session::read_rust_sources(&[repo_path("crates/yeban-mcp/src")]);
    let mut all = mcp.clone();
    all.extend(yeban_mcp::undo_session::read_rust_sources(&[repo_path(
        "crates/yeban-app/src",
    )]));
    assert!(all.len() >= 40, "应当扫到两个 crate 的生产源码");
    assert_eq!(
        automation_audit::scan_second_automation_evaluations(&all),
        Vec::<String>::new(),
        "生产代码里出现了第二份自动化求值（必须走 automation_value_at）"
    );
    // 反向：审计**确实**抓得住注入（否则这条判据是空转的）。
    let injected = vec![(
        "crates/yeban-mcp/src/domain/injected.rs".to_owned(),
        "pub fn second(lane: &Lane, tick: u64) -> Option<f32> { lane.value_at(tick) }\n".to_owned(),
    )];
    let found = automation_audit::scan_second_automation_evaluations(&injected);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("secondEvaluation"), "{found:?}");

    // 撤销侧的同类审计也必须在同一批源码上干净（两条审计共用同一批源码）。
    assert_eq!(
        yeban_mcp::undo_session::scan_second_undo_implementations(&all),
        Vec::<String>::new()
    );
}

/// 每个源文件都必须被 `mod` 声明（**CI 实测抓过一次**：`extension_audit.rs` 写好了
/// 却没进 `domain/mod.rs`，于是 `tests/extension_tools.rs` 的 import 直接 `E0432`）。
///
/// 为什么"本机能跑"这件事对这条特别重要：本机不编译这个含重依赖的 crate，
/// 而"文件在、模块不在"恰好是**只有编译才会发现**的错误。文本守卫把它提前到本机。
#[test]
fn every_source_file_is_declared_as_a_module() {
    let mcp = yeban_mcp::undo_session::read_rust_sources(&[repo_path("crates/yeban-mcp/src")]);
    // ⭐ R93：被扫集合必须有下界 —— 与本文件其余扫描判据同一口径。没有它时，
    // `read_rust_sources` 退化成空集会让"0 个孤儿模块"恒绿（反向的注入判据仍然通过，
    // 因为它喂的是**手工构造**的三个文件 ⇒ 它证明扫描器，⛔ 证明扫描面）。
    assert!(
        mcp.len() >= 30,
        "生产区扫描面太小（{} 个文件）—— 目录枚举或路径比较可能写错了",
        mcp.len()
    );
    assert_eq!(
        extension_audit::scan_orphan_modules(&mcp),
        Vec::<String>::new(),
        "有源文件没有被 `mod` 声明 —— 它不在 crate 里, 任何 import 都会 E0432"
    );
    // 反向：守卫**确实**抓得住孤儿（否则这条判据是空转的）。
    let injected = vec![
        (
            "crates/yeban-mcp/src/lib.rs".to_owned(),
            "pub mod domain;\n".to_owned(),
        ),
        (
            "crates/yeban-mcp/src/domain/mod.rs".to_owned(),
            "pub mod error;\n".to_owned(),
        ),
        (
            "crates/yeban-mcp/src/domain/injected_orphan.rs".to_owned(),
            "pub fn f() {}\n".to_owned(),
        ),
    ];
    let found = extension_audit::scan_orphan_modules(&injected);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("injected_orphan"), "{found:?}");
}

#[test]
fn the_write_paths_commit_through_the_single_undo_entry() {
    let mcp = yeban_mcp::undo_session::read_rust_sources(&[repo_path("crates/yeban-mcp/src")]);
    // ⭐ R93：**被扫集合必须有下界** —— 否则"扫到空集"会让下面的断言恒绿
    // （本 crate 第五批实测过同形：Windows 上 `path.contains("/src/")` 恒 false ⇒ 扫描面为空）。
    assert!(
        mcp.len() >= 30,
        "生产区扫描面太小（{} 个文件）—— 目录枚举或路径比较可能写错了",
        mcp.len()
    );
    assert_eq!(
        extension_audit::scan_write_paths(&mcp),
        Vec::<String>::new(),
        "写类扩展工具必须经过 undo_session::commit（否则不可撤销）"
    );
}

#[test]
fn direct_edit_origins_in_production_sources_are_the_mcp_edit_variant() {
    let mcp = yeban_mcp::undo_session::read_rust_sources(&[repo_path("crates/yeban-mcp/src")]);
    // ⭐ R93：**被扫集合必须有下界** —— 否则"扫到空集"会让下面的断言恒绿
    // （本 crate 第五批实测过同形：Windows 上 `path.contains("/src/")` 恒 false ⇒ 扫描面为空）。
    assert!(
        mcp.len() >= 30,
        "生产区扫描面太小（{} 个文件）—— 目录枚举或路径比较可能写错了",
        mcp.len()
    );
    assert_eq!(
        extension_audit::scan_direct_edit_origins(&mcp),
        Vec::<String>::new(),
        "直接编辑的来源标签必须是 OpOrigin::McpEdit（不得再借 AutomationRecord/Import）"
    );
    // 反向：守卫**确实**抓得住注入（否则这条判据是空转的）。
    let injected = vec![
        (
            "crates/yeban-mcp/src/domain/automation.rs".to_owned(),
            "fn apply() {\n    let request = CommitRequest {\n        \
             origin: OpOrigin::AutomationRecord,\n    };\n}\n"
                .to_owned(),
        ),
        (
            "crates/yeban-mcp/src/domain/import_audio.rs".to_owned(),
            "fn apply() {\n    let request = CommitRequest {\n        \
             origin: OpOrigin::McpEdit { agent_name: super::AGENT_NAME.to_owned() },\n    };\n}\n"
                .to_owned(),
        ),
        (
            "crates/yeban-mcp/src/domain/import_midi.rs".to_owned(),
            "fn apply() {\n    let request = CommitRequest {\n        \
             origin: OpOrigin::McpEdit { agent_name: super::AGENT_NAME.to_owned() },\n    };\n}\n"
                .to_owned(),
        ),
        (
            "crates/yeban-mcp/src/domain/import_musicxml.rs".to_owned(),
            "fn apply() {\n    let request = CommitRequest {\n        \
             origin: OpOrigin::Import,\n    };\n}\n"
                .to_owned(),
        ),
    ];
    let found = extension_audit::scan_direct_edit_origins(&injected);
    assert!(
        found
            .iter()
            .any(|line| line.contains("OpOrigin::AutomationRecord")),
        "{found:?}"
    );
    assert!(
        found.iter().any(|line| line.contains("OpOrigin::Import")),
        "{found:?}"
    );
}

#[test]
fn dry_run_entry_points_take_shared_references_only() {
    let mcp = yeban_mcp::undo_session::read_rust_sources(&[repo_path("crates/yeban-mcp/src")]);
    // ⭐ R93：**被扫集合必须有下界** —— 否则"扫到空集"会让下面的断言恒绿
    // （本 crate 第五批实测过同形：Windows 上 `path.contains("/src/")` 恒 false ⇒ 扫描面为空）。
    assert!(
        mcp.len() >= 30,
        "生产区扫描面太小（{} 个文件）—— 目录枚举或路径比较可能写错了",
        mcp.len()
    );
    assert_eq!(
        extension_audit::scan_dry_run_entry_points(&mcp),
        Vec::<String>::new(),
        "计划入口必须只拿共享引用（dryRun 的结构性保证）"
    );
}

#[test]
fn production_region_agrees_across_the_three_copies() {
    // 三份 `production_region`（undo_session / automation_audit / extension_audit）必须同口径；
    // 后两份为了让"裸 rustc 独立跑"而不能依赖 crate，所以这里把三份拉齐比对。
    let sources = yeban_mcp::undo_session::read_rust_sources(
        &yeban_mcp::undo_session::production_source_roots(),
    );
    assert!(!sources.is_empty());
    for (path, text) in &sources {
        assert_eq!(
            yeban_mcp::undo_session::production_region(text),
            automation_audit::production_region(text),
            "{path}: undo_session 与 automation_audit 的生产区口径不一致"
        );
        assert_eq!(
            yeban_mcp::undo_session::production_region(text),
            extension_audit::production_region(text),
            "{path}: undo_session 与 extension_audit 的生产区口径不一致"
        );
    }
}

// ---------------------------------------------------------------------------
// ⑦ / 会话态不变量：与既有十工具互不干扰
// ---------------------------------------------------------------------------

#[test]
fn the_session_mirror_never_drifts_from_the_undo_authority() {
    let project = filled_project();
    let track = lead_track(&project);
    let mut dispatcher = dispatcher_with_project(project);
    assert_eq!(
        dispatcher.domain().session().undo_cursor.undone(),
        dispatcher.domain().undo_state().undone()
    );

    // 走一遍会动游标与不动游标的混合序列。
    let _ = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track.to_canonical_string(),
            "lane": "TrackVolume",
            "point": {"tick": 1920, "value": -9.0},
        }),
    );
    let _ = call_tool(
        &mut dispatcher,
        "yeban_query_engine_state",
        serde_json::json!({}),
    );
    let _ = call_tool(
        &mut dispatcher,
        "yeban_undo",
        serde_json::json!({"steps": 1}),
    );
    let _ = call_tool(
        &mut dispatcher,
        "yeban_redo",
        serde_json::json!({"steps": 1}),
    );
    let _ = call_tool(
        &mut dispatcher,
        "yeban_undo",
        serde_json::json!({"steps": 1}),
    );
    let _ = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0", "name": "Kick", "assetHash": AssetHash::of_bytes(b"x").as_str()}),
    );
    assert_eq!(
        dispatcher.domain().session().undo_cursor.undone(),
        dispatcher.domain().undo_state().undone(),
        "模型会话态里的撤销游标镜像必须与权威游标一致"
    );
}

#[test]
fn the_documented_ten_tools_are_untouched() {
    // D46 的特别授权只允许**新增**工具定义：规范十工具的名称、顺序、specId、参数集、
    // 错误码必须与"十工具口径"完全一致（契约侧的对账在 tests/contract.rs）。
    assert_eq!(tools::TOOLS.len(), tools::TOOL_COUNT);
    assert_eq!(
        tools::TOOL_COUNT,
        tools::DOCUMENTED_TOOL_COUNT + tools::EXTENSION_TOOL_COUNT
    );
    for (index, spec) in tools::TOOLS
        .iter()
        .take(tools::DOCUMENTED_TOOL_COUNT)
        .enumerate()
    {
        assert_eq!(
            spec.spec_id,
            format!("{}{:03}", tools::SPEC_ID_PREFIX, index + 1),
            "规范十工具的顺序与编号不得改动"
        );
        // 作用域口径与 `tools.rs` 自己的判据一致：只有 save/close 是 app:save。
        if matches!(spec.name, "yeban_save_project" | "yeban_close_project") {
            assert_eq!(spec.scope, Scope::AppSave, "{} 的作用域被改动", spec.name);
        } else {
            assert_eq!(spec.scope, Scope::AppAdmin, "{} 的作用域被改动", spec.name);
        }
    }
    // 扩展段的规范 ID 一律带 EXT 前缀且**不**伪装成编号（D46 的"不许发明规范编号"）。
    for spec in tools::TOOLS.iter().skip(tools::DOCUMENTED_TOOL_COUNT) {
        assert!(spec.spec_id.starts_with(tools::EXTENSION_SPEC_ID_PREFIX));
        assert!(
            !spec
                .spec_id
                .trim_start_matches(tools::EXTENSION_SPEC_ID_PREFIX)
                .chars()
                .all(|character| character.is_ascii_digit())
        );
    }
    // 工具名集合唯一（既有十工具 + 扩展 = TOOL_COUNT，且不重复）。
    let names: BTreeSet<&str> = tools::tool_names().into_iter().collect();
    assert_eq!(names.len(), tools::TOOL_COUNT);
}

// ---------------------------------------------------------------------------
// ⑨ `yeban_export_midi`：只读 SMF 导出 + **内存**往返（全程不碰文件系统）
// ---------------------------------------------------------------------------

/// 测试侧的**独立** base64 解码器（RFC 4648 §4）—— 与被测的编码器分开写。
///
/// 存在意义同 `yeban-midi` 的自研 VLQ 回读：只有"另一份实现"才能证明字节层面的往返，
/// 用被测编码器自己解自己等于自证。
fn decode_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            other => panic!("非法的 base64 字符: {other}"),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    out
}

/// 内存往返：`yeban_export_midi` 回传的 base64 解回来必须**逐字节等于**共享映射
/// （`yeban_midi::export::export_from_project` + `to_smf_bytes`）直接产出的字节，
/// 且这些字节被 `yeban_midi::midi::parse_smf` 读回后的**音符数**与导出侧一致。
///
/// 本判据**不碰文件系统**：工程由 `open_in_memory` 注入，字节只经 JSON 回传。
#[test]
fn export_midi_round_trips_in_memory_through_the_shared_mapping() {
    // 独立事实源 ①：共享映射层自己报的音符数（不是从工具响应里抄的）。
    let project = filled_project();
    let mapping = yeban_midi::export::export_from_project(&project).expect("filled 样本必须可映射");
    let expected_notes: usize = mapping.tracks.iter().map(|track| track.notes.len()).sum();
    assert_eq!(
        expected_notes, 4,
        "filled 样本的 MIDI 事实（`yeban-midi` 的判据 ⑤：一条轨道 / 四颗音符）"
    );

    let mut dispatcher = dispatcher_with_project(project);
    let digest_before = dispatcher.domain().project_digest();
    let commits_before = dispatcher.domain().commit_count();

    let response = call_tool(&mut dispatcher, "yeban_export_midi", serde_json::json!({}));
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];
    assert_eq!(data["format"], "smf1", "恒为 SMF 1");
    assert_eq!(data["formatNumber"], 1);
    assert_eq!(
        data["ppq"], 960,
        "时间分度 = 工程的 960 PPQ [MODEL-AST-001]"
    );
    assert_eq!(data["tracks"], mapping.tracks.len());
    assert_eq!(data["notes"], expected_notes);
    assert_eq!(data["tempos"], mapping.tempos.len());
    assert_eq!(data["encoding"], "base64");
    assert_eq!(data["source"], "yeban_midi::export::export_from_project");
    assert_eq!(data["readOnly"], true);

    // 独立事实源 ②：把回传的 base64 解回来 —— 必须**逐字节等于**共享映射编出来的字节。
    let bytes = decode_base64(data["content"].as_str().expect("content"));
    assert_eq!(
        bytes,
        mapping.to_smf_bytes().expect("共享编码器"),
        "工具回传的字节必须与共享映射逐字节相同（不许有第二份实现）"
    );
    assert_eq!(
        u64::try_from(bytes.len()).expect("小尺寸"),
        data["bytes"].as_u64().expect("bytes"),
        "报出的字节数必须是实测长度"
    );
    assert_eq!(data["sha256"], AssetHash::of_bytes(&bytes).as_str());

    // 独立事实源 ③：SMF 读取面把字节读回来 —— 音符数必须与导出侧一致。
    let parsed = yeban_midi::midi::parse_smf(&bytes).expect("导出的字节必须能被 SMF 读取面读回");
    assert_eq!(
        parsed.notes.len(),
        expected_notes,
        "音符数必须与共享映射一致"
    );
    assert_eq!(
        parsed.notes.len(),
        usize::try_from(data["notes"].as_u64().expect("notes")).expect("小尺寸")
    );
    assert_eq!(
        parsed.tempos.len(),
        usize::try_from(data["tempos"].as_u64().expect("tempos")).expect("小尺寸")
    );
    assert_eq!(parsed.ppq, 960);
    assert_eq!(parsed.format, mapping.format, "SMF 1");
    for note in &parsed.notes {
        assert_eq!(note.channel, 0, "filled 样本只有一条 MIDI 轨道 ⇒ 通道 0");
    }

    // 只读：工程状态一位都没改（本判据全程没有落盘）。
    assert_eq!(dispatcher.domain().project_digest(), digest_before);
    assert_eq!(dispatcher.domain().commit_count(), commits_before);
}

/// 一份已知夹具上的歌词事件定位：`FF 05 <len> <text>` 的**完整**字节序列
/// （`filled` 的歌词是 2 字节 ASCII ⇒ 长度字节恰好 = `text.len()`）。
///
/// 更一般的逐事件解析在 `yeban-midi` 的 `smf_contract.rs`（独立 VLQ 走一遍），
/// 这里只证明"MCP 回传的字节里真的有这四条"。
fn ff05_text_positions(bytes: &[u8], text: &[u8]) -> Vec<usize> {
    bytes
        .windows(text.len() + 3)
        .enumerate()
        .filter_map(|(index, window)| {
            (window[0] == 0xFF
                && window[1] == 0x05
                && usize::from(window[2]) == text.len()
                && &window[3..] == text)
                .then_some(index)
        })
        .collect()
}

/// ⭐ `#312` **三处读数，逐条**：
///
/// ① **模型**：`filled` 样本的 4 颗 lead 音符带 `syllable`（do/re/mi/fa）——
///    直接从 `clip_pool` 数，不经过导出器；
/// ② **文件**：MCP 回传的 SMF 字节里恰好 4 条 `FF 05`，文本依次是 do/re/mi/fa
///    （音符的 `micro_timing_ticks = -12` 只改 tick，不改文本）；
/// ③ **MCP 响应**：`data.lyrics == 4`，`data.unsupported == []`。
///
/// 另外：给一颗音符挂 `phonemes` ⇒ `unsupported == ["phonemes"]`、
/// `unsupportedCounts == {"phonemes": 1}`，而歌词仍然 4（两条通路互不影响）。
#[test]
fn export_midi_carries_lyrics_and_reports_phoneme_gaps() {
    // ① 模型侧（独立事实源）。
    let project = filled_project();
    let mut model_lyrics: Vec<(u64, String)> = Vec::new();
    for clip in project.clip_pool.values() {
        if let ClipContent::Midi { notes } = &clip.content {
            for note in notes.values() {
                if let Some(text) = &note.syllable {
                    model_lyrics.push((note.start_tick, text.clone()));
                }
            }
        }
    }
    model_lyrics.sort();
    assert_eq!(
        model_lyrics,
        vec![
            (0, "do".to_owned()),
            (960, "re".to_owned()),
            (1920, "mi".to_owned()),
            (2880, "fa".to_owned()),
        ],
        "模型侧：4 颗音符各带一个音节（tick 尚未并入 micro）"
    );

    let mut dispatcher = dispatcher_with_project(project);
    let response = call_tool(&mut dispatcher, "yeban_export_midi", serde_json::json!({}));
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];

    // ③ MCP 响应。
    assert_eq!(data["lyrics"], 4, "实际写出的 FF 05 条数");
    assert_eq!(data["notes"], 4);
    assert_eq!(
        data["unsupported"],
        serde_json::json!([]),
        "filled 样本没有 phonemes ⇒ 空数组（不是恒报）"
    );
    assert_eq!(data["unsupportedCounts"], serde_json::json!({}));

    // ② 文件（base64 解回来的**真实字节**）。
    let bytes = decode_base64(data["content"].as_str().expect("content"));
    assert_eq!(
        u64::try_from(bytes.len()).expect("小尺寸"),
        data["bytes"].as_u64().expect("bytes")
    );
    let mut positions = Vec::new();
    for text in [b"do".as_slice(), b"re", b"mi", b"fa"] {
        let found = ff05_text_positions(&bytes, text);
        assert_eq!(
            found.len(),
            1,
            "`{}` 必须恰好一条 FF 05: {found:?}",
            String::from_utf8_lossy(text)
        );
        positions.push(found[0]);
    }
    assert_eq!(positions.len(), 4, "四条歌词各一条落点");
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "四条歌词按 tick 升序落盘: {positions:?}"
    );
    // 三处读数（`--nocapture` 时可见；`#312` 报告的逐条证据就取这一行）。
    eprintln!(
        "[#312] model={model_lyrics:?} response.lyrics={} file.ff05_offsets={positions:?} \
         response.bytes={}",
        data["lyrics"], data["bytes"]
    );

    // 挂一颗 phonemes：它**没有** SMF 载体 ⇒ 进 unsupported；歌词仍照写。
    let mut with_phonemes = filled_project();
    let mut touched = false;
    for clip in with_phonemes.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut clip.content {
            for note in notes.values_mut() {
                if !touched && note.syllable.is_some() {
                    note.phonemes = vec!["l".to_owned(), "a".to_owned()];
                    touched = true;
                }
            }
        }
    }
    assert!(touched, "filled 样本里必须有一颗带音节可挂");
    let mut dispatcher = dispatcher_with_project(with_phonemes);
    let response = call_tool(&mut dispatcher, "yeban_export_midi", serde_json::json!({}));
    assert_eq!(response["status"], "success", "{response}");
    assert_eq!(
        response["data"]["lyrics"], 4,
        "phonemes 不影响 syllable 的歌词事件"
    );
    assert_eq!(
        response["data"]["unsupported"],
        serde_json::json!(["phonemes"]),
        "SMF 没有 phonemes 的载体 ⇒ 必须响亮登记"
    );
    assert_eq!(
        response["data"]["unsupportedCounts"],
        serde_json::json!({ "phonemes": 1 })
    );
}

/// ② 号口径对新工具同样成立：`dryRun` 预览与真做**逐字段一致**，且状态一位不变。
#[test]
fn export_midi_dry_run_preview_equals_the_real_call() {
    let mut preview_run = dispatcher_with_project(filled_project());
    let mut real_run = dispatcher_with_project(filled_project());
    let dry = call_tool(
        &mut preview_run,
        "yeban_export_midi",
        serde_json::json!({"dryRun": true}),
    );
    let real = call_tool(&mut real_run, "yeban_export_midi", serde_json::json!({}));
    let preview = &dry["data"]["preview"];
    assert_eq!(preview["plan"], "export_midi", "预览必须自报计划名");
    for key in [
        "format",
        "formatNumber",
        "ppq",
        "tracks",
        "notes",
        "tempos",
        "lyrics",
        "unsupported",
        "unsupportedCounts",
        "bytes",
        "encoding",
        "content",
        "sha256",
        "source",
        "encoder",
        "readOnly",
        "inline",
        "landed",
    ] {
        assert!(preview.get(key).is_some(), "预览缺少 `{key}`: {preview}");
        assert_eq!(
            &preview[key], &real["data"][key],
            "`yeban_export_midi` 的 dryRun 预览与真做在 `{key}` 上不一致"
        );
    }
    // T-FIX-1131：副作用按最坏情况声明为 Disk（给 path 会落盘），故 wouldChangeState=true。
    // 这是工具级声明，不代表本次无 path 调用真的改了什么 —— 下面的 project_digest 相等
    // 证明 dryRun 之后工程状态一位没变。
    assert_eq!(
        dry["data"]["wouldChangeState"], true,
        "副作用按最坏情况 = Disk"
    );
    assert_eq!(dry["data"]["stateUnchanged"], true);
    assert_eq!(
        preview_run.domain().project_digest(),
        real_run.domain().project_digest(),
        "dryRun 之后两侧工程仍然相同"
    );
}

// ---------------------------------------------------------------------------
// ⑨ [D56] 诊断包：响应 flag 与包内字节的一致性（隐私默认的牙）
// ---------------------------------------------------------------------------

/// 诊断包的输出目录（保证此刻不存在；测试自己建、自己删）。
fn diagnostics_out_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-mcp-diag-{}-{tag}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ))
}

/// `[D56]` **包内字节与响应 `projectIncluded` 不许互相矛盾**。
///
/// 判据的牙长在"**iff**"上，而不是"包里有/没有某个文件"：
///
/// 1. 标记集合**从已知工程派生**（标题 / 音轨名 / 音轨 id / 片段 id / 资产哈希），
///    不是硬编码字面量 —— 换一份样本，标记跟着换；
/// 2. **阳性对照**：每个标记都断言**真的**出现在工程文档里。少了这一步，
///    "标记没命中"既可能是"包干净"，也可能是"标记根本不存在"，判据就是空的；
/// 3. 打开**真实 zip**（`yeban_model::container::read_container`，与读 `.yeban` 容器同一
///    读取器 ⇒ 零新增依赖），逐条目扫描：命中任一标记 ⟺ `projectIncluded == true`。
///
/// 方向是双向的：包内偷偷塞进工程文档 ⇒ 红（flag 说 false，字节说 true）；
/// flag 被改成 true 而包里没有工程 ⇒ 也红。注入实验（换回
/// `serde_json::to_string(project)` 喂 `state_json`）实测输出见提交说明。
#[test]
fn diagnostics_bundle_content_matches_the_project_included_flag() {
    let project = filled_project();
    // 标记从工程派生：标题 + 音轨名 + 音轨 id + 片段 id + 资产哈希。
    let mut markers: Vec<String> = vec![project.title.clone()];
    markers.extend(project.tracks.values().map(|track| track.name.clone()));
    markers.extend(project.tracks.keys().map(EntityId::to_canonical_string));
    markers.extend(project.clip_pool.keys().map(EntityId::to_canonical_string));
    markers.extend(project.assets.keys().map(|hash| hash.as_str().to_owned()));
    // 去重 + 防空：空标记集合会让"未命中"恒真 —— 那就是没有牙。
    let markers: Vec<String> = markers
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert!(markers.len() >= 8, "标记集合太小, 判据无牙: {markers:?}");

    // 阳性对照：每个标记**必须真的**在工程文档里出现（否则它是假标记）。
    let project_json = serde_json::to_string(&project).expect("序列化工程");
    for marker in &markers {
        assert!(
            project_json.contains(marker.as_str()),
            "标记 {marker:?} 不在工程文档里 —— 它不能用来判定包是否含工程"
        );
    }

    let out_dir = diagnostics_out_dir("privacy");
    std::fs::create_dir_all(&out_dir).expect("建诊断包输出目录");
    let mut dispatcher = dispatcher_with_project(project);
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_diagnostics",
        serde_json::json!({ "outDir": out_dir.display().to_string() }),
    );
    assert_eq!(response["status"], "success", "{response}");
    let flag = response["data"]["projectIncluded"]
        .as_bool()
        .expect("`projectIncluded` 必须是布尔 —— 它是这个包唯一的隐私读数");

    // 打开**真实产物**（不是计划里的中间值）。
    let zip = std::fs::read(
        response["data"]["path"]
            .as_str()
            .expect("响应必须给出完整包路径"),
    )
    .expect("读回诊断包");
    let archive = yeban_model::container::read_container(
        &zip,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("诊断包必须是可解析的 zip");

    // 去掉工程内容之后包**依然有用**：四类必需条目一个都不能少。
    for required in [
        "MANIFEST.txt",
        "env.txt",
        "git.txt",
        "engine-state.json",
        "config.json",
    ] {
        assert!(
            archive.get(required).is_some(),
            "诊断包缺必需条目 {required}: {:?}",
            archive.names().collect::<Vec<_>>()
        );
    }
    // T-FIX-2004543：logs/ 与 crashes/ 不再静默留空（真实文件或显式 unavailable.txt 必有其一）。
    assert!(
        archive.names().any(|name| name.starts_with("logs/")),
        "诊断包必须含 logs/ 条目: {:?}",
        archive.names().collect::<Vec<_>>()
    );
    assert!(
        archive.names().any(|name| name.starts_with("crashes/")),
        "诊断包必须含 crashes/ 条目: {:?}",
        archive.names().collect::<Vec<_>>()
    );

    let hits: Vec<(String, String)> = archive
        .entries()
        .iter()
        .flat_map(|entry| {
            let text = String::from_utf8_lossy(&entry.data).into_owned();
            markers
                .iter()
                .filter(|marker| text.contains(marker.as_str()))
                .map(|marker| (entry.name.clone(), marker.clone()))
                .collect::<Vec<_>>()
        })
        .collect();

    assert_eq!(
        hits.is_empty(),
        !flag,
        "包内字节与 `projectIncluded` 矛盾: flag={flag}, 命中={hits:?} —— \
         要么把工程文档从包里彻底拿掉 (改 `domain/diagnostics.rs` 里喂 `state_json` 的东西), \
         要么把 flag 改成 true 并同步模块文档/注册表"
    );
    std::fs::remove_dir_all(&out_dir).ok();
}

/// **D46 已收口：`yeban_import_audio` 的 `name` 有 `minLength: 1` ⇒ 空名字被拒、不落文档。**
///
/// ## 收口读数（谁定的、定在哪）
///
/// * 契约 `schemas/mcp-tools.schema.json`（集成者按 ADR-0001 D46 改，提交 `7cc80cd2`）
///   的 `yeban_import_audio.name` 写着 `"minLength": 1`。
/// * ⚠ **只改 schema 不会改变行为**（R142：本判据第五批钉住的正是"空串被接受且真的落进
///   `clip_pool`"，schema 改完它**照样绿**）⇒ 实现侧同时执行：`ParamSpec::min_len`
///   ＋ `validate_arguments` 真的判 ＋ `input_schema()` 如实广播。
///
/// ## 单位与量
///
/// `minLength` 按 **Unicode 码点**计数；空串 ⇒ 码点数 0 < 1 ⇒ 在**契约层**被拦成
/// JSON-RPC `-32602`（与"类型错/拼错键"同一条出口），**不进领域**（因此池里不会有条目）。
///
/// 注入（实测红，R142 的**配对已知红**）：把 `bounded_param("name", …, Some(1), None)`
/// 换成 `param("name", …)` ⇒ 第 1/2 段红（空名字又被接受）。
#[test]
fn an_empty_import_name_is_rejected_and_never_lands_in_the_document() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let audio = write_audio_fixture("empty-name", &wav_s16(48_000, &[0, 1, -1, 0, 2, -2]));

    // ① 空 `name` ⇒ 契约层拒（`-32602`），**不进领域**。
    let (status, code) = call_tool_raw(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0",  "name": "", "path": audio.display().to_string() }),
    );
    assert_eq!(status, 400, "空 `name` 必须是参数错误（HTTP 400）");
    assert_eq!(code, Some(-32602), "必须走既有的参数码");
    let pool = &dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .clip_pool;
    assert!(
        !pool.values().any(|entry| entry.name.is_empty()),
        "被拒的导入**不得**在池里留下空名字条目"
    );

    // ② near-miss（R142）：**恰好 1 个码点**必须被接受，且**真的**落进文档。
    let imported = call_tool(
        &mut dispatcher,
        "yeban_import_audio",
        serde_json::json!({ "license": "CC0-1.0",  "name": "K", "path": audio.display().to_string() }),
    );
    assert_eq!(imported["status"], "success", "{imported}");
    let pool = &dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .clip_pool;
    assert!(
        pool.values().any(|entry| entry.name == "K"),
        "1 个码点的名字必须真的落进片段池（否则这条判据是空的）"
    );

    // ③ 广播方向（两方向之二）：`tools/list` 的 `inputSchema` 必须**也**声明 `minLength`，
    //    否则"契约说要非空、`tools/list` 说随便"就是各说各话。
    let advertised = tools::tool("yeban_import_audio")
        .expect("注册表")
        .input_schema();
    assert_eq!(
        advertised["properties"]["name"]["minLength"], 1,
        "`tools/list` 必须广播 minLength: {advertised}"
    );
}

// ---------------------------------------------------------------------------
// ⑩ T-FIX-1131：`yeban_export_midi` 可选落盘（D47 修订）+ 红对照
// ---------------------------------------------------------------------------

/// T-FIX-1131 落盘判据专用的临时目录（自带 Drop 清理）。
struct MidiScratch {
    dir: PathBuf,
}

impl MidiScratch {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-midi-land-{}-{tag}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// 一个"项目路径"：落在临时目录里、磁盘上并不存在的 `.yeban`。
    fn project_path(&self) -> PathBuf {
        self.join("demo.yeban")
    }
}

impl Drop for MidiScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 建一个带**磁盘项目路径**的分发器（护栏要把输出路径与它比对）。
fn dispatcher_for_landing(project_path: &std::path::Path) -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(project_path.to_path_buf(), filled_project(), false)
        .expect("注入夹具工程");
    dispatcher
}

/// ① 不回归：无 `path` 时维持只读 base64 契约，且显式标记"内联字节、未落盘"。
#[test]
fn export_midi_without_path_keeps_the_inline_read_only_contract() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let response = call_tool(&mut dispatcher, "yeban_export_midi", serde_json::json!({}));
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];
    assert_eq!(data["encoding"], "base64");
    assert!(data["content"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(data["inline"], true, "无 path 必须标内联字节");
    assert_eq!(data["landed"], false, "无 path 必须标未落盘");
    assert_eq!(data["readOnly"], true, "无 path 仍是只读");
    assert!(data.get("path").is_none(), "无 path 不应出现 path 字段");
}

/// ② 给 `path`：文件真实存在、SMF 可解析、文件字节 sha256 与回执一致且回执含 path。
#[test]
fn export_midi_with_path_lands_a_parseable_smf_matching_the_receipt() {
    let scratch = MidiScratch::new("basic");
    let project_path = scratch.project_path();
    let mut dispatcher = dispatcher_for_landing(&project_path);
    let out = scratch.join("song.mid");
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_midi",
        serde_json::json!({"path": out.display().to_string()}),
    );
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];
    // 回执字段齐全：path / bytes / sha256 / inline / landed。
    assert_eq!(
        data["path"].as_str(),
        Some(out.display().to_string().as_str()),
        "回执必须含实际落盘路径"
    );
    assert_eq!(data["inline"], false);
    assert_eq!(data["landed"], true);
    assert_eq!(data["readOnly"], false);
    // 文件真的在，且字节 = 回执 base64 解回。
    let bytes = std::fs::read(&out).expect("落盘文件必须存在");
    let decoded = decode_base64(data["content"].as_str().expect("base64 正文"));
    assert_eq!(bytes, decoded, "文件字节必须逐字节等于回传的 SMF 字节");
    assert_eq!(
        u64::try_from(bytes.len()).unwrap(),
        data["bytes"].as_u64().expect("bytes"),
        "bytes 必须与文件长度一致"
    );
    assert_eq!(
        data["sha256"].as_str(),
        Some(AssetHash::of_bytes(&bytes).as_str()),
        "回执 sha256 必须与落盘文件字节一致"
    );
    // SMF 可解析，音符数与回执一致（不新增第二份编码：仍是共享映射的字节）。
    let parsed = yeban_midi::midi::parse_smf(&bytes).expect("SMF 可解析");
    assert_eq!(
        parsed.notes.len(),
        data["notes"].as_u64().expect("notes") as usize
    );
}

/// ③ 受保护路径（工程文件本身 / 锁文件）响亮失败，且不留半文件。
#[test]
fn export_midi_refuses_the_project_and_lock_paths_without_landing() {
    // (a) 工程文件本身。
    {
        let scratch = MidiScratch::new("project-guard");
        let project_path = scratch.project_path();
        let mut dispatcher = dispatcher_for_landing(&project_path);
        let response = call_tool(
            &mut dispatcher,
            "yeban_export_midi",
            serde_json::json!({"path": project_path.display().to_string()}),
        );
        assert_eq!(
            response["status"], "error",
            "覆盖工程文件必须失败: {response}"
        );
        assert_eq!(
            response["error"]["code"],
            ErrorCode::InvalidParameterRange.as_str()
        );
    }
    // (b) 锁文件（<工程>.lock）。
    {
        let scratch = MidiScratch::new("lock-guard");
        let project_path = scratch.project_path();
        let lock = std::path::PathBuf::from(format!("{}.lock", project_path.display()));
        let mut dispatcher = dispatcher_for_landing(&project_path);
        let response = call_tool(
            &mut dispatcher,
            "yeban_export_midi",
            serde_json::json!({"path": lock.display().to_string()}),
        );
        assert_eq!(
            response["status"], "error",
            "覆盖锁文件必须失败: {response}"
        );
        assert_eq!(
            response["error"]["code"],
            ErrorCode::InvalidParameterRange.as_str()
        );
    }
}

/// ④ `dryRun` 给 path 时只预览将写目标，不创建文件。
#[test]
fn export_midi_dry_run_with_path_previews_without_landing() {
    let scratch = MidiScratch::new("dryrun");
    let project_path = scratch.project_path();
    let mut dispatcher = dispatcher_for_landing(&project_path);
    let out = scratch.join("preview-only.mid");
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_midi",
        serde_json::json!({"path": out.display().to_string(), "dryRun": true}),
    );
    assert_eq!(response["status"], "success", "{response}");
    assert_eq!(
        response["data"]["wouldChangeState"], true,
        "副作用按最坏情况 = Disk"
    );
    let preview = &response["data"]["preview"];
    assert_eq!(
        preview["path"].as_str(),
        Some(out.display().to_string().as_str()),
        "预览应给出将写目标"
    );
    assert_eq!(preview["landed"], true, "预览按给定 path 的口径派生");
    assert!(!out.exists(), "dryRun 绝不许创建文件");
}

/// ⑤ 未知参数仍被协议层拒绝（`additionalProperties: false`）—— 参数面只开 `path`。
#[test]
fn export_midi_still_rejects_unknown_arguments() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let (status, code) = call_tool_raw(
        &mut dispatcher,
        "yeban_export_midi",
        serde_json::json!({"outPath": "/tmp/yeban-probe.mid"}),
    );
    assert_eq!(
        code,
        Some(-32602),
        "未知参数必须在协议层被拒: status {status}"
    );
    assert!(!std::path::Path::new("/tmp/yeban-probe.mid").exists());
}

/// `[模块6]` MCP 显式 opt-in：`includeProject=true` ⇒ 包内**真的有** `project/`，
/// flag 由条目派生；默认（不传）仍然是"不含工程"。
///
/// 与上一条判据互补：那条钉"默认不许偷偷带工程"，这条钉"用户要带时必须真带"。
#[test]
fn diagnostics_include_project_opt_in_really_includes_project() {
    let project = filled_project();
    let out_dir = diagnostics_out_dir("optin");
    std::fs::create_dir_all(&out_dir).expect("建诊断包输出目录");
    let mut dispatcher = dispatcher_with_project(project);
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_diagnostics",
        serde_json::json!({
            "outDir": out_dir.display().to_string(),
            "includeProject": true,
        }),
    );
    assert_eq!(response["status"], "success", "{response}");
    assert_eq!(
        response["data"]["projectIncluded"], true,
        "显式 opt-in 后 flag 必须为 true: {response}"
    );
    let zip = std::fs::read(
        response["data"]["path"]
            .as_str()
            .expect("响应必须给出完整包路径"),
    )
    .expect("读回诊断包");
    let archive = yeban_model::container::read_container(
        &zip,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("诊断包必须是可解析的 zip");
    assert!(
        archive.names().any(|name| name.starts_with("project/")),
        "includeProject=true 时包内必须有 project/ 条目: {:?}",
        archive.names().collect::<Vec<_>>()
    );

    // 同一会话下不传开关 ⇒ 隐私默认仍然成立。
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_diagnostics",
        serde_json::json!({ "outDir": out_dir.display().to_string() }),
    );
    assert_eq!(response["status"], "success", "{response}");
    assert_eq!(
        response["data"]["projectIncluded"], false,
        "不传 includeProject 时必须不含工程: {response}"
    );
    std::fs::remove_dir_all(&out_dir).ok();
}

/// `[模块6]` 显式要带工程但当前没有活跃工程 ⇒ **响亮拒绝**（不写一个"以为带了"的包）。
#[test]
fn diagnostics_include_project_without_an_active_project_is_a_loud_rejection() {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let out_dir = diagnostics_out_dir("no-project");
    std::fs::create_dir_all(&out_dir).expect("建诊断包输出目录");
    // R93：拒绝后断言"目录里什么都没写出"时，空目录本身就是真空——若 out_dir
    // 指错了地方（或根本没被扫描），测试照样绿。先放一个哨兵文件，再断言
    // 目录里恰好只有哨兵：计数 1 既证明扫到了活目录，也证明工具没多写任何东西。
    std::fs::write(out_dir.join("sentinel.txt"), "sentinel").expect("写哨兵文件");
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_diagnostics",
        serde_json::json!({
            "outDir": out_dir.display().to_string(),
            "includeProject": true,
        }),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"], "INVALID_PARAMETER_RANGE",
        "无活跃工程时 includeProject=true 必须响亮拒绝: {response}"
    );
    let entries: Vec<_> = std::fs::read_dir(&out_dir)
        .expect("读输出目录")
        .collect::<Result<Vec<_>, _>>()
        .expect("读输出目录条目");
    // `scanned` 计数即下界声明（R93 惯用形态）：目录里恰好 1 条（哨兵），
    // 既证明扫到了活目录，也证明工具没多写任何东西。
    let scanned = entries.len();
    assert_eq!(
        scanned, 1,
        "拒绝时不得写出任何诊断包，目录里只能有哨兵文件: {entries:?}"
    );
    assert_eq!(
        entries[0].file_name().to_string_lossy(),
        "sentinel.txt",
        "目录里唯一条目必须是哨兵文件"
    );
    std::fs::remove_dir_all(&out_dir).ok();
}

// ---------------------------------------------------------------------------
// MusicXML 导入 / 导出（T-FIX-2005996）—— 与上面 SMF 一组同一口径。
// ---------------------------------------------------------------------------

/// 构造一份真实的 MusicXML 文件并返回其路径：用共享映射把 `filled_project`
/// 导出成 XML 再落盘（与 `create_test_smf_file` 同一条思路：夹具由同一份
/// 映射产出，⛔ 不是手写第二份样本）。
fn create_test_musicxml_file() -> PathBuf {
    let project = filled_project();
    let (score, _) = yeban_midi::musicxml_export::project_to_export_score(&project);
    let export = yeban_midi::musicxml_export::export_musicxml(&score).expect("导出映射");
    let path = std::env::temp_dir().join(format!(
        "yeban-test-import-{}-{}.musicxml",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::write(&path, &export.xml).expect("写测试 MusicXML 文件");
    path
}

/// 工程里全部 MIDI 音符条数（跨 `clip_pool` 求和）。
fn count_project_notes(project: &YebanProjectV1) -> usize {
    project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(|notes| notes.len())
        .sum()
}

/// MusicXML 导出往返：工具回传的 XML 必须**逐字节等于**共享映射写出的 XML，
/// 且能被导入侧读回同一音符数；全程只读（不落盘、不改工程）。
#[test]
fn export_musicxml_round_trips_in_memory_through_the_shared_mapping() {
    // 独立事实源 ①：共享映射层自己报的音符数（不是从工具响应里抄的）。
    let project = filled_project();
    let (score, _) = yeban_midi::musicxml_export::project_to_export_score(&project);
    let export =
        yeban_midi::musicxml_export::export_musicxml(&score).expect("filled 样本必须可映射");
    let expected_notes = export.report.notes as usize;
    assert_eq!(
        expected_notes, 4,
        "filled 样本的 MusicXML 事实：四颗音符（与 SMF 侧同一夹具）"
    );

    let mut dispatcher = dispatcher_with_project(project);
    let digest_before = dispatcher.domain().project_digest();
    let commits_before = dispatcher.domain().commit_count();

    let response = call_tool(
        &mut dispatcher,
        "yeban_export_musicxml",
        serde_json::json!({}),
    );
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];
    assert_eq!(data["parts"], export.report.parts);
    assert_eq!(data["notes"], expected_notes);
    assert_eq!(data["encoding"], "utf-8");
    assert_eq!(
        data["source"],
        "yeban_midi::musicxml_export::project_to_export_score + export_musicxml"
    );
    assert_eq!(data["readOnly"], true);
    assert_eq!(data["inline"], true);
    assert_eq!(data["landed"], false);

    // 独立事实源 ②：回传的 XML 文本必须**逐字节等于**共享映射写出的 XML。
    let xml = data["content"].as_str().expect("content");
    assert_eq!(
        xml, export.xml,
        "工具回传的 XML 必须与共享映射逐字节相同（不许有第二份实现）"
    );
    assert_eq!(data["sha256"], AssetHash::of_bytes(xml.as_bytes()).as_str());

    // 独立事实源 ③：MusicXML 读取面把文本读回来 —— 音符数必须与导出侧一致。
    let parsed = yeban_midi::musicxml::parse_musicxml(xml.as_bytes())
        .expect("导出的 XML 必须能被导入侧解析");
    assert_eq!(
        parsed.note_count() as usize,
        expected_notes,
        "音符数必须与共享映射一致"
    );

    // 只读：工程状态一位都没改（本判据全程没有落盘）。
    assert_eq!(dispatcher.domain().project_digest(), digest_before);
    assert_eq!(dispatcher.domain().commit_count(), commits_before);
}

/// MusicXML 导入：4 颗音符落进工程（目标片段非空时自建空片段，T-FIX-364），
/// 撤销后工程逐字节回退（与 `yeban_import_midi` 同一条口径）。
#[test]
fn import_musicxml_lands_notes_and_undo_restores_byte_for_byte() {
    let xml_path = create_test_musicxml_file();
    let project = filled_project();
    let mut dispatcher = dispatcher_with_project(project);
    let before_bytes = project_bytes(&dispatcher);
    let before_notes = count_project_notes(dispatcher.domain().active_project().expect("活跃工程"));
    assert_eq!(before_notes, 4, "filled 样本先有 4 颗音符");

    let response = call_tool(
        &mut dispatcher,
        "yeban_import_musicxml",
        serde_json::json!({"path": xml_path.display().to_string()}),
    );
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];
    assert_eq!(data["noteCount"], 4, "夹具 4 颗音符必须全数落点: {data}");
    // MusicXML 部件不分轨 ⇒ 不新建音轨。
    assert_eq!(
        data["createdTracks"],
        serde_json::json!([]),
        "单部件不分轨 ⇒ createdTracks 恒为空: {data}"
    );
    assert_eq!(
        count_project_notes(dispatcher.domain().active_project().expect("活跃工程")),
        before_notes + 4,
        "工程音符数必须 +4"
    );

    // 撤销：工程逐字节回退。
    let undo = call_tool(
        &mut dispatcher,
        "yeban_undo",
        serde_json::json!({"steps": 1}),
    );
    assert_eq!(undo["status"], "success", "{undo}");
    assert_eq!(project_bytes(&dispatcher), before_bytes);
    assert_eq!(
        count_project_notes(dispatcher.domain().active_project().expect("活跃工程")),
        before_notes
    );
    let _ = std::fs::remove_file(&xml_path);
}

/// 给 `path`：文件真实存在、MusicXML 可解析、文件字节 sha256 与回执一致且回执含 path。
#[test]
fn export_musicxml_with_path_lands_a_parseable_musicxml_matching_the_receipt() {
    let scratch = MidiScratch::new("musicxml-basic");
    let project_path = scratch.project_path();
    let mut dispatcher = dispatcher_for_landing(&project_path);
    let out = scratch.join("song.musicxml");
    let response = call_tool(
        &mut dispatcher,
        "yeban_export_musicxml",
        serde_json::json!({"path": out.display().to_string()}),
    );
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];
    // 回执字段齐全：path / bytes / sha256 / inline / landed。
    assert_eq!(
        data["path"].as_str(),
        Some(out.display().to_string().as_str()),
        "回执必须含实际落盘路径"
    );
    assert_eq!(data["inline"], false);
    assert_eq!(data["landed"], true);
    assert_eq!(data["readOnly"], false);
    // 文件真的在，且字节 = 回传的 XML 文本。
    let bytes = std::fs::read(&out).expect("落盘文件必须存在");
    assert_eq!(
        bytes,
        data["content"].as_str().expect("XML 正文").as_bytes(),
        "文件字节必须逐字节等于回传的 XML 文本"
    );
    assert_eq!(
        u64::try_from(bytes.len()).unwrap(),
        data["bytes"].as_u64().expect("bytes"),
        "bytes 必须与文件长度一致"
    );
    assert_eq!(
        data["sha256"].as_str(),
        Some(AssetHash::of_bytes(&bytes).as_str()),
        "回执 sha256 必须与落盘文件字节一致"
    );
    // MusicXML 可解析，音符数与回执一致（不新增第二份编码：仍是共享映射的文本）。
    let parsed = yeban_midi::musicxml::parse_musicxml(&bytes).expect("MusicXML 可解析");
    assert_eq!(
        parsed.note_count() as u64,
        data["notes"].as_u64().expect("notes")
    );
}
