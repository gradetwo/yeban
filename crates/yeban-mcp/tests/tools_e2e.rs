//! **端到端判据**：Intent 工具在真实文件系统上真的做事 [MCP-TOOL-001..010 + D45/D46 扩展]。
//!
//! 这个文件是"从 `-32005 NOT_IMPLEMENTED` 变成真的做事"的**判决书**。
//! 每一条判据都尽量按"能变红"的方式写：用一个可以被注入破坏的量（字节、计数、
//! 错误码集合）而不是"函数返回了 `Ok`"。
//!
//! ## 与 `src/` 内单元判据的分工
//!
//! - `src/domain/**` 的单元判据测**单个规划器**（确定性身份、环路判定、发声数……）；
//! - 本文件测**整条管线 + 真实文件系统**：JSON-RPC 入口 → 鉴权 → scope →
//!   `dryRun`/幂等 → 领域执行 → 磁盘字节。
//!
//! ## 临时目录纪律
//!
//! 全部落在 `std::env::temp_dir()/<唯一子目录>`，且 [`Scratch`] 的 `Drop`
//! 负责把目录（含只读目录）恢复权限并删除 —— **绝不污染仓库**
//! （`docs/DEVELOPMENT_LEDGER.md` L16）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::jsonrpc::ErrorObject;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::{ErrorCode, TOOLS};
use yeban_model::{AutomationPoint, AutomationTarget, EntityId, MacroMapping, YebanProjectV1};

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

/// 进程内唯一序号（避免同一纳秒内两个测试撞名）。
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// 一个临时目录，`Drop` 时清理（含被改成只读的情况）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-e2e-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn text(&self, name: &str) -> String {
        self.join(name).display().to_string()
    }

    /// 写一份**真容器**工程文件（`ADR-0001 D43`：容器是唯一工程格式）。
    ///
    /// 旧夹具写裸 JSON，那条读路径已随 D43 删除 —— 本夹具现在与生产写出路径
    /// （`store::container_bytes`）同形：`project.json` + 空 `history.dag`。
    /// 返回 `(路径, 容器字节)`。
    fn write_project(&self, name: &str) -> (PathBuf, Vec<u8>) {
        let project = yeban_model::samples::filled_project();
        let history = serde_json::to_vec(&yeban_model::CommitGraph::new()).expect("空图谱 JSON");
        let assets: BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
            .into_iter()
            .collect();
        let bytes = yeban_model::container::write_project_container(&project, &history, &assets)
            .expect("写真容器");
        let path = self.join(name);
        fs::write(&path, &bytes).expect("写容器工程");
        (path, bytes)
    }
}

/// 工程 → **真容器**字节（`project.json` + 空 `history.dag`，无资产）。
fn container_fixture(project: &YebanProjectV1) -> Vec<u8> {
    let history = serde_json::to_vec(&yeban_model::CommitGraph::new()).expect("空图谱 JSON");
    // 工程引用了音频资产时，容器必须带真实字节：保存守卫（T-FIX-500）要求
    // 元数据与 CAS 字节两边都在，缺字节的容器打开后一保存就被响亮拒绝。
    let assets: BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
        .into_iter()
        .filter(|(hash, _)| project.assets.contains_key(hash))
        .collect();
    yeban_model::container::write_project_container(project, &history, &assets).expect("写真容器")
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // 只读目录必须先恢复权限才能删掉自己。
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// 测试用分发器（全量 scope、生产模式、固定时钟）。
fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

/// 走 `tools/call`，返回 `(http 状态, JSON-RPC 层结果)`。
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

/// 走 `tools/call` 并断言这是**带内** `ToolResponse`（成功或领域失败）。
fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let (status, outcome) = call_raw(dispatcher, auth, name, arguments);
    assert_eq!(
        status, 200,
        "{name} 必须是带内结果（领域失败也走 ToolResponse）"
    );
    outcome.unwrap_or_else(|error| panic!("{name} 不该有 JSON-RPC 层错误: {error:?}"))
}

/// 断言带内 `ToolResponse` 是某个契约错误码。
fn assert_domain_error(value: &Value, expected: &str, context: &str) {
    assert_eq!(value["status"], "error", "{context}: {value}");
    assert_eq!(value["error"]["code"], expected, "{context}: {value}");
    assert!(
        ErrorCode::SCHEMA_CONTRACT
            .iter()
            .any(|code| code.as_str() == expected),
        "{context}: {expected} 不在契约 enum 里"
    );
}

/// SHA-256 十六进制摘要（复用 `yeban-model` 的 CAS 哈希）。
fn digest(text: &str) -> String {
    yeban_model::AssetHash::of_bytes(text.as_bytes())
        .as_str()
        .to_owned()
}

/// 提案里**领域 op 本体**的列表（剥掉每提案唯一的 `origin` 信封）。
///
/// `origin.McpProposal.proposal_id` 按定义必须逐提案不同（两条提案不能抢同一条
/// 隔离分支），因此"同一请求同一载荷"要比较的是 op 本体。
fn op_bodies(proposal: &Value) -> Vec<Value> {
    proposal["ops"]
        .as_array()
        .expect("ops 必须是数组")
        .iter()
        .map(|entry| entry["op"].clone())
        .collect()
}

/// 工程的规范化文本（用于"逐字节相同"的断言）。
fn project_bytes(dispatcher: &Dispatcher) -> String {
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let mut text = serde_json::to_string_pretty(project).expect("序列化");
    text.push('\n');
    text
}

/// 扮演"**另一个打开者**"：真的对 `<工程>.lock` 施加排他 OS 建议锁。
///
/// 用 `std::fs::File::try_lock`（stable 1.89.0；Unix = `flock(2)`，Windows =
/// `LockFileEx`）而不是"写一个锁文件" —— 后者在新语义下是**崩溃遗留**，
/// 必须能被接管（见 `opening_a_locked_project_is_project_locked_and_leaves_it_alone`）。
///
/// 返回的 `File` 必须活到断言结束：`Drop`（关闭 fd）就是释放建议锁。
fn hold_exclusive_advisory_lock(lock: &Path) -> fs::File {
    if let Some(parent) = lock.parent() {
        fs::create_dir_all(parent).expect("建锁文件父目录");
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)
        .expect("打开锁文件");
    // 元数据只是给人看的（持有者 PID），判定完全靠建议锁。
    let metadata = format!(
        "{{\"pid\": {}, \"lock_mode\": \"ExclusiveWrite\"}}\n",
        std::process::id()
    );
    let mut writer = &file;
    use std::io::Write as _;
    writer.write_all(metadata.as_bytes()).expect("写锁元数据");
    file.try_lock().expect("另一个打开者必须拿到排他建议锁");
    file
}

/// 打开一份最新写入的工程，返回 `(路径, 打开响应)`。
fn open(scratch: &Scratch, dispatcher: &mut Dispatcher, auth: &str) -> (PathBuf, Value) {
    let (path, _bytes) = scratch.write_project("demo.yeban");
    let opened = call(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(opened["data"]["opened"], true);
    (path, opened)
}

/// 把**任意**一份工程写成真容器并返回路径（用于构造"缺件"这类负样本）。
fn write_project_of(scratch: &Scratch, name: &str, project: &YebanProjectV1) -> PathBuf {
    let path = scratch.join(name);
    fs::write(&path, container_fixture(project)).expect("写容器工程");
    path
}

/// 一份**合法但没有可用配器材料**的工程：只剩音频条目，指向被删条目的摆放一并删掉。
///
/// 它必须能通过 `open` 的 `validate()`，否则测的就不是"缺材料"而是"工程坏了"。
fn project_without_midi_material() -> YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    project
        .clip_pool
        .retain(|_, entry| entry.content.notes().is_none());
    let remaining: Vec<yeban_model::EntityId> = project.clip_pool.keys().copied().collect();
    for track in project.tracks.values_mut() {
        track
            .clips
            .retain(|_, placement| remaining.contains(&placement.clip_id));
    }
    project.validate().expect("负样本自身必须合法");
    project
}

/// 合并之后，某章节**第一个**声部片段（`BTreeMap` 键序）的排序音高表。
fn generated_pitches(dispatcher: &Dispatcher, prefix: &str) -> Vec<u8> {
    let project = dispatcher.domain().active_project().expect("工程");
    let mut pitches: Vec<u8> = project
        .clip_pool
        .values()
        .filter(|entry| entry.name.starts_with(prefix))
        .find_map(|entry| entry.content.notes())
        .map(|notes| notes.values().map(|note| note.pitch).collect())
        .unwrap_or_default();
    pitches.sort_unstable();
    pitches
}

/// 取一个带宏的音轨身份。
fn macro_track(dispatcher: &Dispatcher) -> String {
    dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| !track.macros.is_empty())
        .expect("带宏的音轨")
        .id
        .to_canonical_string()
}

/// 某目标泳道的全部点，按 tick 升序（`BTreeMap` 按点 id 排序，不是 tick）。
fn lane_points(project: &YebanProjectV1, target: AutomationTarget) -> Vec<AutomationPoint> {
    let mut points: Vec<AutomationPoint> = project
        .automation_lane(&target)
        .map(|lane| lane.points.values().copied().collect())
        .unwrap_or_default();
    points.sort_by_key(|point| point.tick);
    points
}

/// 创建一条提案，返回 `proposalId`。
fn propose_macro(dispatcher: &mut Dispatcher, auth: &str, track: &str, value: f64) -> String {
    let created = call(
        dispatcher,
        auth,
        "yeban_set_macro",
        json!({ "trackId": track, "macroIndex": 0, "value": value }),
    );
    assert_eq!(created["status"], "success", "{created}");
    created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned()
}

// ---------------------------------------------------------------------------
// 判据 ①：dryRun 真的不改状态
// ---------------------------------------------------------------------------

#[test]
fn dry_run_leaves_the_project_bytes_and_commit_count_untouched() {
    let scratch = Scratch::new("dryrun");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let clip = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();

    let cases: Vec<(&str, Value)> = vec![
        (
            "yeban_save_project",
            json!({ "force": true, "dryRun": true }),
        ),
        ("yeban_close_project", json!({ "dryRun": true })),
        ("yeban_query_project", json!({ "limit": 4, "dryRun": true })),
        (
            "yeban_propose_section",
            json!({ "sectionName": "Chorus", "stylePreset": "synthwave", "bars": 8, "dryRun": true }),
        ),
        (
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": clip,
                "ops": [{"kind": "add", "note": {"startTick": 7680, "pitch": 72, "durationTicks": 480}}],
                "dryRun": true
            }),
        ),
        (
            "yeban_set_macro",
            json!({ "trackId": track, "macroIndex": 0, "value": 0.9, "dryRun": true }),
        ),
        (
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48000, "dryRun": true }),
        ),
    ];

    for (name, arguments) in cases {
        let bytes_before = project_bytes(&dispatcher);
        let digest_before = digest(&bytes_before);
        let commits_before = dispatcher.domain().commit_count();
        let proposals_before = dispatcher.domain().proposal_count();

        let (status, outcome) = call_raw(&mut dispatcher, &auth, name, arguments);
        assert_eq!(status, 200, "{name} 的 dryRun 必须是带内结果");
        let result = outcome
            .unwrap_or_else(|error| panic!("{name} 的 dryRun 不该有 JSON-RPC 层错误: {error:?}"));
        // 唯一允许的"失败"是渲染器未接线, 而那是**参数校验通过之后**的事。
        match result["status"].as_str() {
            Some("success") => {
                assert_eq!(result["data"]["stateUnchanged"], true, "{name}");
                assert!(result["data"]["preview"].is_object(), "{name}");
            }
            Some("error") => {
                let code = result["error"]["code"].as_str().unwrap_or_default();
                assert!(
                    ErrorCode::SCHEMA_CONTRACT
                        .iter()
                        .any(|known| known.as_str() == code),
                    "{name} 的 dryRun 领域失败码必须在契约里: {result}"
                );
            }
            other => panic!("{name} 的 status 非法: {other:?}"),
        }

        // ① 的核心断言：工程**逐字节**相同 + 提交数/提案数不变。
        let bytes_after = project_bytes(&dispatcher);
        assert_eq!(
            digest(&bytes_after),
            digest_before,
            "{name} 的 dryRun 改了工程内容"
        );
        assert_eq!(bytes_after, bytes_before, "{name} 的 dryRun 改了工程字节");
        assert_eq!(
            dispatcher.domain().commit_count(),
            commits_before,
            "{name} 的 dryRun 改了提交数"
        );
        assert_eq!(
            dispatcher.domain().proposal_count(),
            proposals_before,
            "{name} 的 dryRun 建了提案"
        );
        assert_eq!(
            dispatcher.idempotency_len(),
            0,
            "{name} 的 dryRun 写了幂等缓存"
        );
    }
}

#[test]
fn dry_run_reports_why_it_would_fail_instead_of_pretending_success() {
    // 没有活跃工程时, 会改状态的工具的 dryRun 必须如实报 NO_ACTIVE_PROJECT。
    let (mut dispatcher, auth) = dispatcher();
    let cases: Vec<(&str, Value)> = vec![
        ("yeban_save_project", json!({})),
        ("yeban_close_project", json!({})),
        ("yeban_query_project", json!({})),
        (
            "yeban_propose_section",
            json!({ "sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 4 }),
        ),
        (
            "yeban_edit_notes",
            json!({
                "trackId": "01J8ZQ00000000000000000001",
                "clipId": "01J8ZQ00000000000000000001",
                "ops": [{"kind": "delete", "noteId": "01J8ZQ00000000000000000001"}]
            }),
        ),
        (
            "yeban_set_macro",
            json!({ "trackId": "01J8ZQ00000000000000000001", "macroIndex": 0, "value": 0.5 }),
        ),
        (
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48000 }),
        ),
    ];
    for (name, arguments) in cases {
        let mut arguments = arguments;
        arguments["dryRun"] = Value::from(true);
        let result = call(&mut dispatcher, &auth, name, arguments);
        assert_domain_error(
            &result,
            "NO_ACTIVE_PROJECT",
            &format!("{name} 的 dryRun 必须如实报领域失败"),
        );
    }
}

#[test]
fn dry_run_preview_matches_what_the_real_call_commits() {
    // dryRun 的"将要发生什么"必须**真的**是接下来会发生的事（确定性身份）。
    let scratch = Scratch::new("preview");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    // 这条判据比"预览的 op"与"提交的 op"两侧的**完整载荷** ⇒ 两侧都显式索取
    // （缺省形状只回结构化字段, 见 `yeban_mcp::tools::INCLUDE_OPS_PARAM`）。
    let arguments = json!({ "trackId": track, "macroIndex": 0, "value": 0.4, "includeOps": true });

    let preview = call(&mut dispatcher, &auth, "yeban_set_macro", {
        let mut with_dry = arguments.clone();
        with_dry["dryRun"] = Value::from(true);
        with_dry
    });
    let planned = preview["data"]["preview"]["ops"].clone();
    assert!(planned.as_array().is_some_and(|ops| !ops.is_empty()));

    let created = call(&mut dispatcher, &auth, "yeban_set_macro", arguments);
    let committed = created["data"]["proposal"]["ops"].clone();
    let committed_ops: Vec<Value> = committed
        .as_array()
        .expect("ops")
        .iter()
        .map(|entry| entry["op"].clone())
        .collect();
    assert_eq!(
        planned,
        Value::Array(committed_ops),
        "预览的 op 必须与真调用提交的 op 逐字节相同"
    );
}

// ---------------------------------------------------------------------------
// 判据 ②：idempotencyKey 真的幂等
// ---------------------------------------------------------------------------

#[test]
fn same_idempotency_key_applies_exactly_once() {
    let scratch = Scratch::new("idem");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);

    // 用"创建提案"当副作用: 它会新增一条隔离分支（可数）。
    let arguments = json!({
        "trackId": track, "macroIndex": 0, "value": 0.33, "idempotencyKey": "same-key"
    });
    let candidates_before = dispatcher.domain().proposal_count();
    let commits_before = dispatcher.domain().commit_count();

    let first = call(&mut dispatcher, &auth, "yeban_set_macro", arguments.clone());
    let proposals_after_first = dispatcher.domain().proposal_count();
    let commits_after_first = dispatcher.domain().commit_count();
    assert_eq!(
        proposals_after_first,
        candidates_before + 1,
        "首次必须真的施加"
    );
    assert_eq!(commits_after_first, commits_before + 1, "首次必须建提交");

    let second = call(&mut dispatcher, &auth, "yeban_set_macro", arguments.clone());
    assert_eq!(second["replayed"], true, "第二次必须命中缓存");
    assert_eq!(
        dispatcher.domain().proposal_count(),
        proposals_after_first,
        "同键不得重复建提案"
    );
    assert_eq!(
        dispatcher.domain().commit_count(),
        commits_after_first,
        "同键不得重复建提交"
    );
    // 重放的主体与首次逐字节相同（只换了信封与 id）。
    assert_eq!(first, second["response"]["result"], "重放必须返回首次结果");

    // 不同 key 视为新请求。
    let mut other = arguments.clone();
    other["idempotencyKey"] = Value::from("other-key");
    let third = call(&mut dispatcher, &auth, "yeban_set_macro", other);
    assert!(third.get("replayed").is_none(), "不同 key 不得命中缓存");
    assert_eq!(
        dispatcher.domain().proposal_count(),
        proposals_after_first + 1,
        "不同 key 必须真的施加"
    );
    assert_eq!(dispatcher.replayed(), 1);
}

#[test]
fn idempotent_merge_does_not_apply_the_batch_twice() {
    let scratch = Scratch::new("idem-merge");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let proposal_id = propose_macro(&mut dispatcher, &auth, &track, 0.7);
    let commits_before_merge = dispatcher.domain().commit_count();

    let arguments = json!({
        "proposalId": proposal_id, "commitMessage": "宏一次", "idempotencyKey": "merge-1"
    });
    let first = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        arguments.clone(),
    );
    assert_eq!(first["data"]["merged"], true);
    let after_first = project_bytes(&dispatcher);
    let commits_after_first = dispatcher.domain().commit_count();
    assert_eq!(commits_after_first, commits_before_merge + 1);

    let second = call(&mut dispatcher, &auth, "yeban_merge_proposal", arguments);
    assert_eq!(second["replayed"], true);
    assert_eq!(
        dispatcher.domain().commit_count(),
        commits_after_first,
        "幂等重放不得再建提交"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        after_first,
        "幂等重放不得再施加 Op::Batch"
    );
    // 领域层的幂等: 换一个 key 再合并同一条提案, 也是"已合并"。
    let third = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "再来一次" }),
    );
    assert_eq!(third["data"]["alreadyMerged"], true);
    assert_eq!(third["data"]["appliedOps"], 0);
    assert_eq!(dispatcher.domain().commit_count(), commits_after_first);
}

/// **类别⑤（幂等性）**：`yeban_set_macro` 用**逐字节同一份实参**走两次
/// `tools/call → 提案 → 合并`，第二次不得改变工程。
///
/// 为什么单列一条：级联起点（tick 0）的幅值是
/// `目标当前值 + old_value × depth`（`#297` 起的真实单位；"参数此刻在哪"），
/// 同值时重算这条公式会让第二次调用把它**自己在第一次调用里写下**的起点改写掉
/// ⇒ 一小节的斜坡被压平。（归一化时代的实测是 `0.4 / 0.264` 两点、digest
/// `eb637dbb… → fa4c5905…`；`#297` 改了单位，机制与判据不变。）
/// 本判据量的是**工程字节**（不是"返回了 Ok"）。
#[test]
fn set_macro_same_value_replay_leaves_the_project_byte_identical() {
    let scratch = Scratch::new("macro-same-value");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);

    // 第一次：旋钮真的移动（样本音轨的宏现值是 0.5）⇒ 建立一小节的斜坡。
    let first = propose_macro(&mut dispatcher, &auth, &track, 0.33);
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": first, "commitMessage": "第一次" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");
    let after_first = project_bytes(&dispatcher);

    // 第二次：同一份实参（旋钮**没有**移动）。
    let second = propose_macro(&mut dispatcher, &auth, &track, 0.33);
    assert_ne!(first, second, "两次调用各自建自己的提案");
    let merged_again = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": second, "commitMessage": "第二次" }),
    );
    assert_eq!(merged_again["data"]["merged"], true, "{merged_again}");
    assert_eq!(
        project_bytes(&dispatcher),
        after_first,
        "同值重放之后工程必须与第一次之后逐字节相同（不得压平斜坡）"
    );
}

/// **T-FIX-527**：`yeban_set_macro` 同批 `value + mappings` 时，必须以**新映射**
/// 物化级联，删掉旧目标上属于本宏的 `macro-cascade:` 点，且新目标恰好两个点。
///
/// 这是黑盒判据：入口是真实的 `yeban_set_macro`，不是直接调规划器；红对照在
/// 修前跑（旧实现只按旧映射物化，再把 `SetMacroMappings` 追加在尾部）。
#[test]
fn set_macro_rebind_in_one_call_drops_old_cascade_and_writes_exactly_two_new_points() {
    let scratch = Scratch::new("macro-rebind");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let track_id = EntityId::from_str(&track).expect("宏轨身份");

    // 先用一次普通 set_macro 建立旧映射（DeviceParam cutoff）的两个级联点。
    let first = propose_macro(&mut dispatcher, &auth, &track, 0.33);
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": first, "commitMessage": "建立旧级联" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");
    let before = dispatcher.domain().active_project().expect("工程").clone();
    let old_target = before.tracks[&track_id].macros[0].mappings[0].target;
    assert_eq!(
        lane_points(&before, old_target).len(),
        2,
        "前提：旧映射已经物化出两个级联点"
    );

    // 同一次调用里把映射改到 TrackPan，并把 value 从 0.33 推到 0.8。
    let new_mappings = vec![MacroMapping {
        target: AutomationTarget::TrackPan { track_id },
        depth: 1.0,
    }];
    let mappings = serde_json::to_value(&new_mappings).expect("映射 JSON");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({
            "trackId": track,
            "macroIndex": 0,
            "value": 0.8,
            "mappings": mappings,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "同批改绑" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");

    let after = dispatcher.domain().active_project().expect("工程").clone();
    assert_eq!(
        lane_points(&after, old_target).len(),
        0,
        "旧目标上的 cascade 点必须清零"
    );
    let new_target = AutomationTarget::TrackPan { track_id };
    let points = lane_points(&after, new_target);
    assert_eq!(points.len(), 2, "新目标必须恰好两个级联点");
    assert_eq!(points[0].tick, 0);
    assert_eq!(points[1].tick, 3_840);
    let baseline = new_target.static_value(&after).expect("新目标静态值");
    assert!(
        (points[0].value - (baseline + 0.33 * 1.0)).abs() < 1e-4,
        "起点必须是旧旋钮位置 0.33：{}",
        points[0].value
    );
    assert!(
        (points[1].value - (baseline + 0.8 * 1.0)).abs() < 1e-4,
        "终点必须是新旋钮位置 0.8：{}",
        points[1].value
    );
    assert_eq!(
        after.tracks[&track_id].macros[0].mappings, new_mappings,
        "映射必须在同一次调用内被替换"
    );
}

/// **T-FIX-527 的 value 不变改绑腿**：旋钮没动、只换映射，旧目标也必须是 0 个
/// cascade 点，新目标恰好两个点，而且是一条平线（起点＝终点＝旧旋钮位置 × 新 depth）。
#[test]
fn set_macro_rebind_with_unchanged_value_moves_the_flat_cascade_to_the_new_target() {
    let scratch = Scratch::new("macro-rebind-flat");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let track_id = EntityId::from_str(&track).expect("宏轨身份");

    let first = propose_macro(&mut dispatcher, &auth, &track, 0.33);
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": first, "commitMessage": "建立旧级联" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");
    let before = dispatcher.domain().active_project().expect("工程").clone();
    let old_target = before.tracks[&track_id].macros[0].mappings[0].target;
    assert_eq!(lane_points(&before, old_target).len(), 2);

    let new_mappings = vec![MacroMapping {
        target: AutomationTarget::TrackPan { track_id },
        depth: 1.0,
    }];
    let mappings = serde_json::to_value(&new_mappings).expect("映射 JSON");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({
            "trackId": track,
            "macroIndex": 0,
            "value": 0.33,
            "mappings": mappings,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "同值改绑" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");

    let after = dispatcher.domain().active_project().expect("工程").clone();
    assert_eq!(
        lane_points(&after, old_target).len(),
        0,
        "同值改绑也必须清掉旧目标的 cascade 点"
    );
    let new_target = AutomationTarget::TrackPan { track_id };
    let points = lane_points(&after, new_target);
    assert_eq!(points.len(), 2, "新目标必须恰好两个级联点");
    let baseline = new_target.static_value(&after).expect("新目标静态值");
    let expected = baseline + 0.33 * 1.0;
    assert!(
        (points[0].value - expected).abs() < 1e-4,
        "{}",
        points[0].value
    );
    assert!(
        (points[1].value - expected).abs() < 1e-4,
        "{}",
        points[1].value
    );
    assert_eq!(
        after.tracks[&track_id].macros[0].value, 0.33,
        "旋钮值不得因为改绑而变化"
    );
}

// ---------------------------------------------------------------------------
// 判据 ②·合并：多父合并提交必须**落进 `history.dag`**
// ---------------------------------------------------------------------------

/// 判据：合并提案写出的**多父合并提交**经过一次真实的"存档 → 关 → 重开"仍然逐位不变。
///
/// 关闭 `docs/ledger/tools-domain-notes.md` 的 **needs-5** 第二半：合并关系由
/// `CommitGraph`（= 容器里的 `history.dag`）承担，而不是只写在 MCP 的 `Proposal` 记录里。
/// 因此判据必须**跨进程边界**成立 —— 只在内存的 `Domain` 上看一眼不算。
///
/// 量的是三个**身份集合**（不是"返回了 Ok"）：
/// 合并提交的父集合、提案提交的父集合、以及 `validate()` 的结论。
#[test]
fn the_merge_commit_survives_the_container_round_trip_with_both_parents() {
    let scratch = Scratch::new("merge-dag");
    let (mut dispatcher, auth) = dispatcher();
    let (path, _opened) = open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({ "trackId": track, "macroIndex": 0, "value": 0.7 }),
    );
    let proposal = &created["data"]["proposal"];
    let proposal_id = proposal["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let base_commit = proposal["baseCommit"]
        .as_str()
        .expect("baseCommit")
        .to_owned();
    let proposal_head = proposal["headCommit"]
        .as_str()
        .expect("headCommit")
        .to_owned();

    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "接入宏" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");
    let merge_commit = merged["data"]["commit"]["id"]
        .as_str()
        .expect("合并提交身份")
        .to_owned();
    assert_eq!(
        merged["data"]["commit"]["parents"],
        json!([base_commit, proposal_head]),
        "第一父 = 合并前的活跃头, 第二父 = 提案头"
    );
    assert_eq!(merged["data"]["commit"]["isMerge"], true);

    // 存档 → 关 → 重开：走真实的容器字节（`project.json` + `history.dag` + assets）。
    let saved = call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    assert_eq!(saved["status"], "success", "{saved}");
    let closed = call(&mut dispatcher, &auth, "yeban_close_project", json!({}));
    assert_eq!(closed["data"]["closed"], true, "{closed}");
    let reopened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(reopened["status"], "success", "{reopened}");

    let graph = dispatcher.domain().graph();
    let merge_id = EntityId::from_str(&merge_commit).expect("合并身份是 ULID");
    let head_id = EntityId::from_str(&proposal_head).expect("提案身份是 ULID");
    let base_id = EntityId::from_str(&base_commit).expect("基线身份是 ULID");
    let round_tripped = graph
        .commit(&merge_id)
        .expect("合并提交必须落进 history.dag");
    assert_eq!(
        round_tripped.parents,
        vec![base_id, head_id],
        "重开之后父集合与顺序都必须逐位相同"
    );
    assert!(round_tripped.is_merge(), "重开之后必须仍认得出这是一次合并");
    assert_eq!(
        graph.commit(&head_id).expect("提案提交").parents,
        vec![base_id],
        "分叉点（提案头 → 基线）也必须落盘"
    );
    assert_eq!(graph.validate(), Ok(()), "重开的图谱必须自洽");
}

// ---------------------------------------------------------------------------
// 判据 ③：非法字段选择器
// ---------------------------------------------------------------------------

#[test]
fn invalid_field_selector_is_a_contract_error_not_a_panic() {
    let scratch = Scratch::new("selector");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    for bad in [
        json!({ "fields": ["tracks[0].id"] }),
        json!({ "fields": ["../../etc/passwd"] }),
        json!({ "fields": [""] }),
        json!({ "fields": ["Tracks"] }),
        json!({ "fields": [7] }),
    ] {
        let result = call(&mut dispatcher, &auth, "yeban_query_project", bad.clone());
        assert_domain_error(
            &result,
            "INVALID_FIELD_SELECTOR",
            &format!("选择器 {bad} 必须被拒"),
        );
        assert!(
            result["error"]["data"]["availableSelectors"].is_array(),
            "必须回报可选选择器: {result}"
        );
    }

    // 合法选择器必须真的产出稀疏视图（不是"空成功"）。
    let ok = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["title", "tracks.name"], "limit": 2 }),
    );
    let project = &ok["data"]["project"];
    assert!(project["title"].is_string());
    assert!(project.get("bpm").is_none(), "未请求的字段不得出现");
    assert!(project["tracks"].is_object());
    assert_eq!(ok["data"]["page"]["limit"], 2);
    assert_eq!(ok["data"]["page"]["returned"], 2);
}

#[test]
fn pagination_is_bounded_and_validated() {
    let scratch = Scratch::new("paging");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let total =
        call(&mut dispatcher, &auth, "yeban_query_project", json!({}))["data"]["page"]["total"]
            .as_u64()
            .expect("total");
    assert!(total > 2, "样本工程必须有多个实体: {total}");

    for bad in [
        json!({ "limit": 0 }),
        json!({ "limit": -1 }),
        json!({ "offset": -5 }),
    ] {
        let result = call(&mut dispatcher, &auth, "yeban_query_project", bad.clone());
        assert_domain_error(&result, "INVALID_PARAMETER_RANGE", &format!("{bad}"));
    }

    let clamped = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "limit": 100_000 }),
    );
    assert_eq!(clamped["data"]["page"]["limit"], 1000);
    assert_eq!(clamped["data"]["page"]["limitClamped"], true);

    // 越界 offset 是空页, 不是错误。
    let beyond = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "offset": total + 100 }),
    );
    assert_eq!(beyond["status"], "success");
    assert_eq!(beyond["data"]["page"]["returned"], 0);
    assert_eq!(beyond["data"]["page"]["hasMore"], false);
}

// ---------------------------------------------------------------------------
// 判据 ④：保存失败不得破坏原文件
// ---------------------------------------------------------------------------

// ⚠ **本平台不可构造"只读目录"**（父目录权限位是 POSIX 语义）⇒ 本判据在
// Windows 侧**未验证**：目录的 `read-only` 属性**不阻止**在其中创建/写文件。
// ⛔ 这里**没有** `#[cfg(not(unix))]` 平行臂 —— 造不出来，硬写只能得到一条
// "在 Windows 上永远为真"的**装饰判据**（看起来测过了，实际零验证力）。
// 要补真覆盖必须换一个**失败发生在旧文件被碰之前**的失败源（见 `store.rs` 的
// `write_project_atomic`：唯一写目标是临时文件，旧文件只在最后一步 `rename`
// 才被替换）—— 那是**新增判据**，不是平行臂。
#[cfg(unix)]
#[test]
fn save_into_a_read_only_directory_fails_with_io_error_and_keeps_the_original() {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = Scratch::new("readonly-dir");
    let (mut dispatcher, auth) = dispatcher();
    let (path, original) = scratch.write_project("demo.yeban");
    call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );

    // 改一处工程内容（真合并一条提案），让"未保存标记"为真。
    let track = macro_track(&dispatcher);
    let proposal = propose_macro(&mut dispatcher, &auth, &track, 0.8);
    call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "改一下" }),
    );
    assert!(dispatcher.domain().is_dirty(), "合并之后必须有未保存改动");

    // 把父目录改成只读 —— 临时文件创建必须失败。
    fs::set_permissions(&scratch.dir, fs::Permissions::from_mode(0o555)).expect("只读化目录");
    // ⭐ 前提自检：进程若绕过权限位（root / CAP_DAC_OVERRIDE），0o555 只读化无效 ⇒
    // 「保存必须失败」的夹具无法搭建 —— 红是环境前提失效而非产品缺陷，响亮跳过。
    let permission_bypassed = {
        let probe = scratch.dir.join(".readonly-probe");
        let writable = fs::write(&probe, b"p").is_ok();
        if writable {
            fs::remove_file(&probe).ok();
        }
        writable
    };
    if permission_bypassed {
        fs::set_permissions(&scratch.dir, fs::Permissions::from_mode(0o755)).expect("恢复权限");
        eprintln!(
            "SKIP(unix-permission-bypass): 本进程写得动 chmod 555 的目录（root/CAP_DAC_OVERRIDE）\
             ⇒ 只读保存失败夹具前提不成立，本判据跳过（非产品缺陷）"
        );
        return;
    }
    let saved = call(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    fs::set_permissions(&scratch.dir, fs::Permissions::from_mode(0o755)).expect("恢复权限");

    assert_domain_error(&saved, "IO_ERROR", "只读目录下的保存");
    // 核心: 原文件**逐字节不变**（注入"直接截断写"会让这条变红）。
    let after = fs::read(&path).expect("原文件必须还在");
    assert_eq!(after, original, "失败的保存破坏了原文件");
    // 也不许留下临时文件。
    let leftovers: Vec<String> = fs::read_dir(&scratch.dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "临时文件必须被清理: {leftovers:?}");

    // 权限恢复之后, 同一次保存必须成功, 且磁盘上真的换成了**容器字节**。
    let saved = call(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_eq!(saved["data"]["saved"], true, "{saved}");
    assert_eq!(saved["data"]["atomic"], true);
    assert_eq!(
        saved["data"]["format"], "yeban-container",
        "ARCH-SEC-003: 落盘形态必须是容器"
    );
    let after = fs::read(&path).expect("读回");
    assert_ne!(after, original, "成功保存必须写出新内容");
    assert_eq!(
        &after[..4],
        b"PK\x03\x04",
        "ARCH-SEC-003: 容器必须以 ZIP 本地文件头开始"
    );
    assert!(!dispatcher.domain().is_dirty(), "保存后未保存标记必须清掉");
    // 完整的"保存 → 重新打开 → 工程逐字节相同 + 资产哈希对得上"在本文件的
    // 兄弟文件 `tests/container_store.rs` 里（它专测容器接线）。
}

#[test]
fn save_with_a_missing_parent_directory_is_an_io_error() {
    // ⚠ 本判据测的是 `write_project_atomic` 的**第 ① 段**（`if !parent.is_dir()` 的
    // 父目录检查），⛔ **不是**第 ②／③ 段（临时文件 `create_new` / `rename` 替换）。
    // ⭐ 因此「不留 `.tmp-` 临时文件」这条不变式在此**结构性恒真**：第 ① 段就返回了，
    // 临时文件还没被创建（`:714` 只是算出名字，`:719` 的 `create_new` 才建它）；
    // ⚠ 而且即便去掉那道守卫，`create_new` 也会因父目录不存在而失败 ⇒ 同样不留残留。
    // ⇒ ⛔ 这里**不**写那条断言（恒真的断言没有牙）。该不变式的**有牙**证明在
    // `container_store.rs` / `tools_e2e.rs` 的只读目录判据里（旧文件逐字节不变）。
    let scratch = Scratch::new("missing-parent");
    // 直接注入一份"已经在内存里打开、但目标父目录不存在"的会话
    // （走 `yeban_open_project` 会先拿到 FILE_NOT_FOUND，那是另一条判据）。
    let missing = scratch.join("nope").join("demo.yeban");
    let (mut dispatcher, auth) = dispatcher();
    dispatcher
        .domain_mut()
        .open_in_memory(
            missing.clone(),
            yeban_model::samples::filled_project(),
            false,
        )
        .expect("注入");

    let saved = call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    assert_domain_error(&saved, "IO_ERROR", "父目录不存在");
    assert!(!missing.exists(), "不得凭空造出目录树");
}

// ---------------------------------------------------------------------------
// 判据 ⑤：提案的 Op 可逆（复用 yeban-model 的 invert）
// ---------------------------------------------------------------------------

#[test]
fn proposal_ops_are_reversible_through_the_model_inverse() {
    let scratch = Scratch::new("reversible");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let before = dispatcher.domain().active_project().cloned().expect("工程");
    let track = macro_track(&dispatcher);

    let proposal_id = propose_macro(&mut dispatcher, &auth, &track, 0.1);
    let record = {
        use std::str::FromStr as _;
        let id = yeban_model::EntityId::from_str(&proposal_id).expect("ULID");
        dispatcher.domain().proposal(&id).expect("记录").clone()
    };
    assert!(!record.ops.is_empty());

    // 合并 → 工程真的变了。
    call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "合并" }),
    );
    let after = dispatcher.domain().active_project().cloned().expect("工程");
    assert_ne!(after, before, "合并必须真的改工程");

    // 用 **model 的 invert** 逐步回滚（本 crate 不写第二套逆操作）。
    let mut undone = after;
    for stamped in record.ops.iter().rev() {
        stamped
            .apply_inverse(&mut undone)
            .expect("逆操作必须可构造可施加");
    }
    assert_eq!(
        serde_json::to_string(&undone).expect("序列化"),
        serde_json::to_string(&before).expect("序列化"),
        "invert 之后必须回到合并前的逐字节状态"
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑥：错误码集合必须**等于**契约 enum
// ---------------------------------------------------------------------------

/// 读 `schemas/mcp-tools.schema.json` 里的 `ToolResponse.error.code.enum`。
fn contract_error_codes() -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("schemas")
        .join("mcp-tools.schema.json");
    let text = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("读契约 {} 失败: {error}", path.display());
    });
    let schema: Value = serde_json::from_str(&text).expect("契约必须是 JSON");
    schema["definitions"]["ToolResponse"]["properties"]["error"]["properties"]["code"]["enum"]
        .as_array()
        .expect("enum 必须是数组")
        .iter()
        .map(|value| value.as_str().expect("enum 元素是字符串").to_owned())
        .collect()
}

/// 收集一次端到端演练里**出现过的每一个**契约错误码。
fn exercised_error_codes() -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut record = |value: &Value| {
        if let Some(code) = value["error"]["code"].as_str()
            && !seen.iter().any(|known| known == code)
        {
            seen.push(code.to_owned());
        }
    };

    let scratch = Scratch::new("codes");
    {
        let (mut dispatcher, auth) = dispatcher();

        // 没有活跃工程。
        for name in [
            "yeban_save_project",
            "yeban_close_project",
            "yeban_query_project",
            "yeban_propose_section",
            "yeban_edit_notes",
            "yeban_set_macro",
            "yeban_render_master",
        ] {
            let args = match name {
                "yeban_edit_notes" => json!({
                    "trackId": "01J8ZQ00000000000000000001",
                    "clipId": "01J8ZQ00000000000000000001",
                    "ops": [{"kind": "delete", "noteId": "01J8ZQ00000000000000000001"}]
                }),
                "yeban_propose_section" => json!({
                    "sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 8
                }),
                "yeban_set_macro" => json!({
                    "trackId": "01J8ZQ00000000000000000001", "macroIndex": 0, "value": 0.5
                }),
                "yeban_render_master" => json!({"format": "wav", "sampleRate": 48000}),
                _ => json!({}),
            };
            record(&call(&mut dispatcher, &auth, name, args));
        }
        // 文件不存在 / 目录 / 版本门。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": scratch.join("missing.yeban").display().to_string() }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": scratch.dir.display().to_string() }),
        ));
        // 非容器文件（`ADR-0001 D43` 之后没有裸 JSON 读路径）⇒ `IO_ERROR`。
        let broken = scratch.join("broken.yeban");
        fs::write(&broken, "{ oops").expect("写坏文件");
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": broken.display().to_string() }),
        ));
        // 结构非法（bpm 越界）的工程：**包进真容器**，这样被考的是工程的
        // 版本门 / `validate()`（`OUT_OF_RANGE`），而不是"容器边界"。
        let invalid = scratch.join("invalid.yeban");
        let mut value =
            serde_json::to_value(yeban_model::samples::filled_project()).expect("序列化");
        value["bpm"] = Value::from(1.0);
        let invalid_project: YebanProjectV1 =
            serde_json::from_value(value).expect("反序列化回工程");
        fs::write(&invalid, container_fixture(&invalid_project)).expect("写容器");
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": invalid.display().to_string() }),
        ));

        // 打开一个合法工程。
        let (path, _bytes) = scratch.write_project("ok.yeban");
        let opened = call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": path.display().to_string() }),
        );
        assert_eq!(opened["status"], "success", "{opened}");

        // 锁被占用（同一进程再开一次，锁文件已存在）。
        let locked = call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": path.display().to_string() }),
        );
        // 同一个路径 ⇒ 幂等分支（不加锁）；换一个**真正被占用**的路径才拿 PROJECT_LOCKED。
        assert_eq!(locked["status"], "success");
        let (other_path, _bytes) = scratch.write_project("other.yeban");
        // 手工造一个**真的被建议锁持有**的锁文件（模拟另一个进程持有排他锁）。
        // 注意不能只写一个 JSON 文件: 那在新语义下是"崩溃遗留 ⇒ 可接管"。
        let _holder =
            hold_exclusive_advisory_lock(&PathBuf::from(format!("{}.lock", other_path.display())));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": other_path.display().to_string() }),
        ));

        let track = macro_track(&dispatcher);
        let clip = dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .clip_pool
            .values()
            .find(|entry| entry.content.notes().is_some())
            .expect("MIDI 片段")
            .id
            .to_canonical_string();
        let note = dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .clip_pool
            .values()
            .find_map(|entry| entry.content.notes())
            .and_then(|notes| notes.keys().next().copied())
            .expect("音符")
            .to_canonical_string();

        // 选择器 / 分页。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_query_project",
            json!({ "fields": ["nope"] }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_query_project",
            json!({ "limit": 0 }),
        ));
        // 章节骨架。
        // ⚠ `polka` **是** `yeban-theory` 的流派 ID（D49 接线后风格清单 = `GenreLibrary::ids()`），
        // 因此"未知风格"必须用一个 theory 里真的不存在的名字。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_propose_section",
            json!({ "sectionName": "X", "stylePreset": "yeban_unknown_style", "bars": 4 }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_propose_section",
            json!({ "sectionName": "X", "stylePreset": "lo_fi_hip_hop", "bars": 0 }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_propose_section",
            json!({ "sectionName": "X", "stylePreset": "lo_fi_hip_hop", "bars": 4, "scale": "H minor" }),
        ));
        // 音符编辑。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": clip,
                "ops": [{"kind": "delete", "noteId": "01J8ZQ00000000000000000009"}]
            }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": "01J8ZQ00000000000000000009", "clipId": clip,
                "ops": [{"kind": "velocity", "noteId": note, "velocity": 1}]
            }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": "01J8ZQ00000000000000000009",
                "ops": [{"kind": "velocity", "noteId": note, "velocity": 1}]
            }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": clip,
                "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 200, "durationTicks": 480}}]
            }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": clip,
                "ops": [{"kind": "nonsense"}]
            }),
        ));
        // 所有**现存**音符同时启动 ⇒ 发声数越界。
        let flood: Vec<Value> = (0..40)
            .map(|index| {
                json!({
                    "kind": "add",
                    "note": {"startTick": 0, "pitch": 60 + (index % 12), "durationTicks": 960}
                })
            })
            .collect();
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({ "trackId": track, "clipId": clip, "ops": Value::Array(flood) }),
        ));
        // 宏。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_set_macro",
            json!({ "trackId": "01J8ZQ00000000000000000009", "macroIndex": 0, "value": 0.5 }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_set_macro",
            json!({ "trackId": track, "macroIndex": 99, "value": 0.5 }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_set_macro",
            json!({ "trackId": track, "macroIndex": 0, "value": 7.5 }),
        ));
        // 渲染参数。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_render_master",
            json!({ "format": "flac", "sampleRate": 48000 }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 12345 }),
        ));
        // 提案。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_merge_proposal",
            json!({ "proposalId": "01J8ZQ00000000000000000009", "commitMessage": "m" }),
        ));
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_reject_proposal",
            json!({ "proposalId": "01J8ZQ00000000000000000009", "reason": "r" }),
        ));
        // 合并一条被拒绝的提案 ⇒ CONFLICT。
        let proposal = propose_macro(&mut dispatcher, &auth, &track, 0.2);
        call(
            &mut dispatcher,
            &auth,
            "yeban_reject_proposal",
            json!({ "proposalId": proposal, "reason": "不要" }),
        );
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal, "commitMessage": "m" }),
        ));
        // 保存到只读目录 ⇒ IO_ERROR。
        record(&call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "path": scratch.join("sub").join("x.yeban").display().to_string() }),
        ));
    }
    drop(record);
    seen
}

#[test]
fn every_emitted_error_code_is_inside_the_contract_enum() {
    let contract = contract_error_codes();
    let emitted = exercised_error_codes();
    assert!(
        emitted.len() >= 10,
        "演练必须覆盖到实质数量的错误码, 实际 {emitted:?}"
    );
    let mut outside: Vec<&String> = emitted
        .iter()
        .filter(|code| !contract.contains(code))
        .collect();
    outside.sort();
    assert!(
        outside.is_empty(),
        "这些错误码不在契约 enum 里（会产出非法 ToolResponse）: {outside:?}"
    );
}

#[test]
fn implementation_error_code_catalog_equals_the_contract_enum_exactly() {
    // 判据 ⑥ 的"集合相等"这一半: 实现的契约码目录必须与 schema 的 enum
    // **集合完全相等**（双向包含 + 计数）—— 少一个/多一个都变红。
    let contract = contract_error_codes();
    let mut implemented: Vec<String> = ErrorCode::SCHEMA_CONTRACT
        .iter()
        .map(|code| code.as_str().to_owned())
        .collect();
    let mut expected = contract.clone();
    implemented.sort();
    expected.sort();
    assert_eq!(
        implemented, expected,
        "ErrorCode::SCHEMA_CONTRACT 与 schemas/mcp-tools.schema.json 的 enum 必须集合相等"
    );
    assert_eq!(implemented.len(), 20, "ADR-0001 D25 的联集 20 值");
}

#[test]
fn not_implemented_never_appears_in_a_tool_response() {
    // 实现级码只许出现在 JSON-RPC 层, 而渲染器接线之后**本 crate 的工具路径上
    // 已经没有实现级状况**了: 好参数真的渲染并落盘, 坏参数是带内领域失败。
    let scratch = Scratch::new("not-impl");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48000, "dryRun": true }),
    );
    assert_eq!(status, 200, "渲染已接线 ⇒ 不再有 501");
    let result = outcome.expect("必须是带内结果而不是 JSON-RPC 错误");
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["data"]["preview"]["wired"], true);
    assert!(
        !ErrorCode::SCHEMA_CONTRACT.contains(&ErrorCode::NotImplemented),
        "NOT_IMPLEMENTED 不许混进契约 enum"
    );

    // 坏参数仍然是**领域失败**, 走带内 ToolResponse。
    let bad = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "flac", "sampleRate": 48000 }),
    );
    assert_domain_error(&bad, "INVALID_PARAMETER_RANGE", "坏格式");
}

// ---------------------------------------------------------------------------
// 其它判据：注册表里的工具都真的做事 + 生命周期 + 锁
// ---------------------------------------------------------------------------

#[test]
fn no_tool_answers_with_a_blanket_not_implemented() {
    // 本轮的核心判决: 注册表里的每个工具没有一个还在一律 -32005。
    let scratch = Scratch::new("no-blanket");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let clip = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI")
        .id
        .to_canonical_string();
    // 移轨：把夹具音轨移到另一个合法位置（提案成功，带内 `success`）。
    let move_track_new_index = {
        let project = dispatcher.domain().active_project().expect("工程");
        let ids = project.display_track_ids();
        let old = ids
            .iter()
            .position(|id| id.to_canonical_string() == track)
            .expect("夹具音轨在显示顺序里");
        if old == 0 { 1 } else { 0 }
    };
    // 一份**真 SFZ**（两条区域）写进 scratch：`yeban_load_sfz` 因此走成功路径。
    fs::write(
        scratch.join("no-blanket.sfz"),
        "<region> sample=a.wav key=60 pitch_keycenter=60\n<region> sample=b.wav key=64 pitch_keycenter=64\n",
    )
    .expect("写 SFZ 夹具");
    // 一个刚释放的环回端口：绑定后立即丢掉 ⇒ 连接必被拒（SVS 用例的服务地址）。
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 环回端口");
        listener.local_addr().expect("读端口").port()
    };
    let arguments: Vec<(&str, Value)> = vec![
        (
            "yeban_open_project",
            json!({ "path": scratch.text("demo.yeban") }),
        ),
        ("yeban_save_project", json!({})),
        ("yeban_query_project", json!({})),
        (
            "yeban_propose_section",
            json!({ "sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 4 }),
        ),
        (
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": clip,
                "ops": [{"kind": "add", "note": {"startTick": 7680, "pitch": 60, "durationTicks": 480}}]
            }),
        ),
        (
            "yeban_set_macro",
            json!({ "trackId": track, "macroIndex": 0, "value": 0.5 }),
        ),
        (
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48000 }),
        ),
        (
            "yeban_merge_proposal",
            json!({ "proposalId": "01J8ZQ00000000000000000009", "commitMessage": "m" }),
        ),
        (
            "yeban_reject_proposal",
            json!({ "proposalId": "01J8ZQ00000000000000000009", "reason": "r" }),
        ),
        // D45 的两条扩展：这一步只要求"走到领域实现"，撤不动是**带内领域失败**
        // （新会话一条 op 都没提交 ⇒ INDEX_OUT_OF_BOUNDS），不是实现级出口。
        ("yeban_undo", json!({})),
        ("yeban_redo", json!({})),
        // D46 的三类扩展（`ADR-0001` D46）：自动化泳道 / 设备与引擎 / 音频导入。
        // 这里只要求"走到领域实现 + 契约形状"；逐工具的"真做事 + 可逆 + dryRun"
        // 证据在 `tests/extension_tools.rs`。
        (
            "yeban_edit_automation",
            json!({
                "trackId": track,
                "lane": "TrackVolume",
                "ticks": [0, 1920],
            }),
        ),
        ("yeban_query_engine_state", json!({ "trackId": track })),
        // 音频导入：源文件不存在 ⇒ **带内** `FILE_NOT_FOUND`（不是实现级出口）。
        (
            "yeban_import_audio",
            json!({ "license": "CC0-1.0",  "name": "Imported", "path": scratch.text("missing.wav") }),
        ),
        // [D56] 诊断导出：`outDir` 指到 scratch 内, 免得把测试产物写进仓库。
        (
            "yeban_export_diagnostics",
            json!({ "outDir": scratch.text("diag-out") }),
        ),
        // SMF 导出：只读且无参数（活跃工程有 MIDI 内容 ⇒ 带内成功）。
        ("yeban_export_midi", json!({})),
        // SMF 导入：⭐ T-FIX-364 之后默认目标非空不再 `CONFLICT`（自建落点），
        // 于是规划走到读盘这一步；`path` 不存在 ⇒ 带内 `FILE_NOT_FOUND`
        // （不是实现级出口）。
        (
            "yeban_import_midi",
            json!({ "path": scratch.text("missing.mid") }),
        ),
        // MusicXML 导出：只读且无参数（活跃工程有 MIDI 内容 ⇒ 带内成功，
        // UTF-8 文本内联回传；与 `yeban_export_midi` 同一位置、同一写法）。
        ("yeban_export_musicxml", json!({})),
        // MusicXML 导入：`path` 不存在 ⇒ 带内 `FILE_NOT_FOUND`
        // （与 `yeban_import_midi` 同一写法）。
        (
            "yeban_import_musicxml",
            json!({ "path": scratch.text("missing.musicxml") }),
        ),
        // SFZ 装载：指向 scratch 里一份**真 SFZ** ⇒ 带内成功（真的读盘 + 解析）。
        (
            "yeban_load_sfz",
            json!({ "path": scratch.text("no-blanket.sfz") }),
        ),
        // 审计 `N13`：只读枚举会话 SFZ registry —— 上一条已把 SFZ 装成
        // instrumentId 1 ⇒ 带内成功且 `count` ≥ 1（明细判据在 `list_instruments.rs`）。
        ("yeban_list_instruments", json!({})),
        // SFZ 导出：上一条已经把 scratch 里那份 SFZ 装成 instrumentId 1 ⇒ 这里
        // 真的把活跃工程的 MIDI 音符渲染成 WAV 落盘（渲染器已接线, 因此必须成功）。
        (
            "yeban_render_sfz_wav",
            json!({ "instrumentId": 1, "frames": 4096, "path": scratch.text("sfz-out.wav") }),
        ),
        // 录音：ARCH-REC-001 三段真的跑一遍 ⇒ 带内成功（0.05 秒, 免得拖长用例）。
        (
            "yeban_record_wav",
            json!({ "path": scratch.text("take.wav"), "seconds": 0.05 }),
        ),
        // 物理 MIDI 探针：**不要求**活跃工程；本机/CI 通常没有 MIDI 输入端口
        // ⇒ 带内 `CONFLICT`（结构化不可用），⛔ 不是实现级出口、⛔ 不 panic。
        ("yeban_midi_input_probe", json!({})),
        // #176：未合并提案清单 —— 只读，任何会话下都带内成功（可能为空数组）。
        ("yeban_list_proposals", json!({})),
        // #290：场景启动 —— 形态 B（判据里的裸 `Dispatcher`）没有宿主引擎；
        // 这里给一个**合法但不在工程里**的 ULID ⇒ 带内 `ENTITY_NOT_FOUND`
        // （`reason:"sceneNotFound"`，⛔ 不回落第一个场景）。真正能启动的形态 A
        // 判据在 `crates/yeban-app/tests/mcp_scene_launch.rs`。
        (
            "yeban_launch_scene",
            json!({"sceneId": "01J8ZQ00000000000000000000"}),
        ),
        // 分轨导出（`ADR-0030`）：`outDir` 指向一个**不存在**的目录 ⇒ 写盘时
        // 创建、带内成功（B6，2026-11-14；B6 前是带内 `INVALID_PARAMETER_RANGE`）。
        // 这里只要求"走到领域实现 + 契约形状"，判据在
        // `crates/yeban-mcp/tests/export_stems.rs`。
        (
            "yeban_export_stems",
            json!({ "outDir": scratch.text("stems-not-created") }),
        ),
        // 插件宿主一期两条：扫描是只读枚举（空结果也是合法成功）；
        // 装载走测试桩 stub:sine，经提案路径挂设备（提案成功）。
        ("yeban_scan_plugins", json!({})),
        (
            "yeban_load_plugin",
            json!({
                "trackId": track,
                "pluginPath": "stub:sine",
            }),
        ),
        // ARA 宿主四条：绑定只做实参校验 + 解码（不开插件），wav 不存在 ⇒
        // 带内 `IO_ERROR`；查询 / 渲染 / 解绑先查会话注册表，不存在 ⇒ 带内
        // `INVALID_PARAMETER_RANGE` + `araSessionNotFound`。这里只要求"走到
        // 领域实现 + 契约形状"，真插件链路的证据在 `tests/fixture_ara_plugin.rs`
        //（桩 ARA 插件）与 `domain/mod.rs` 的 ARA 单元判据。
        (
            "yeban_ara_bind",
            json!({
                "pluginPath": "stub:sine",
                "wavPath": scratch.text("missing.wav"),
            }),
        ),
        ("yeban_ara_query", json!({ "sessionId": "ara-999" })),
        ("yeban_ara_unbind", json!({ "sessionId": "ara-999" })),
        (
            "yeban_ara_render",
            json!({
                "sessionId": "ara-999",
                "outPath": scratch.text("ara-out.wav"),
            }),
        ),
        // 原生预制 4 条：清单只读（空参数合法）；应用走提案路径（发行预制 + 夹具音轨 ⇒
        // 提案成功）；另存与旁通在这个夹具上响亮拒绝（音轨无采样器／无预制状态 ⇒ 带内
        // `INVALID_PARAMETER_RANGE`，仍是契约形状，不是一律 -32005）。
        ("yeban_list_presets", json!({})),
        (
            "yeban_apply_preset",
            json!({
                "trackId": track,
                "presetId": "sys:salamander-grand:piano-warm-room",
            }),
        ),
        (
            "yeban_save_preset",
            json!({
                "trackId": track,
                "name": "e2e-save-preset",
            }),
        ),
        (
            "yeban_preset_bypass",
            json!({"trackId": track, "bypassed": true}),
        ),
        // 伶人 SVS 两条：服务地址指到一个刚释放的环回端口 ⇒ 连接被拒，
        // 走带内 `IO_ERROR`（不是实现级出口）；这里只要求"走到领域实现 +
        // 契约形状"，真服务链路的证据在 `tests/svs_tools.rs`（桩服务）。
        (
            "synthesize_singing",
            json!({
                "parts": [{
                    "label": "lead",
                    "score": {
                        "bpm": 120.0,
                        "notes": [
                            {"lyric": "la", "midi": 69, "start_s": 0.0, "dur_s": 1.0},
                        ],
                    },
                    "voice_id": "v1",
                }],
                "service_url": format!("http://127.0.0.1:{}", closed_port),
            }),
        ),
        (
            "svs_job",
            json!({
                "job_id": "abcdef0123456789",
                "service_url": format!("http://127.0.0.1:{}", closed_port),
            }),
        ),
        // 整曲总览图：本 harness 不注入 provider ⇒ 带内 `CONFLICT` +
        // `providerUnavailable`（不是实现级出口）；这里只要求"走到领域实现 +
        // 契约形状"，真 provider 的证据在 `tests/song_overview.rs`（stub）。
        ("get_song_overview", json!({ "resolution": "bar" })),
        // OTCP 音高校正三条：本 harness 不备二进制、不备音频片段 ⇒
        // 提交走带内 `TRACK_NOT_FOUND`，轮询/音符表走带内 `ENTITY_NOT_FOUND`
        //（不是实现级出口）；这里只要求"走到领域实现 + 契约形状"，
        // 正向通路的证据在 `tests/otcp_tools.rs` 与
        // `crates/yeban-otcp/tests/mock_server.rs`。
        (
            "yeban_correct_pitch",
            json!({
                "trackId": "01J8ZQ00000000000000000001",
                "clipId": "01J8ZQ00000000000000000002",
                "keyRoot": 9,
                "scale": "major",
            }),
        ),
        (
            "yeban_correct_pitch_job",
            json!({ "job_id": "otcp-e2e-no-such-job" }),
        ),
        (
            "yeban_correct_pitch_notes",
            json!({
                "trackId": "01J8ZQ00000000000000000001",
                "clipId": "01J8ZQ00000000000000000002",
            }),
        ),
        // 移轨：合法目标位置 ⇒ 提案成功（带内 `success`，不是实现级出口）。
        (
            "yeban_move_track",
            json!({ "trackId": track, "newIndex": move_track_new_index }),
        ),
        // 相位自动对齐：基准轨用夹具真轨、目标轨用不存在的 ID ⇒ 带内
        // `TRACK_NOT_FOUND`（不是实现级出口）；这里只要求"走到领域实现 +
        // 契约形状"，正向通路的证据在 `tests/phase_align_auto_tool.rs`。
        (
            "yeban_auto_align_tracks",
            json!({
                "referenceTrackId": track,
                "targetTrackId": "01J8ZQ00000000000000000009",
                "dryRun": true,
            }),
        ),
        // Songmap A/B 快照对比：两份合法的 1 小节快照 ⇒ `success`
        // （Diff 是入参的纯函数，不要求活跃工程；逐位算术的证据在
        // `tests/compare_song_snapshots.rs`）。
        (
            "compare_song_snapshots",
            json!({
                "snapshot_a": {
                    "schema_version": "1.2",
                    "song_meta": {"total_bars": 1, "duration_sec": 5.0, "base_bpm": 120.0, "key_signature": "C major", "profile": "pop"},
                    "band_definitions_hz": [[20, 60], [60, 250], [250, 500], [500, 2000], [2000, 4000], [4000, 6000], [6000, 10000], [10000, 20000]],
                    "structural_summary": {"climax_bar": 1, "climax_tension": 0.9, "dynamic_range_lu": 8.0, "detected_anomalies": []},
                    "repetition": {"mechanical_index": 0.3, "best_matches": [], "repeated_passages": []},
                    "frequency_clash": {"total_groups": 0, "overall_overlap": 0.0, "bar_overlaps": [], "entries": []},
                    "bar_series": [{"bar": 1, "time_sec": 0.0, "section": "Verse", "tension": 0.3, "valence_hue": 0.5, "lufs_short": -14.0, "lufs_momentary_max": -10.0, "score_dyn": 0.5, "envelope_lo": 0.2, "envelope_hi": 0.8, "target_deviation": 0.0, "density_pitched_onsets_per_beat": 1.0, "density_pitched_duty": 0.5, "density_perc_onsets_per_beat": 1.0, "bands_tilted_db": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]}],
                },
                "snapshot_b": {
                    "schema_version": "1.2",
                    "song_meta": {"total_bars": 1, "duration_sec": 5.0, "base_bpm": 120.0, "key_signature": "C major", "profile": "pop"},
                    "band_definitions_hz": [[20, 60], [60, 250], [250, 500], [500, 2000], [2000, 4000], [4000, 6000], [6000, 10000], [10000, 20000]],
                    "structural_summary": {"climax_bar": 1, "climax_tension": 0.9, "dynamic_range_lu": 8.0, "detected_anomalies": []},
                    "repetition": {"mechanical_index": 0.3, "best_matches": [], "repeated_passages": []},
                    "frequency_clash": {"total_groups": 0, "overall_overlap": 0.0, "bar_overlaps": [], "entries": []},
                    "bar_series": [{"bar": 1, "time_sec": 0.0, "section": "Verse", "tension": 0.5, "valence_hue": 0.5, "lufs_short": -13.0, "lufs_momentary_max": -10.0, "score_dyn": 0.5, "envelope_lo": 0.2, "envelope_hi": 0.8, "target_deviation": 0.0, "density_pitched_onsets_per_beat": 1.0, "density_pitched_duty": 0.5, "density_perc_onsets_per_beat": 1.0, "bands_tilted_db": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]}],
                },
            }),
        ),
        // 鼓机生成：风格 `trap` 缺省建新鼓轨 + `autoMerge` 一次落 main ⇒
        // 带内 `success`；正向通路的证据在 `tests/drum_generate_tool.rs`。
        (
            "yeban_generate_drum_pattern",
            json!({ "style": "trap", "autoMerge": true }),
        ),
        // T-FIX-1145：Logic/ALS 导出。默认构建里只走到"feature 未编译"的
        // 带内 `RENDER_FAILED`；带 feature 的构建会真的写产物，两条正向通路
        // 的判据在 `tests/export_logic_als.rs`。
        (
            "yeban_export_logic",
            json!({ "path": scratch.text("logic-out") }),
        ),
        (
            "yeban_export_als",
            json!({ "path": scratch.text("out.als") }),
        ),
        // T-FIX-2004726：异步母带渲染。start 与 render_master 同参，
        // 真实落盘到 scratch（后台线程渲染，不阻塞本轮）；status 用
        // 未知 renderId 续查 ⇒ 带内 ENTITY_NOT_FOUND + renderNotFound
        //（工具摘要的明文行为；id 取自 render_master.rs 的同名判据
        // `unknown_render_id_is_a_loud_error_with_a_corrective_payload`；
        // 与 correct_pitch_job 的 no-such-job 用例同一写法）。
        (
            "yeban_render_master_start",
            json!({ "format": "wav", "sampleRate": 48000, "path": scratch.text("async-master.wav") }),
        ),
        (
            "yeban_render_master_status",
            json!({ "renderId": "01J8ZR00000000000000NOPE" }),
        ),
        // 冻结 S4：冻结建提案（成功）；解冻在未冻结轨上走带内 CONFLICT + notFrozen
        //（带内错误即"走到领域实现 + 契约形状"），三条正向/重复路径在
        // tests/freeze_tools.rs 里单独钉。
        ("yeban_freeze_track", json!({ "trackId": track })),
        ("yeban_unfreeze_track", json!({ "trackId": track })),
        // 关闭放最后: 前面的用例都要有活跃工程。
        ("yeban_close_project", json!({ "saveFirst": false })),
    ];
    assert_eq!(arguments.len(), TOOLS.len(), "每个注册的工具都要有用例");
    for (name, arguments) in arguments {
        let (status, outcome) = call_raw(&mut dispatcher, &auth, name, arguments);
        // 渲染器接线之后, 工具路径上不再有任何实现级出口: 全部必须是带内 ToolResponse。
        assert_eq!(status, 200, "{name} 不得返回 JSON-RPC 层错误");
        let result = outcome
            .unwrap_or_else(|error| panic!("{name} 不该有实现级错误 (渲染器已接线): {error:?}"));
        assert!(
            matches!(result["status"].as_str(), Some("success" | "error")),
            "{name} 必须是契约形状的 ToolResponse: {result}"
        );
        if let Some(code) = result["error"]["code"].as_str() {
            assert_ne!(code, "NOT_IMPLEMENTED", "{name} 不得伪造实现级码");
            assert!(
                ErrorCode::SCHEMA_CONTRACT
                    .iter()
                    .any(|known| known.as_str() == code),
                "{name} 的错误码必须在契约里: {code}"
            );
        }
    }
}

#[test]
fn open_save_close_round_trip_preserves_bytes_on_disk() {
    let scratch = Scratch::new("round-trip");
    let (mut dispatcher, auth) = dispatcher();
    let (path, original) = scratch.write_project("demo.yeban");
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["data"]["locked"], true);
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    assert!(lock.is_file(), "排他打开必须创建锁文件");

    // 打开后立刻保存 ⇒ 内容未变 ⇒ 默认跳过（force 才有意义）。
    let skipped = call(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_eq!(skipped["data"]["skipped"], true);
    assert_eq!(skipped["data"]["saved"], false);

    // 真改一次工程再保存 ⇒ 磁盘字节改变（含新提交，容器字节必然不同）。
    let track = macro_track(&dispatcher);
    let proposal = propose_macro(&mut dispatcher, &auth, &track, 0.85);
    call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "改" }),
    );
    let saved = call(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_eq!(saved["data"]["saved"], true, "{saved}");
    let after = fs::read(&path).expect("读");
    assert_ne!(after, original, "保存必须写出新内容");
    assert_eq!(
        &after[..4],
        b"PK\x03\x04",
        "ARCH-SEC-003: `yeban_save_project` 写出的必须是 ZIP 容器（D43 之后唯一工程格式）"
    );
    assert_eq!(saved["data"]["format"], "yeban-container");

    // 关闭 ⇒ 释放锁 + 清空会话。
    let closed = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["data"]["closed"], true);
    assert_eq!(closed["data"]["releasedLock"], true);
    assert!(!lock.exists(), "关闭必须释放 .yeban.lock");
    assert!(dispatcher.domain().active_project().is_none());
    let again = call(&mut dispatcher, &auth, "yeban_close_project", json!({}));
    assert_domain_error(&again, "NO_ACTIVE_PROJECT", "重复关闭");
}

#[test]
fn opening_a_locked_project_is_project_locked_and_leaves_it_alone() {
    // `MUST-GATE-008` 的端到端判决: 占用 = **OS 建议锁被内核持有**,
    // 不是"锁文件存在"。因此这条判据必须由**真的持有建议锁**的第二个句柄来制造,
    // 而不是手写一个 JSON 文件（手写文件在新语义下恰好是"崩溃遗留 ⇒ 可接管"）。
    let scratch = Scratch::new("locked");
    let (mut dispatcher, auth) = dispatcher();
    let (path, original) = scratch.write_project("demo.yeban");
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    let other_opener = hold_exclusive_advisory_lock(&lock);

    let outcome = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_domain_error(&outcome, "PROJECT_LOCKED", "锁被占用");
    assert_eq!(
        outcome["error"]["data"]["lockFile"],
        lock.display().to_string()
    );
    assert!(outcome["error"]["data"]["holder"].is_string());
    assert_eq!(
        outcome["error"]["data"]["advisoryLockHeld"], true,
        "PROJECT_LOCKED 的载荷必须说明占用来自内核建议锁: {outcome}"
    );
    // R20: `heartbeatAgeSecs` 是**随时间变化**的诊断量 ⇒ 只钉"非负整数"的**形态**,
    // 绝不钉数值。本夹具写入的锁元数据不含 `last_heartbeat`,锁元数据解析按 0 兜底,
    // 于是该年龄实际等于当前 Unix 秒 —— 任何针对它的数值比较都必然随墙上时钟漂移,
    // 因此这里不做精确相等, 也不设上界。
    assert!(
        outcome["error"]["data"]["heartbeatAgeSecs"]
            .as_u64()
            .is_some(),
        "PROJECT_LOCKED 的诊断载荷必须带非负整数心跳年龄（只判形态, 不判数值）: {outcome}"
    );
    assert!(dispatcher.domain().active_project().is_none());
    assert_eq!(fs::read(&path).expect("读"), original);

    // 只读打开也要观察到排他锁（读者与写者互斥）。
    let read_only = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "readOnly": true }),
    );
    assert_domain_error(&read_only, "PROJECT_LOCKED", "只读也要拒绝");

    // 释放建议锁之后可以打开 —— 注意此时锁文件**仍然存在**,
    // 证明占用判定来自建议锁而不是文件存在性。
    drop(other_opener);
    assert!(lock.exists(), "释放建议锁不删文件（本判据的前提）");
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(
        opened["data"]["tookOverStaleLock"], true,
        "无人持有的锁文件必须被判为陈旧并接管: {opened}"
    );
}

#[test]
fn only_one_project_can_be_active_at_a_time() {
    let scratch = Scratch::new("single-active");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let (second, _bytes) = scratch.write_project("second.yeban");
    let outcome = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": second.display().to_string() }),
    );
    assert_domain_error(&outcome, "CONFLICT", "同时打开两个工程");
    assert_eq!(
        outcome["error"]["data"]["activePath"],
        scratch.text("demo.yeban")
    );
}

#[test]
fn propose_section_creates_a_real_section_and_is_deterministic() {
    let scratch = Scratch::new("section");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let before = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .sections
        .len();

    let arguments = json!({
        "sectionName": "Chorus", "stylePreset": "synthwave", "bars": 8, "scale": "C minor",
        // 这条判据比的是**完整 op 载荷**的逐字节确定性 ⇒ 显式索取它
        // （缺省只回结构化字段, 见 `yeban_mcp::tools::INCLUDE_OPS_PARAM`）。
        "includeOps": true,
    });
    // 同一基态下的两条提案：确定性身份 ⇒ 载荷必须**逐字节**相同。
    let first = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        arguments.clone(),
    );
    assert_eq!(first["status"], "success", "{first}");
    assert_eq!(first["data"]["projectUnchanged"], true);
    // 判据 ⑧：曾经的假阻塞声明（`ADR-0001` D27 之后已不成立）必须消失，
    // 且它是**从真实 opKinds 推导**出来的 —— op 在，响应就不许喊缺。
    assert_eq!(
        first["data"]["unwired"],
        json!([]),
        "片段池与声部连接都已由 AddClip/AddRoutingNode/ConnectRouting 接线: {first}"
    );
    let kinds: Vec<String> = first["data"]["proposal"]["opKinds"]
        .as_array()
        .expect("opKinds")
        .iter()
        .map(|kind| kind.as_str().expect("名字").to_owned())
        .collect();
    for required in [
        "AddClip",
        "AddTrack",
        "AddClipPlacement",
        "AddRoutingNode",
        "ConnectRouting",
    ] {
        assert!(
            kinds.iter().any(|kind| kind.as_str() == required),
            "缺少 {required}: {kinds:?}"
        );
    }
    // "将要做什么"的派生清单与真实 op 数量一致。
    assert_eq!(
        first["data"]["willCreate"]["opCount"], first["data"]["proposal"]["opCount"],
        "{first}"
    );
    assert_eq!(
        first["data"]["willCreate"]["clipPoolEntries"]
            .as_array()
            .map(Vec::len),
        Some(3),
        "synthwave 的走向全是三和弦 ⇒ theory 推出 3 声部 ⇒ 3 条片段池条目: {first}"
    );
    assert_eq!(
        first["data"]["willCreate"]["routingEdges"]
            .as_array()
            .map(Vec::len),
        Some(3),
        "3 条声部连接: {first}"
    );

    let second = call(&mut dispatcher, &auth, "yeban_propose_section", arguments);
    assert_eq!(
        op_bodies(&first["data"]["proposal"]),
        op_bodies(&second["data"]["proposal"]),
        "确定性身份: 同一请求必须产出同一份领域 op 载荷（含确定性身份）"
    );
    assert_ne!(
        first["data"]["proposal"]["proposalId"], second["data"]["proposal"]["proposalId"],
        "提案身份本身必须是新的（不能两条提案抢同一个分支）"
    );

    let proposal_id = first["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    // 工程内容确实没变（提案在隔离分支上）。
    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .sections
            .len(),
        before
    );

    call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "章节骨架" }),
    );
    let project = dispatcher.domain().active_project().expect("工程");
    assert_eq!(project.sections.len(), before + 1, "合并后必须有新段落");
    assert!(project.sections.values().any(|s| s.name == "Chorus"));
    let parts = project
        .tracks
        .values()
        .filter(|track| track.name.starts_with("Chorus · "))
        .count();
    assert_eq!(
        parts, 3,
        "synthwave 的典型走向全是三和弦 ⇒ 3 个声部: {parts}"
    );
    project.validate().expect("合并后必须合法");
}

/// 判据 ③（`line/theory-wiring`，`ADR-0001` D49）：未知风格仍然 ⇒ `STYLE_NOT_FOUND`，
/// 而且候选清单**就是** `yeban-theory` 的流派 ID 清单 —— 错误语义没有因为换来源而放松。
#[test]
fn propose_section_unknown_style_is_rejected_with_the_theory_catalogue() {
    let scratch = Scratch::new("section-style");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let before = project_bytes(&dispatcher);

    let outcome = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Chorus", "stylePreset": "yeban_unknown_style", "bars": 4 }),
    );
    assert_domain_error(&outcome, "STYLE_NOT_FOUND", "未知风格预设");
    let presets: Vec<&str> = outcome["error"]["data"]["availablePresets"]
        .as_array()
        .expect("availablePresets")
        .iter()
        .filter_map(|name| name.as_str())
        .collect();
    assert!(presets.contains(&"synthwave"), "{presets:?}");
    assert!(presets.contains(&"lo_fi_hip_hop"), "{presets:?}");
    assert!(
        presets.len() > 100,
        "候选清单必须来自 theory 的整库流派: {}",
        presets.len()
    );
    assert_eq!(project_bytes(&dispatcher), before, "失败不得改工程");
    assert_eq!(dispatcher.domain().proposal_count(), 0, "失败不得留下提案");

    // 反向：theory 里**存在**的 ID 必须被接受 —— `polka` 曾经被本地 4 行表挡住，
    // 现在它来自 `GenreLibrary::ids()`。
    let accepted = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Polka", "stylePreset": "polka", "bars": 2, "dryRun": true }),
    );
    assert_eq!(accepted["status"], "success", "{accepted}");
}

/// T-FIX-1149：`STYLE_NOT_FOUND` 的 `accepted` 被截断时必须标明总数与完整来源；
/// 伞形词 `edm` / `electronic` 必须给出可用 `suggested`，无意义值不得编造建议。
#[test]
fn propose_section_style_not_found_suggests_umbrella_aliases() {
    let scratch = Scratch::new("section-style-suggest");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    for alias in ["edm", "electronic"] {
        let outcome = call(
            &mut dispatcher,
            &auth,
            "yeban_propose_section",
            json!({ "sectionName": "Drop", "stylePreset": alias, "bars": 4 }),
        );
        assert_domain_error(&outcome, "STYLE_NOT_FOUND", alias);
        let data = &outcome["error"]["data"];
        let suggested: Vec<&str> = data["suggested"]
            .as_array()
            .expect("suggested 数组")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            suggested.iter().any(|candidate| [
                "house",
                "deep_house",
                "minimal_techno",
                "drum_and_bass"
            ]
            .contains(candidate)),
            "{alias}: 必须引向至少一组可用流派, got {suggested:?}"
        );
        let presets = data["availablePresets"].as_array().expect("完整清单");
        assert_eq!(
            presets.len(),
            data["acceptedTotal"].as_u64().expect("acceptedTotal") as usize,
            "{alias}: acceptedTotal 必须是完整清单长度"
        );
        assert_eq!(data["acceptedTruncated"], true, "{alias}: 截断必须显式标记");
        assert_eq!(
            data["acceptedSource"], "availablePresets",
            "{alias}: 必须指向承载完整清单的字段"
        );
        assert!(
            presets.len() > data["accepted"].as_array().expect("accepted").len(),
            "{alias}: 本例必须真的发生截断"
        );
    }

    let nonsense = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Drop", "stylePreset": "not_a_real_genre_zzz", "bars": 4 }),
    );
    assert_domain_error(&nonsense, "STYLE_NOT_FOUND", "无意义值");
    assert_eq!(
        nonsense["error"]["data"]["suggested"],
        json!([]),
        "无意义值不得编造建议"
    );

    let accepted = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Drop", "stylePreset": "house", "bars": 2, "dryRun": true }),
    );
    assert_eq!(accepted["status"], "success", "{accepted}");
}

/// 判据 ① + ②：合并之后工程里**真的**多出骨架（段落 / 片段池条目 / 摆放）与
/// 声部连接（路由节点 / 路由边，含方向与类型）。
#[test]
fn propose_section_merge_writes_the_skeleton_and_the_voice_routing() {
    let scratch = Scratch::new("skeleton");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let before = dispatcher.domain().active_project().cloned().expect("工程");
    let bus = before.master_bus_track_id;

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Drop", "stylePreset": "orchestral_film_score", "bars": 6 }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "骨架" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher.domain().active_project().expect("工程");

    // ① 骨架：段落 / 片段池条目 / 摆放 / 音轨的具体增量。
    assert_eq!(after.sections.len(), before.sections.len() + 1);
    assert_eq!(
        after.clip_pool.len(),
        before.clip_pool.len() + 3,
        "3 个声部"
    );
    assert_eq!(after.tracks.len(), before.tracks.len() + 3);
    let mut new_tracks = 0;
    for (id, track) in &after.tracks {
        if before.tracks.contains_key(id) {
            assert!(before.tracks[id].clips == track.clips, "既有音轨不得被改");
            continue;
        }
        new_tracks += 1;
        assert_eq!(track.kind, yeban_model::TrackKind::Midi);
        assert!(track.name.starts_with("Drop · "), "{}", track.name);
        assert_eq!(track.clips.len(), 1, "每个声部恰好一个摆放");
        let placement = track.clips.values().next().expect("摆放");
        let entry = after.clip_pool.get(&placement.clip_id).expect("片段池条目");
        assert!(
            !before.clip_pool.contains_key(&placement.clip_id),
            "摆放必须指向**新**条目"
        );
        assert!(
            entry.content.notes().is_some_and(|notes| !notes.is_empty()),
            "配器骨架的片段必须带真实材料"
        );
        assert_eq!(placement.start_tick, 15_360, "接在最后一个段落之后");
        assert_eq!(placement.duration_ticks, 3_840 * 6);
    }
    assert_eq!(new_tracks, 3);

    // ② 声部连接：节点集合 + 边的方向与类型。
    let new_nodes: Vec<_> = after
        .routing_graph
        .nodes
        .iter()
        .filter(|node| !before.routing_graph.nodes.contains(node))
        .collect();
    assert_eq!(new_nodes.len(), 3, "每个声部一个路由节点");
    let new_edges: Vec<_> = after
        .routing_graph
        .edges
        .iter()
        .filter(|(id, _)| !before.routing_graph.edges.contains_key(id))
        .map(|(_, edge)| edge)
        .collect();
    assert_eq!(new_edges.len(), 3, "每个声部一条声部连接");
    for edge in &new_edges {
        assert_eq!(
            edge.kind,
            yeban_model::RoutingKind::TrackToBus,
            "声部 → 总线的类型"
        );
        assert_eq!(edge.destination_node, bus, "方向: 声部 → 主总线");
        assert!(new_nodes.contains(&&edge.source_node), "{edge:?}");
        assert_eq!(edge.gain_db, None, "单位增益 = None");
    }
    after.validate().expect("合并后必须合法");
}

/// 判据 ③：把提案批次的 op **逐条逆过来**，工程逐字节回到调用前。
#[test]
fn propose_section_ops_are_reversible_byte_for_byte() {
    let scratch = Scratch::new("section-reverse");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let before = dispatcher.domain().active_project().cloned().expect("工程");

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Verse", "stylePreset": "lo_fi_hip_hop", "bars": 4, "scale": "D dorian" }),
    );
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let record = {
        use std::str::FromStr as _;
        let id = yeban_model::EntityId::from_str(&proposal_id).expect("ULID");
        dispatcher.domain().proposal(&id).expect("提案记录").clone()
    };
    assert!(
        record
            .ops
            .iter()
            .any(|stamped| stamped.op.name() == "AddClip")
    );
    assert!(
        record
            .ops
            .iter()
            .any(|stamped| stamped.op.name() == "ConnectRouting")
    );

    call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "骨架" }),
    );
    let after = dispatcher.domain().active_project().cloned().expect("工程");
    assert_ne!(after, before, "合并必须真的改工程");

    // 用 **model 的 invert** 逐步回滚（本 crate 不写第二套逆操作）。
    let mut undone = after;
    for stamped in record.ops.iter().rev() {
        stamped
            .apply_inverse(&mut undone)
            .expect("逆操作必须可构造可施加");
    }
    assert_eq!(
        serde_json::to_string(&undone).expect("序列化"),
        serde_json::to_string(&before).expect("序列化"),
        "invert 之后必须回到合并前的逐字节状态"
    );
}

/// 判据 ④：`dryRun` 预览给出"将要做什么"，且工程一个字节都不动。
#[test]
fn propose_section_dry_run_previews_without_touching_bytes() {
    let scratch = Scratch::new("section-preview");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let before = project_bytes(&dispatcher);
    let commits_before = dispatcher.domain().commit_count();
    let proposals_before = dispatcher.domain().proposal_count();

    let planned = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Intro", "stylePreset": "folk", "bars": 2,
            "scale": "G major", "dryRun": true,
            // "预览必须给出完整 op 载荷"这条能力由 `includeOps` 显式打开
            // （缺省形状是结构化字段, 见 `yeban_mcp::tools::INCLUDE_OPS_PARAM`）。
            "includeOps": true
        }),
    );
    assert_eq!(planned["status"], "success", "{planned}");
    assert_eq!(planned["data"]["dryRun"], true);
    assert_eq!(planned["data"]["stateUnchanged"], true);
    let preview = &planned["data"]["preview"];
    assert_eq!(preview["kind"], "section");
    assert_eq!(preview["willCreate"]["opCount"], preview["opCount"]);
    assert_eq!(
        preview["willCreate"]["tracks"].as_array().map(Vec::len),
        Some(3),
        "folk 3 个声部: {planned}"
    );
    assert_eq!(
        preview["willCreate"]["sections"][0]["name"], "Intro",
        "{planned}"
    );
    assert!(
        preview["ops"].as_array().is_some_and(|ops| !ops.is_empty()),
        "预览必须给出完整 op 载荷"
    );

    assert_eq!(project_bytes(&dispatcher), before, "dryRun 不得改工程字节");
    assert_eq!(dispatcher.domain().commit_count(), commits_before);
    assert_eq!(dispatcher.domain().proposal_count(), proposals_before);
}

/// 判据 ⑤：片段池缺件 ⇒ **明确**的 `CLIP_NOT_FOUND`（不是 panic、不是空工程、不是 unwired）。
#[test]
fn propose_section_without_usable_material_is_a_clear_clip_not_found() {
    let scratch = Scratch::new("section-no-material");
    let (mut dispatcher, auth) = dispatcher();
    let path = write_project_of(&scratch, "naked.yeban", &project_without_midi_material());
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let before = project_bytes(&dispatcher);

    let outcome = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 4 }),
    );
    assert_domain_error(&outcome, "CLIP_NOT_FOUND", "没有可用材料");
    assert_eq!(
        outcome["error"]["data"]["missing"], "usableClipPoolEntries",
        "{outcome}"
    );
    assert!(
        outcome["error"]["data"]["why"].is_string(),
        "必须说明缺什么: {outcome}"
    );
    assert_eq!(outcome["error"]["data"]["requiredParts"], 3);
    assert!(
        outcome["data"].get("unwired").is_none(),
        "不许用 unwired 含糊带过: {outcome}"
    );
    assert_eq!(project_bytes(&dispatcher), before, "失败不得改工程");
    assert_eq!(dispatcher.domain().proposal_count(), 0, "失败不得留下提案");
}

/// **needs-8 的关闭判据**（`docs/ledger/tools-domain-notes.md:283`）：空材料工程
/// 做不了配器 ⇒ 现在有一条**材料创建**的路，且它真的把死角打开。
///
/// 这条判据故意把**同一份工程**走两遍：先证明死角存在（`CLIP_NOT_FOUND`），
/// 再用 `yeban_edit_notes {create: true}` 造出 MIDI 材料、合并、然后证明
/// `yeban_propose_section` **成功**。把 `create` 那一半摘掉，第 ③ 段立刻变红。
#[test]
fn needs_8_create_true_supplies_the_midi_material_arranging_requires() {
    let scratch = Scratch::new("needs-8");
    let (mut dispatcher, auth) = dispatcher();
    let path = write_project_of(&scratch, "naked.yeban", &project_without_midi_material());
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");

    // ① 负样本本身必须真的"没有可用材料"（否则下面测的不是 needs-8）。
    let project = dispatcher.domain().active_project().expect("工程").clone();
    assert!(
        !project.clip_pool.is_empty(),
        "负样本里仍有非 MIDI 片段（否则下面那条恒真）"
    );
    assert!(
        project
            .clip_pool
            .values()
            .all(|entry| entry.content.notes().is_none()),
        "负样本里不得有 MIDI 片段"
    );
    let source_track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("样本里必须有 MIDI 音轨")
        .id
        .to_canonical_string();

    // ② 死角：配器要材料，工程没有，任何既有工具也给不出来。
    let blocked = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 4 }),
    );
    assert_domain_error(&blocked, "CLIP_NOT_FOUND", "空材料工程配器必须响亮失败");
    assert_eq!(
        blocked["error"]["data"]["missing"], "usableClipPoolEntries",
        "{blocked}"
    );

    // ③ 材料创建：`create: true` ⇒ 恰好一条 `Op::AddClip`，内容 = 两条 `add`。
    let clip_id = yeban_mcp::domain::ids::deterministic_id("clip:needs-8:e2e");
    let clip_id = clip_id.to_canonical_string();
    let bytes_before = project_bytes(&dispatcher);
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": source_track,
            "clipId": clip_id,
            "clipName": "Motif",
            "create": true,
            "includeOps": true,
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
                {"kind": "add", "note": {"startTick": 480, "pitch": 67, "durationTicks": 480}},
            ],
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(created["data"]["proposal"]["kind"], "notes", "{created}");
    assert_eq!(
        created["data"]["willCreate"]["opKinds"],
        json!(["AddClip"]),
        "整批 `add` 必须折成**一条** AddClip: {created}"
    );
    assert_eq!(
        created["data"]["willCreate"]["clipPoolEntries"],
        json!([{ "id": clip_id, "name": "Motif", "notes": 2 }]),
        "{created}"
    );
    assert_eq!(
        created["data"]["projectUnchanged"], true,
        "提案不得直接改工程: {created}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "提案不得改工程字节"
    );

    // ④ 合并 ⇒ 池子里真的多了一条 MIDI 材料。
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "材料" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher.domain().active_project().expect("工程").clone();
    assert_eq!(
        after.clip_pool.len(),
        project.clip_pool.len() + 1,
        "池子里必须恰好多一条"
    );
    let entry = after
        .clip_pool
        .values()
        .find(|entry| entry.id.to_canonical_string() == clip_id)
        .expect("池里必须有新片段");
    assert_eq!(entry.name, "Motif");
    assert_eq!(
        entry.content.notes().map(std::collections::BTreeMap::len),
        Some(2)
    );
    // 材料只在池子里 —— 本工具不摆放（如实口径，不是缺陷）。
    assert!(
        !after.tracks.is_empty(),
        "工程必须至少有一条音轨（否则下面那条恒真）"
    );
    assert!(
        after.tracks.values().all(|track| track
            .clips
            .values()
            .all(|p| p.clip_id.to_canonical_string() != clip_id)),
        "`create: true` 不摆放 (摆放是 AddClipPlacement 的事)"
    );

    // ⑤ 死角**打开**：同一个请求现在成功，且骨架的每个声部都带真实材料。
    let arranged = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 4 }),
    );
    assert_eq!(
        arranged["status"], "success",
        "有了 MIDI 材料之后配器必须成功: {arranged}"
    );
    assert_eq!(
        arranged["data"]["willCreate"]["opKinds"]
            .as_array()
            .map(|kinds| kinds.iter().filter(|kind| *kind == "AddClip").count()),
        Some(3),
        "3 个声部各一条新片段: {arranged}"
    );
}

/// T-FIX-650：`create: true` 同批 `add` + `setTrackName` —— 工具层真的接上了，
/// 提案里既有 `AddClip` 也有 `SetTrackName`，合并后片段建成且轨名更新。
#[test]
fn fix_650_create_true_allows_track_metadata_in_same_batch() {
    let scratch = Scratch::new("fix-650-track-metadata");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let source_track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("样本里必须有 MIDI 音轨")
        .id
        .to_canonical_string();
    let new_name = "T-FIX-650 e2e renamed";
    let clip_id =
        yeban_mcp::domain::ids::deterministic_id("clip:fix-650:e2e-metadata").to_canonical_string();

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": source_track,
            "clipId": clip_id,
            "clipName": "Motif",
            "create": true,
            "includeOps": true,
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
                {"kind": "setTrackName", "trackId": source_track, "name": new_name},
            ],
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let op_kinds = created["data"]["willCreate"]["opKinds"]
        .as_array()
        .expect("opKinds 数组");
    let op_kinds: Vec<&str> = op_kinds.iter().filter_map(Value::as_str).collect();
    assert!(op_kinds.contains(&"AddClip"), "{created}");
    assert!(op_kinds.contains(&"SetTrackName"), "{created}");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T-FIX-650" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher.domain().active_project().expect("工程").clone();
    let track = after
        .tracks
        .values()
        .find(|track| track.id.to_canonical_string() == source_track)
        .expect("目标音轨");
    assert_eq!(track.name, new_name);
    assert!(
        after
            .clip_pool
            .values()
            .any(|entry| entry.id.to_canonical_string() == clip_id),
        "片段必须与轨名更新同批落盘"
    );
}

/// T-FIX-830：`create: true` 省略 `clipId` ⇒ 服务端确定性派生新身份，
/// 回执 `willCreate.clipPoolEntries[].id` 回传；显式 ID 旧路径不变。
/// 另钉两条派生语义：同请求两次派生同一身份；内容完全相同的再次创建在
/// 合并后命中同一身份而 `CONFLICT`（要建内容相同的第二份请显式给 `clipId`）。
#[test]
fn create_true_without_clip_id_is_server_minted() {
    let scratch = Scratch::new("create-minted");
    let (mut dispatcher, auth) = dispatcher();
    let path = write_project_of(&scratch, "naked.yeban", &project_without_midi_material());
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let source_track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("样本里必须有 MIDI 音轨")
        .id
        .to_canonical_string();

    // ① 省略 clipId 的 create 成功，回执含新片段 ID（26 字符 ULID，非占位 nil）。
    let arguments = json!({
        "trackId": source_track,
        "clipName": "Minted",
        "create": true,
        "includeOps": true,
        "ops": [
            {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
            {"kind": "add", "note": {"startTick": 480, "pitch": 67, "durationTicks": 480}},
        ],
    });
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        arguments.clone(),
    );
    assert_eq!(created["status"], "success", "{created}");
    let minted = created["data"]["willCreate"]["clipPoolEntries"][0]["id"]
        .as_str()
        .expect("回执必须含新片段 ID")
        .to_owned();
    assert_eq!(minted.len(), 26, "派生身份必须是 26 字符 ULID: {minted}");
    assert_ne!(
        minted, "00000000000000000000000000",
        "派生身份不得是占位 nil: {minted}"
    );
    assert_eq!(
        created["data"]["willCreate"]["clipPoolEntries"][0]["name"], "Minted",
        "{created}"
    );
    assert_eq!(
        created["data"]["willCreate"]["clipPoolEntries"][0]["notes"], 2,
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["description"],
        format!("edit_notes create {minted}"),
        "提案描述必须点名派生身份: {created}"
    );

    // ② 同请求再调一次（合并前）⇒ 同一派生身份（确定性派生）。
    let again = call(&mut dispatcher, &auth, "yeban_edit_notes", arguments);
    assert_eq!(again["status"], "success", "{again}");
    assert_eq!(
        again["data"]["willCreate"]["clipPoolEntries"][0]["id"], minted,
        "同请求必须派生同一身份: {again}"
    );

    // ③ 合并 ⇒ 池子里真的多了一条以该身份命名的 MIDI 材料。
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T-FIX-830" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher.domain().active_project().expect("工程").clone();
    let entry = after
        .clip_pool
        .values()
        .find(|entry| entry.id.to_canonical_string() == minted)
        .expect("池里必须有派生身份的新片段");
    assert_eq!(entry.name, "Minted");
    assert_eq!(
        entry.content.notes().map(std::collections::BTreeMap::len),
        Some(2)
    );

    // ④ 内容完全相同的再次创建（合并后）⇒ 命中同一身份而 CONFLICT。
    let bytes_before = project_bytes(&dispatcher);
    let clash = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": source_track,
            "clipName": "Minted",
            "create": true,
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
                {"kind": "add", "note": {"startTick": 480, "pitch": 67, "durationTicks": 480}},
            ],
        }),
    );
    assert_domain_error(&clash, "CONFLICT", "内容相同的再次创建必须撞库");
    assert_eq!(clash["error"]["data"]["reason"], "clipAlreadyExists");
    assert_eq!(clash["error"]["data"]["clipId"], minted, "{clash}");
    assert_eq!(project_bytes(&dispatcher), bytes_before, "失败不得改工程");

    // ⑤ 显式 ID 旧路径不变：显式给新身份 ⇒ 成功且回执就是给的那个身份。
    let explicit = yeban_mcp::domain::ids::deterministic_id("clip:830:explicit");
    let explicit = explicit.to_canonical_string();
    let created_explicit = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": source_track, "clipId": explicit, "clipName": "Explicit",
            "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 72, "durationTicks": 480}}],
        }),
    );
    assert_eq!(created_explicit["status"], "success", "{created_explicit}");
    assert_eq!(
        created_explicit["data"]["willCreate"]["clipPoolEntries"][0]["id"], explicit,
        "显式 ID 必须原样回传: {created_explicit}"
    );

    // ⑥ 空 ops 的 create（T-FIX-41）省略 clipId 也能派生身份。
    let created_empty = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({ "trackId": source_track, "create": true, "ops": [] }),
    );
    assert_eq!(created_empty["status"], "success", "{created_empty}");
    let empty_minted = created_empty["data"]["willCreate"]["clipPoolEntries"][0]["id"]
        .as_str()
        .expect("空片段也必须有派生身份")
        .to_owned();
    assert_eq!(empty_minted.len(), 26, "{empty_minted}");
    assert_ne!(empty_minted, minted, "空片段与有音符的片段身份必须不同");
}

/// ⭐ T-FIX-563：按名改轨 + 按名编辑片段 —— 名字/序号寻址走完整条管线。
///
/// 1. `trackName` 改轨名（`setTrackName` 条目仍自带 `trackId`，那是条目自己的寻址；
///    顶层 `trackName` 解析的是信封轨）；
/// 2. `trackName` + `clipName` 加音符；
/// 3. 两次回执都带 `resolvedIds`（解析出的身份）与 `nextStep`（merge 工具 + proposalId，
///    与 `pendingMerge: true` 一致）；
/// 4. 合并后轨名与音符真的落盘。
#[test]
fn fix_563_name_addressing_renames_track_and_edits_clip_by_name() {
    let scratch = Scratch::new("fix-563-name-addressing");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let lead = project
        .tracks
        .values()
        .find(|track| track.name == "Lead")
        .expect("样本里必须有 Lead 轨");
    let lead_id = lead.id.to_canonical_string();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.name == "Clip")
        .expect("样本里必须有 Clip 片段");
    let clip_id = clip.id.to_canonical_string();

    // ① 按名改轨。
    let renamed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackName": "Lead",
            "ops": [{"kind": "setTrackName", "trackId": lead_id, "name": "Lead Renamed"}],
        }),
    );
    assert_eq!(renamed["status"], "success", "{renamed}");
    assert_eq!(
        renamed["data"]["resolvedIds"]["trackId"], lead_id,
        "{renamed}"
    );
    assert_eq!(renamed["data"]["pendingMerge"], true, "{renamed}");
    assert_eq!(
        renamed["data"]["nextStep"]["tool"], "yeban_merge_proposal",
        "{renamed}"
    );
    assert_eq!(
        renamed["data"]["nextStep"]["proposalId"], renamed["data"]["proposal"]["proposalId"],
        "{renamed}"
    );
    merge(&mut dispatcher, &auth, &renamed, "T-FIX-563 rename by name");
    let after = dispatcher.domain().active_project().expect("工程").clone();
    let track = after
        .tracks
        .values()
        .find(|track| track.id.to_canonical_string() == lead_id)
        .expect("目标音轨");
    assert_eq!(track.name, "Lead Renamed");

    // ② 按名编辑片段（用改名后的轨名，证明解析读的是当前工程）。
    let edited = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackName": "Lead Renamed",
            "clipName": "Clip",
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 72, "durationTicks": 480}}],
        }),
    );
    assert_eq!(edited["status"], "success", "{edited}");
    assert_eq!(
        edited["data"]["resolvedIds"]["trackId"], lead_id,
        "{edited}"
    );
    assert_eq!(edited["data"]["resolvedIds"]["clipId"], clip_id, "{edited}");
    assert_eq!(
        edited["data"]["nextStep"]["tool"], "yeban_merge_proposal",
        "{edited}"
    );
    merge(&mut dispatcher, &auth, &edited, "T-FIX-563 edit by name");
    let after = dispatcher.domain().active_project().expect("工程").clone();
    let entry = after
        .clip_pool
        .values()
        .find(|entry| entry.id.to_canonical_string() == clip_id)
        .expect("目标片段");
    let notes = entry.content.notes().expect("MIDI 片段必须有音符");
    assert!(
        notes
            .iter()
            .any(|(_, note)| note.pitch == 72 && note.start_tick == 0),
        "按名加的音符必须落盘: {notes:?}"
    );
}

/// ⭐ T-FIX-563：多义命中响亮报错并给候选（id＋name＋位置），且工程一位不动。
///
/// 先把 Bass 改名成 Lead（两条轨同名），再按名寻址 ⇒ 必须拒绝；再建第二个同名
/// Clip ⇒ 按片段名寻址也必须拒绝。两条拒绝都带 `candidates`，且工程字节不变。
#[test]
fn fix_563_ambiguous_name_errors_with_candidates_and_changes_nothing() {
    let scratch = Scratch::new("fix-563-ambiguous-name");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let lead_id = project
        .tracks
        .values()
        .find(|track| track.name == "Lead")
        .expect("样本里必须有 Lead 轨")
        .id
        .to_canonical_string();
    let bass_id = project
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .expect("样本里必须有 Bass 轨")
        .id
        .to_canonical_string();
    let clip_id = project
        .clip_pool
        .values()
        .find(|entry| entry.name == "Clip")
        .expect("样本里必须有 Clip 片段")
        .id
        .to_canonical_string();

    // 两条轨同名：Bass → Lead。
    let renamed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": bass_id,
            "ops": [{"kind": "setTrackName", "trackId": bass_id, "name": "Lead"}],
        }),
    );
    assert_eq!(renamed["status"], "success", "{renamed}");
    merge(&mut dispatcher, &auth, &renamed, "T-FIX-563 make two Leads");

    let bytes_before = project_bytes(&dispatcher);

    // ① 多义轨名 ⇒ 拒绝，带 2 条候选（id＋name＋位置）。
    let ambiguous = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"trackName": "Lead", "macroIndex": 0, "value": 0.5}),
    );
    assert_eq!(ambiguous["status"], "error", "{ambiguous}");
    assert_eq!(
        ambiguous["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{ambiguous}"
    );
    assert_eq!(
        ambiguous["error"]["data"]["reason"], "ambiguousTrackName",
        "{ambiguous}"
    );
    let candidates = ambiguous["error"]["data"]["candidates"]
        .as_array()
        .expect("候选数组");
    assert_eq!(candidates.len(), 2, "{ambiguous}");
    for candidate in candidates {
        assert_eq!(candidate["name"], "Lead", "{ambiguous}");
        assert!(candidate["trackId"].as_str().is_some(), "{ambiguous}");
        assert!(candidate["index"].is_u64(), "{ambiguous}");
    }
    assert!(
        candidates.iter().any(|c| c["trackId"] == lead_id)
            && candidates.iter().any(|c| c["trackId"] == bass_id),
        "候选必须覆盖两条同名轨: {ambiguous}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "多义拒绝必须一位都不改工程"
    );

    // ② 建第二个同名 Clip（create:true 时 clipName 是新建片段的名字）。
    let second_clip_id =
        yeban_mcp::domain::ids::deterministic_id("clip:fix-563:second-clip").to_canonical_string();
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead_id,
            "clipId": second_clip_id,
            "clipName": "Clip",
            "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}],
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    merge(&mut dispatcher, &auth, &created, "T-FIX-563 second Clip");
    let bytes_before = project_bytes(&dispatcher);

    // ③ 多义片段名 ⇒ 拒绝，带 2 条候选（id＋name＋摆放位置）。
    // 注意：此时已有两条轨同名 "Lead"，轨必须用 `trackId` 定死，只让 `clipName` 多义。
    let ambiguous = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead_id,
            "clipName": "Clip",
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 72, "durationTicks": 480}}],
        }),
    );
    assert_eq!(ambiguous["status"], "error", "{ambiguous}");
    assert_eq!(
        ambiguous["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{ambiguous}"
    );
    assert_eq!(
        ambiguous["error"]["data"]["reason"], "ambiguousClipName",
        "{ambiguous}"
    );
    let candidates = ambiguous["error"]["data"]["candidates"]
        .as_array()
        .expect("候选数组");
    assert_eq!(candidates.len(), 2, "{ambiguous}");
    for candidate in candidates {
        assert_eq!(candidate["name"], "Clip", "{ambiguous}");
        assert!(candidate["clipId"].as_str().is_some(), "{ambiguous}");
        assert!(candidate["placements"].is_array(), "{ambiguous}");
    }
    assert!(
        candidates.iter().any(|c| c["clipId"] == clip_id)
            && candidates.iter().any(|c| c["clipId"] == second_clip_id),
        "候选必须覆盖两个同名片段: {ambiguous}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "多义拒绝必须一位都不改工程"
    );
}

/// ⭐ T-FIX-563：旧 ULID 路径逐字节兼容 —— 同一份 op，ULID 路径与名字路径
/// 编译出的 op 载荷逐字节相同，合并后的工程字节也逐字节相同。
#[test]
fn fix_563_ulid_path_and_name_path_commit_identical_project_bytes() {
    let add = json!([{"kind": "add", "note": {"startTick": 0, "pitch": 72, "durationTicks": 480}}]);

    // A：ULID 路径。
    let scratch_a = Scratch::new("fix-563-ulid-path");
    let (mut dispatcher_a, auth_a) = dispatcher();
    open(&scratch_a, &mut dispatcher_a, &auth_a);
    let project = dispatcher_a
        .domain()
        .active_project()
        .expect("工程")
        .clone();
    let lead_id = project
        .tracks
        .values()
        .find(|track| track.name == "Lead")
        .expect("样本里必须有 Lead 轨")
        .id
        .to_canonical_string();
    let clip_id = project
        .clip_pool
        .values()
        .find(|entry| entry.name == "Clip")
        .expect("样本里必须有 Clip 片段")
        .id
        .to_canonical_string();

    // dryRun 预览：ULID 路径的编译 op。
    let preview_a = call(
        &mut dispatcher_a,
        &auth_a,
        "yeban_edit_notes",
        json!({
            "trackId": lead_id, "clipId": clip_id,
            "dryRun": true, "includeOps": true, "ops": add,
        }),
    );
    assert_eq!(preview_a["status"], "success", "{preview_a}");
    assert_eq!(
        preview_a["data"]["preview"]["resolvedIds"],
        json!({}),
        "{preview_a}"
    );

    let created_a = call(
        &mut dispatcher_a,
        &auth_a,
        "yeban_edit_notes",
        json!({"trackId": lead_id, "clipId": clip_id, "ops": add}),
    );
    assert_eq!(created_a["status"], "success", "{created_a}");
    assert_eq!(created_a["data"]["resolvedIds"], json!({}), "{created_a}");
    merge(
        &mut dispatcher_a,
        &auth_a,
        &created_a,
        "T-FIX-563 ULID path",
    );

    // B：名字路径（同一份 op，同一份工程）。
    let scratch_b = Scratch::new("fix-563-name-path");
    let (mut dispatcher_b, auth_b) = dispatcher();
    open(&scratch_b, &mut dispatcher_b, &auth_b);

    let preview_b = call(
        &mut dispatcher_b,
        &auth_b,
        "yeban_edit_notes",
        json!({
            "trackName": "Lead", "clipName": "Clip",
            "dryRun": true, "includeOps": true, "ops": add,
        }),
    );
    assert_eq!(preview_b["status"], "success", "{preview_b}");
    assert_eq!(
        preview_b["data"]["preview"]["resolvedIds"]["trackId"], lead_id,
        "{preview_b}"
    );
    assert_eq!(
        preview_b["data"]["preview"]["resolvedIds"]["clipId"], clip_id,
        "{preview_b}"
    );

    let created_b = call(
        &mut dispatcher_b,
        &auth_b,
        "yeban_edit_notes",
        json!({"trackName": "Lead", "clipName": "Clip", "ops": add}),
    );
    assert_eq!(created_b["status"], "success", "{created_b}");
    merge(
        &mut dispatcher_b,
        &auth_b,
        &created_b,
        "T-FIX-563 name path",
    );

    // 两层逐字节：预览里的编译 op 相同，合并后的工程字节相同。
    assert_eq!(
        preview_a["data"]["preview"]["ops"], preview_b["data"]["preview"]["ops"],
        "同一份 op，ULID 路径与名字路径编译出的 op 载荷必须逐字节相同"
    );
    assert_eq!(
        project_bytes(&dispatcher_a),
        project_bytes(&dispatcher_b),
        "同一份 op，ULID 路径与名字路径合并后的工程字节必须逐字节相同"
    );
}

/// ⭐ T-FIX-563：`nextStep` 与 `pendingMerge` 状态一致。
///
/// - 提案（pendingMerge）⇒ `nextStep` 是 merge 工具 + proposalId；
/// - autoMerge 落地 ⇒ `nextStep` 是 render 建议，无 proposalId；
/// - merge 响应 ⇒ 沿用既有口径：未落盘给 `yeban_save_project`；
/// - edit_automation 直写 ⇒ `nextStep` 是 render 建议；只读 ⇒ `nextStep` 为 null。
#[test]
fn fix_563_next_step_matches_pending_merge_state() {
    let scratch = Scratch::new("fix-563-next-step");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let lead = project
        .tracks
        .values()
        .find(|track| track.name == "Lead")
        .expect("样本里必须有 Lead 轨");
    let lead_id = lead.id.to_canonical_string();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.name == "Clip")
        .expect("样本里必须有 Clip 片段");
    let clip_id = clip.id.to_canonical_string();
    let add = json!([{"kind": "add", "note": {"startTick": 0, "pitch": 72, "durationTicks": 480}}]);

    // ① 提案：pendingMerge ⇒ merge 工具 + proposalId。
    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": lead_id, "clipId": clip_id, "ops": add}),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    assert_eq!(proposed["data"]["pendingMerge"], true, "{proposed}");
    assert_eq!(
        proposed["data"]["nextStep"]["tool"], "yeban_merge_proposal",
        "{proposed}"
    );
    assert_eq!(
        proposed["data"]["nextStep"]["proposalId"], proposed["data"]["proposal"]["proposalId"],
        "{proposed}"
    );

    // ② autoMerge：落地 ⇒ render 建议，无 proposalId。
    // 注意：用另一个音高（74），否则与步骤①的提案撞同一确定性音符身份。
    let landed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": lead_id, "clipId": clip_id, "autoMerge": true,
               "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 74, "durationTicks": 480}}]}),
    );
    assert_eq!(landed["status"], "success", "{landed}");
    assert_eq!(landed["data"]["pendingMerge"], false, "{landed}");
    assert_eq!(landed["data"]["autoMerged"], true, "{landed}");
    assert_eq!(
        landed["data"]["nextStep"]["tool"], "yeban_render_master",
        "{landed}"
    );
    assert!(
        landed["data"]["nextStep"].get("proposalId").is_none(),
        "{landed}"
    );

    // ③ merge 响应：沿用 main 既有口径 —— 只改内存态未落盘 ⇒ `yeban_save_project`。
    // （T-FIX-563 不改合并回执自己的 `nextStep` 契约；它只给提案类工具补"下一步去哪"。）
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({
            "proposalId": proposed["data"]["proposal"]["proposalId"],
            "commitMessage": "T-FIX-563 merge",
        }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(
        merged["data"]["nextStep"]["tool"], "yeban_save_project",
        "{merged}"
    );

    // ④ edit_automation 直写（按名）：render 建议 + resolvedIds。
    // 注意：样板在 tick 0 已有 -6.0 的点，写 -12.0 才能证明写真的落了地。
    let written = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_automation",
        json!({
            "trackName": "Lead", "lane": "TrackVolume",
            "point": {"tick": 0, "value": -12.0},
        }),
    );
    assert_eq!(written["status"], "success", "{written}");
    assert_eq!(written["data"]["applied"], true, "{written}");
    assert_eq!(
        written["data"]["resolvedIds"]["trackId"], lead_id,
        "{written}"
    );
    assert_eq!(
        written["data"]["nextStep"]["tool"], "yeban_render_master",
        "{written}"
    );

    // ⑤ edit_automation 只读（按名）：nextStep 为 null（键始终在），resolvedIds 照常。
    let read = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_automation",
        json!({"trackName": "Lead", "lane": "TrackVolume", "ticks": [0]}),
    );
    assert_eq!(read["status"], "success", "{read}");
    assert_eq!(read["data"]["readOnly"], true, "{read}");
    assert_eq!(read["data"]["nextStep"], Value::Null, "{read}");
    assert_eq!(read["data"]["resolvedIds"]["trackId"], lead_id, "{read}");
    assert_eq!(
        read["data"]["read"]["values"][0]["effectiveValue"], -12.0,
        "直写的点必须被读侧看见: {read}"
    );
}

/// ⭐ T-FIX-563：`trackIndex` 与 `sectionName` 解析。
///
/// - `trackIndex: 0` 解析到 `display_track_ids()[0]`；
/// - `removeSection` 可按 `sectionName` 删段落，resolvedIds 回显段落身份；
/// - 越界 `trackIndex` 响亮拒绝。
#[test]
fn fix_563_track_index_and_section_name_resolve() {
    let scratch = Scratch::new("fix-563-index-section");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let first_id = project.display_track_ids()[0].to_canonical_string();
    let intro_id = project
        .sections
        .values()
        .find(|section| section.name == "Intro")
        .expect("样本里必须有 Intro 段落")
        .id
        .to_canonical_string();

    // ① trackIndex：set_macro 按序号寻址。
    let macroed = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"trackIndex": 0, "macroIndex": 0, "value": 0.5}),
    );
    assert_eq!(macroed["status"], "success", "{macroed}");
    assert_eq!(
        macroed["data"]["resolvedIds"]["trackId"], first_id,
        "{macroed}"
    );
    assert_eq!(
        macroed["data"]["nextStep"]["tool"], "yeban_merge_proposal",
        "{macroed}"
    );
    merge(&mut dispatcher, &auth, &macroed, "T-FIX-563 macro by index");

    // ② sectionName：删 Intro 段落（段落级形态仍按既有口径带顶层轨引用；
    // 顶层轨缺省时既有缺参守卫会响亮拒绝 —— 那是基线行为，本单不改）。
    let removed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackName": "Lead", "ops": [{"kind": "removeSection", "sectionName": "Intro"}]}),
    );
    assert_eq!(removed["status"], "success", "{removed}");
    assert_eq!(
        removed["data"]["resolvedIds"]["trackId"],
        project
            .tracks
            .values()
            .find(|track| track.name == "Lead")
            .expect("样本里必须有 Lead 轨")
            .id
            .to_canonical_string(),
        "{removed}"
    );
    assert_eq!(
        removed["data"]["resolvedIds"]["sectionId"], intro_id,
        "{removed}"
    );
    merge(
        &mut dispatcher,
        &auth,
        &removed,
        "T-FIX-563 remove section by name",
    );
    let after = dispatcher.domain().active_project().expect("工程").clone();
    // 有界断言（不用 `.all`：段落数 2 → 1 且 Drop 仍在 ⇒ Intro 已被删掉；
    // 空集时 `len() == 1` 与 `any(Drop)` 双双为假，判据红，不真空）。
    assert_eq!(after.sections.len(), 1, "删一段后只剩一段");
    assert!(
        after
            .sections
            .values()
            .any(|section| section.name == "Drop"),
        "Drop 段落必须还在"
    );

    // ③ 越界 trackIndex ⇒ 响亮拒绝。
    let count = project.display_track_ids().len();
    let out_of_range = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({"trackIndex": count, "macroIndex": 0, "value": 0.5}),
    );
    assert_eq!(out_of_range["status"], "error", "{out_of_range}");
    assert_eq!(
        out_of_range["error"]["code"], "INDEX_OUT_OF_BOUNDS",
        "{out_of_range}"
    );
    assert_eq!(
        out_of_range["error"]["data"]["reason"], "trackIndexOutOfBounds",
        "{out_of_range}"
    );
}

/// `create: true` 的三条**响亮失败**口径（端到端；每条都在真实文件系统上）。
#[test]
fn needs_8_create_true_refuses_what_it_cannot_honour() {
    let scratch = Scratch::new("needs-8-refusals");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let source_track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("MIDI 音轨")
        .id
        .to_canonical_string();
    let existing_clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("既有 MIDI 片段")
        .id
        .to_canonical_string();
    let fresh_clip =
        yeban_mcp::domain::ids::deterministic_id("clip:needs-8:refusals").to_canonical_string();
    let add = json!({"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}});

    let bytes_before = project_bytes(&dispatcher);
    let proposals_before = dispatcher.domain().proposal_count();

    // (a) 池里已有该身份 ⇒ CONFLICT（绝不覆盖既有片段）。
    let clash = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": source_track, "clipId": existing_clip, "create": true, "ops": [add],
        }),
    );
    assert_domain_error(&clash, "CONFLICT", "create 不得覆盖既有片段");
    assert_eq!(clash["error"]["data"]["reason"], "clipAlreadyExists");

    // (b) `create: true` 时 `delete`/`move`/`velocity` 没有可指向的音符 ⇒ 拒绝。
    for op in [
        json!({"kind": "delete", "noteId": "01ARZ3NDEKTSV4RRFFQ69G5FAV"}),
        json!({"kind": "move", "noteId": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "deltaTick": 1, "deltaPitch": 0}),
        json!({"kind": "velocity", "noteId": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "velocity": 1}),
    ] {
        let outcome = call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": source_track, "clipId": fresh_clip, "create": true,
                "ops": [add.clone(), op.clone()],
            }),
        );
        assert_domain_error(
            &outcome,
            "INVALID_PARAMETER_RANGE",
            "create 只允许 add 与纯音轨元数据",
        );
        assert_eq!(outcome["error"]["data"]["reason"], "createRequiresAddOps");
    }

    // (c) 不给 `create` ⇒ 旧行为逐字不变：片段不存在仍是 CLIP_NOT_FOUND。
    let legacy = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({ "trackId": source_track, "clipId": fresh_clip, "ops": [add] }),
    );
    assert_domain_error(&legacy, "CLIP_NOT_FOUND", "缺省路径必须与旧行为一致");

    // (d) 发声数上限在**创建路径上**也生效。这是**接线**判据：模块级的
    //     `compile_create` + `check_polyphony` 判据盖不住 `plan_edit_notes` 里那一行调用
    //     （注入证明：把那行删掉，模块级判据仍然全绿）。
    //     33 个同时发声的音符 > 上限 32 ⇒ OUT_OF_RANGE，且带 peak/limit。
    let flood: Vec<Value> = (0..=32_u8)
        .map(|index| {
            json!({
                "kind": "add",
                "note": {
                    "startTick": 0,
                    "pitch": 60 + index,
                    "durationTicks": 960,
                },
            })
        })
        .collect();
    let over = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": source_track, "clipId": fresh_clip, "create": true,
            "ops": flood,
        }),
    );
    assert_domain_error(&over, "OUT_OF_RANGE", "创建路径必须继承发声数上限");
    assert_eq!(over["error"]["data"]["peak"], 33, "{over}");
    assert_eq!(over["error"]["data"]["limit"], 32, "{over}");

    assert_eq!(project_bytes(&dispatcher), bytes_before, "失败不得改工程");
    assert_eq!(
        dispatcher.domain().proposal_count(),
        proposals_before,
        "失败不得留下提案"
    );
}

/// 判据 ⑥：同一个 `idempotencyKey` 重复调用 ⇒ 不重复生成（复用既有幂等层）。
#[test]
fn propose_section_same_idempotency_key_does_not_duplicate_the_skeleton() {
    let scratch = Scratch::new("section-idem");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let tracks_before = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .len();
    let arguments = json!({
        "sectionName": "Chorus", "stylePreset": "synthwave", "bars": 4,
        "idempotencyKey": "section-idem-1"
    });

    let first = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        arguments.clone(),
    );
    assert_eq!(first["status"], "success", "{first}");
    assert!(first.get("replayed").is_none(), "第一次不该是重放: {first}");
    let second = call(&mut dispatcher, &auth, "yeban_propose_section", arguments);
    assert_eq!(second["replayed"], true, "第二次必须命中幂等缓存: {second}");
    assert_eq!(
        second["response"]["result"]["data"]["proposal"]["proposalId"],
        first["data"]["proposal"]["proposalId"],
        "重放必须返回**同一条**提案: {second}"
    );
    assert_eq!(
        dispatcher.domain().proposal_count(),
        1,
        "不得产生第二条提案"
    );

    let proposal_id = first["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "骨架" }),
    );
    assert_eq!(
        merged["data"]["appliedOps"], first["data"]["proposal"]["opCount"],
        "{merged}"
    );
    let project = dispatcher.domain().active_project().expect("工程");
    let parts = project
        .tracks
        .values()
        .filter(|track| track.name.starts_with("Chorus · "))
        .count();
    assert_eq!(
        parts, 3,
        "重复调用 + 合并之后仍然只有 3 个声部（不是 6）: {parts}"
    );
    assert_eq!(project.tracks.len(), tracks_before + 3);
}

/// 判据 ⑦：章节名 / 风格 / 小节数 / 调式**真的**影响了输出。
#[test]
fn propose_section_outputs_track_the_inputs() {
    // 两个独立的会话（同一份样本工程），避免两次合并互相冲突。
    let scratch_a = Scratch::new("section-inputs-c");
    let (mut dispatcher_a, auth_a) = dispatcher();
    open(&scratch_a, &mut dispatcher_a, &auth_a);
    let scratch_b = Scratch::new("section-inputs-d");
    let (mut dispatcher_b, auth_b) = dispatcher();
    open(&scratch_b, &mut dispatcher_b, &auth_b);

    let c_minor = call(
        &mut dispatcher_a,
        &auth_a,
        "yeban_propose_section",
        json!({ "sectionName": "Chorus", "stylePreset": "synthwave", "bars": 8,
                "scale": "C minor", "includeOps": true }),
    );
    let d_minor = call(
        &mut dispatcher_b,
        &auth_b,
        "yeban_propose_section",
        json!({ "sectionName": "Chorus", "stylePreset": "synthwave", "bars": 8,
                "scale": "D minor", "includeOps": true }),
    );
    assert_ne!(
        op_bodies(&c_minor["data"]["proposal"]),
        op_bodies(&d_minor["data"]["proposal"]),
        "调式必须真的进输出（移调 + 确定性身份）"
    );
    assert_eq!(
        c_minor["data"]["proposal"]["ops"][0]["op"]["SetSection"]["new_section"]["name"],
        "Chorus"
    );
    assert_eq!(
        c_minor["data"]["proposal"]["ops"][0]["op"]["SetSection"]["new_section"]["end_tick"],
        d_minor["data"]["proposal"]["ops"][0]["op"]["SetSection"]["new_section"]["end_tick"],
        "同样的 bars ⇒ 同样的跨度"
    );

    // 声部名与数量：名字是本层的**声部角色**词表（theory 没有乐器概念），
    // 数量由该流派在 theory 里的和弦构成音数推出。
    let lofi = call(
        &mut dispatcher_b,
        &auth_b,
        "yeban_propose_section",
        json!({ "sectionName": "Verse", "stylePreset": "lo_fi_hip_hop", "bars": 4 }),
    );
    assert_eq!(
        lofi["data"]["willCreate"]["tracks"]
            .as_array()
            .expect("tracks")
            .iter()
            .filter_map(|track| track["name"].as_str())
            .collect::<Vec<_>>(),
        vec!["Verse · Bass", "Verse · Alto", "Verse · Soprano"],
        "{lofi}"
    );
    // 风格 → 声部数真的来自 theory：`funk` 的走向含七和弦 `I7-IV7` ⇒ 4 声部。
    let funk = call(
        &mut dispatcher_b,
        &auth_b,
        "yeban_propose_section",
        json!({ "sectionName": "Funk", "stylePreset": "funk", "bars": 4 }),
    );
    assert_eq!(
        funk["data"]["willCreate"]["tracks"]
            .as_array()
            .expect("tracks")
            .iter()
            .filter_map(|track| track["name"].as_str())
            .collect::<Vec<_>>(),
        vec![
            "Funk · Bass",
            "Funk · Tenor",
            "Funk · Alto",
            "Funk · Soprano"
        ],
        "{funk}"
    );

    // 小节数 → 段落跨度与摆放时值（同一份工程上的第二条提案）。
    let long = call(
        &mut dispatcher_b,
        &auth_b,
        "yeban_propose_section",
        json!({ "sectionName": "Long", "stylePreset": "lo_fi_hip_hop", "bars": 16 }),
    );
    let short_span = lofi["data"]["willCreate"]["sections"][0]["endTick"]
        .as_u64()
        .expect("endTick")
        - lofi["data"]["willCreate"]["sections"][0]["startTick"]
            .as_u64()
            .expect("startTick");
    let long_span = long["data"]["willCreate"]["sections"][0]["endTick"]
        .as_u64()
        .expect("endTick")
        - long["data"]["willCreate"]["sections"][0]["startTick"]
            .as_u64()
            .expect("startTick");
    assert_eq!(long_span, short_span * 4, "16 小节 = 4 × 4 小节");
    assert_eq!(
        long["data"]["willCreate"]["placements"]
            .as_array()
            .expect("placements")
            .iter()
            .map(|placement| placement["durationTicks"].as_u64().expect("时值"))
            .collect::<Vec<_>>(),
        vec![long_span; 3],
        "每个声部的摆放覆盖整个段落"
    );

    // 合并两侧的 C / D minor 提案，用**工程里的音高**证明移调真的发生了。
    for (dispatcher, auth, response) in [
        (&mut dispatcher_a, &auth_a, &c_minor),
        (&mut dispatcher_b, &auth_b, &d_minor),
    ] {
        let proposal_id = response["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("id")
            .to_owned();
        let merged = call(
            dispatcher,
            auth,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id, "commitMessage": "骨架" }),
        );
        assert_eq!(merged["status"], "success", "{merged}");
    }
    let pitches_c = generated_pitches(&dispatcher_a, "Chorus · ");
    let pitches_d = generated_pitches(&dispatcher_b, "Chorus · ");
    assert!(!pitches_c.is_empty(), "生成的片段必须带音符");
    assert_eq!(pitches_c.len(), pitches_d.len());
    assert_ne!(pitches_c, pitches_d, "D minor 必须整体移调");
    // 口径：**等音类移调**（音级 +2）—— 逐音高类相差 2，且相对音程保持不变。
    // 不是"音级相同"（那是没移调），也不是"绝对音高 +2"（八度折叠会让它不成立）。
    for (index, pitch) in pitches_c.iter().enumerate() {
        let delta = (u16::from(pitches_d[index]) + 12 - u16::from(*pitch)) % 12;
        assert_eq!(
            delta, 2,
            "D minor = C minor 整体 +2 半音（第 {index} 音: {pitch} → {}）",
            pitches_d[index]
        );
    }
}

#[test]
fn routing_cycle_project_is_refused_on_open() {
    let scratch = Scratch::new("cycle");
    let project = yeban_model::samples::filled_project();
    let mut dispatcher = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let mut value = serde_json::to_value(&project).expect("序列化");
    // 造一个二元环: 复用样本里已有的两个路由节点。
    let nodes = value["routing_graph"]["nodes"].clone();
    let a = nodes[0].clone();
    let b = nodes[1].clone();
    let edges = value["routing_graph"]["edges"]
        .as_array_mut()
        .expect("edges");
    for (index, (source, destination)) in [(a.clone(), b.clone()), (b.clone(), a.clone())]
        .into_iter()
        .enumerate()
    {
        edges.push(json!({
            "id": format!("01J8ZQ{:020}", 900 + index),
            "source_node": source,
            "destination_node": destination,
            "kind": "TrackToBus",
        }));
    }
    let cyclic: YebanProjectV1 = serde_json::from_value(value).expect("反序列化回工程");
    let path = scratch.join("cyclic.yeban");
    fs::write(&path, container_fixture(&cyclic)).expect("写容器工程");
    // T-FIX-52 起模型层判环 ⇒ 这份工程在打开时就被拒绝，不会进入配器。
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_domain_error(&opened, "ROUTING_CYCLE_DETECTED", "成环的工程");
    let message = opened["error"]["message"]
        .as_str()
        .expect("错误 message 必须是字符串");
    assert!(
        message.contains(a.as_str().expect("节点 id 是字符串"))
            && message.contains(b.as_str().expect("节点 id 是字符串")),
        "错误必须点名环上的两个节点: {opened}"
    );
}

#[test]
fn edit_notes_enforces_range_and_polyphony() {
    let scratch = Scratch::new("notes");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let clip = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI")
        .id
        .to_canonical_string();

    // 音域。
    let out_of_range = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 128, "durationTicks": 480}}]
        }),
    );
    assert_domain_error(&out_of_range, "OUT_OF_RANGE", "音高 128");

    // 平移出音域。
    let note = {
        let project = dispatcher.domain().active_project().expect("工程");
        project
            .clip_pool
            .values()
            .find_map(|entry| entry.content.notes())
            .and_then(|notes| notes.values().max_by_key(|note| note.pitch))
            .expect("音符")
            .id
            .to_canonical_string()
    };
    let moved = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip,
            "ops": [{"kind": "move", "noteId": note, "deltaTick": 0, "deltaPitch": 100}]
        }),
    );
    assert_domain_error(&moved, "OUT_OF_RANGE", "平移出音域");

    // 发声数。
    let flood: Vec<Value> = (0..40)
        .map(|index| {
            json!({
                "kind": "add",
                "note": {"startTick": 0, "pitch": 40 + (index % 40), "durationTicks": 960}
            })
        })
        .collect();
    let polyphony = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({ "trackId": track, "clipId": clip, "ops": Value::Array(flood) }),
    );
    assert_domain_error(&polyphony, "OUT_OF_RANGE", "发声数超限");
    assert_eq!(polyphony["error"]["data"]["limit"], 32);

    // 合法编辑 ⇒ 提案 + 可合并。
    let ok = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip,
            "ops": [
                {"kind": "add", "note": {"startTick": 7680, "pitch": 64, "durationTicks": 480, "velocity": 90}},
                {"kind": "velocity", "noteId": note, "velocity": 33}
            ]
        }),
    );
    assert_eq!(ok["status"], "success", "{ok}");
    let proposal = ok["data"]["proposal"]["proposalId"].as_str().expect("id");
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "两个音符动作" }),
    );
    assert_eq!(merged["data"]["appliedOps"], 2);
    let project = dispatcher.domain().active_project().expect("工程");
    let notes = project
        .clip_pool
        .get(
            &clip
                .parse::<yeban_model::EntityId>()
                .unwrap_or_else(|_| panic!("clip id 必须是 ULID")),
        )
        .and_then(|entry| entry.content.notes())
        .expect("音符集合");
    assert_eq!(notes.len(), 5, "4 个原有 + 1 个新增");
    project.validate().expect("合法");
}

#[test]
fn reject_keeps_a_traceable_record_and_blocks_merging() {
    let scratch = Scratch::new("reject");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let bytes_before = project_bytes(&dispatcher);
    let proposal = propose_macro(&mut dispatcher, &auth, &track, 0.5);

    let rejected = call(
        &mut dispatcher,
        &auth,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal, "reason": "织体过密" }),
    );
    assert_eq!(rejected["data"]["rejected"], true);
    assert_eq!(rejected["data"]["archived"], true);
    assert_eq!(rejected["data"]["proposal"]["status"], "rejected");
    assert_eq!(rejected["data"]["proposal"]["resolution"], "织体过密");
    assert_eq!(
        rejected["data"]["proposal"]["resolvedAt"], 1_760_000_000_000_u64,
        "注入的时钟必须进记录"
    );
    // 拒绝不改工程。
    assert_eq!(project_bytes(&dispatcher), bytes_before);
    // 记录仍在（可追溯），再拒一次是幂等的。
    assert_eq!(dispatcher.domain().proposal_count(), 1);
    let again = call(
        &mut dispatcher,
        &auth,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal, "reason": "织体过密" }),
    );
    assert_eq!(again["data"]["alreadyRejected"], true);

    // 已拒绝的提案不能再合并。
    let conflict = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "m" }),
    );
    assert_domain_error(&conflict, "CONFLICT", "拒绝后合并");

    // 未知提案。
    let missing = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": "01J8ZQ00000000000000000009", "commitMessage": "m" }),
    );
    assert_domain_error(&missing, "PROPOSAL_NOT_FOUND", "未知提案");
}

#[test]
fn set_macro_checks_track_index_and_value_range() {
    let scratch = Scratch::new("macro");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);

    let missing = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({ "trackId": "01J8ZQ00000000000000000009", "macroIndex": 0, "value": 0.5 }),
    );
    assert_domain_error(&missing, "TRACK_NOT_FOUND", "未知音轨");

    let index = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({ "trackId": track, "macroIndex": 42, "value": 0.5 }),
    );
    assert_domain_error(&index, "INDEX_OUT_OF_BOUNDS", "宏下标越界");
    assert_eq!(index["error"]["data"]["macroCount"], 1);

    let value = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({ "trackId": track, "macroIndex": 0, "value": 4.0 }),
    );
    assert_domain_error(&value, "OUT_OF_RANGE", "宏值越界");

    // 合法: 级联点真的进了提案（归一化）。
    let ok = call(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({ "trackId": track, "macroIndex": 0, "value": 0.25, "includeOps": true }),
    );
    let ops = ok["data"]["proposal"]["ops"].as_array().expect("ops");
    assert_eq!(ops.len(), 3, "SetMacro + 每个映射 2 个级联点");
    assert_eq!(ops[0]["op"]["SetMacro"]["new_val"], 0.25);
    assert_eq!(ops[1]["origin"]["McpProposal"]["agent_name"], "yeban-mcp");
}

#[test]
fn set_macro_missing_macro_index_is_rejected_at_tool_boundary() {
    let scratch = Scratch::new("macro-missing-index-tool");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let before = dispatcher.domain().project_digest();

    // 公共 `tools/call` 入口：契约层（`ToolCall::validate_arguments`）先于领域
    // 拦下缺参，返回 JSON-RPC `-32602`，不产生提案、不改工程。
    let (status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_set_macro",
        json!({ "trackId": track, "value": 0.5 }),
    );
    assert_eq!(status, 400, "缺必填 macroIndex 必须是 HTTP 400 参数错误");
    let error = outcome.expect_err("缺必填 macroIndex 不得进入领域");
    assert_eq!(
        error.code, -32602,
        "参数错误码必须是 JSON-RPC INVALID_PARAMS"
    );
    let detail = error
        .data
        .as_ref()
        .and_then(|data| data.get("detail"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        detail.contains("macroIndex"),
        "错误详情必须点名 macroIndex: {error:?}"
    );
    assert_eq!(
        dispatcher.domain().proposal_count(),
        0,
        "缺参不得生成 SetMacro 提案"
    );
    assert_eq!(
        dispatcher.domain().project_digest(),
        before,
        "缺参不得改写工程"
    );
}

/// 规划器边界：`ToolCall` 的字段是公开的，领域层也可能收到未经契约层校验的调用；
/// 缺 `macroIndex` 必须在规划器里报 `INVALID_PARAMETER_RANGE`，⛔ 不许静默当成宏 #0。
#[test]
fn set_macro_missing_macro_index_is_rejected_at_planner_boundary() {
    let scratch = Scratch::new("macro-missing-index-planner");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let arguments = json!({ "trackId": track, "value": 0.5 });
    let call = yeban_mcp::tools::ToolCall {
        tool: yeban_mcp::tools::tool("yeban_set_macro").expect("yeban_set_macro 必须已注册"),
        arguments: arguments.as_object().expect("arguments 必须是对象").clone(),
    };

    let fault = yeban_mcp::domain::plan(dispatcher.domain(), &call)
        .expect_err("缺 macroIndex 的 set_macro 不得规划成功");
    assert_eq!(
        fault.domain_code(),
        Some(ErrorCode::InvalidParameterRange),
        "缺 macroIndex 必须报 INVALID_PARAMETER_RANGE: {fault:?}"
    );
    assert_eq!(
        dispatcher.domain().proposal_count(),
        0,
        "缺参不得生成 SetMacro 提案"
    );
}

#[test]
fn move_track_moves_a_track_in_display_order_and_merges() {
    let scratch = Scratch::new("move-track");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let order_before: Vec<String> = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .display_track_ids()
        .iter()
        .map(yeban_model::EntityId::to_canonical_string)
        .collect();
    assert!(
        order_before.len() >= 2,
        "夹具至少要有两条非主总线轨才能测移轨: {order_before:?}"
    );
    let first = order_before[0].clone();
    let last_index = order_before.len() - 1;

    // dryRun 预览的 op 必须与真调用提交的 op 逐字节相同。
    let preview = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": first, "newIndex": last_index, "includeOps": true, "dryRun": true }),
    );
    assert_eq!(preview["status"], "success", "{preview}");
    let planned = preview["data"]["preview"]["ops"].clone();
    assert!(planned.as_array().is_some_and(|ops| !ops.is_empty()));

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": first, "newIndex": last_index, "includeOps": true }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let committed = created["data"]["proposal"]["ops"].clone();
    let committed_ops: Vec<Value> = committed
        .as_array()
        .expect("ops")
        .iter()
        .map(|entry| entry["op"].clone())
        .collect();
    assert_eq!(committed_ops.len(), 1, "移轨只写一条 MoveTrack");
    assert_eq!(committed_ops[0]["MoveTrack"]["old_index"], 0);
    assert_eq!(committed_ops[0]["MoveTrack"]["new_index"], last_index);
    assert_eq!(
        planned,
        Value::Array(committed_ops),
        "预览与提交的 op 必须相同"
    );

    merge(&mut dispatcher, &auth, &created, "move track e2e");
    let order_after: Vec<String> = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .display_track_ids()
        .iter()
        .map(yeban_model::EntityId::to_canonical_string)
        .collect();
    let mut expected = order_before[1..].to_vec();
    expected.push(first);
    assert_eq!(order_after, expected, "首轨移到末位后显示顺序必须跟着变");
}

#[test]
fn move_track_rejects_ghost_out_of_range_master_and_noop() {
    let scratch = Scratch::new("move-track-reject");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程");
    let order: Vec<String> = project
        .display_track_ids()
        .iter()
        .map(yeban_model::EntityId::to_canonical_string)
        .collect();
    let first = order[0].clone();
    let master = project.master_bus_track_id.to_canonical_string();

    let ghost = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": "01J8ZQ00000000000000000009", "newIndex": 0 }),
    );
    assert_domain_error(&ghost, "TRACK_NOT_FOUND", "未知音轨");

    let out_of_range = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": first, "newIndex": order.len() }),
    );
    assert_domain_error(&out_of_range, "INDEX_OUT_OF_BOUNDS", "目标位置越界");
    assert_eq!(
        out_of_range["error"]["data"]["trackCount"],
        order.len(),
        "越界回执须带显示轨数"
    );

    let negative = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": first, "newIndex": -1 }),
    );
    assert_domain_error(&negative, "INVALID_PARAMETER_RANGE", "负下标不是非负整数");

    let master_call = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": master, "newIndex": 0 }),
    );
    assert_domain_error(&master_call, "CONFLICT", "主总线不参与显示顺序");
    assert_eq!(
        master_call["error"]["data"]["reason"], "masterBusTrackCannotBeMoved",
        "主总线拒收须带 reason"
    );

    let noop = call(
        &mut dispatcher,
        &auth,
        "yeban_move_track",
        json!({ "trackId": first, "newIndex": 0 }),
    );
    assert_domain_error(&noop, "INVALID_PARAMETER_RANGE", "等于现位置是无操作");
    assert_eq!(
        noop["error"]["data"]["reason"], "alreadyAtTargetIndex",
        "无操作拒收须带 reason"
    );
}

#[test]
fn spec_ids_in_responses_match_the_registry() {
    // 规范 ID 闭环: 每个工具的成功/失败响应都能追到 `MCP-TOOL-00x`。
    let scratch = Scratch::new("spec-ids");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let dry = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "dryRun": true }),
    );
    assert_eq!(dry["data"]["specId"], "MCP-TOOL-004");
    assert_eq!(dry["data"]["tool"], "yeban_query_project");
    assert_eq!(dry["data"]["requiredScope"], "app:admin");
    assert_eq!(dry["data"]["sideEffect"], "read-only");
    // `tools/list` 的注解仍然是唯一事实源（T-FIX-832：默认分页，翻页收齐再对账）。
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = match &cursor {
            None => json!({}),
            Some(cursor) => json!({"cursor": cursor}),
        };
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": params})
            .to_string();
        let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
        let page = outcome.response.expect("响应").result.expect("result");
        tools.extend(page["tools"].as_array().expect("tools").iter().cloned());
        match page.get("nextCursor") {
            Some(next) => cursor = Some(next.as_str().expect("游标是字符串").to_owned()),
            None => break,
        }
    }
    assert_eq!(tools.len(), TOOLS.len());
    for (descriptor, spec) in tools.iter().zip(TOOLS.iter()) {
        assert_eq!(descriptor["name"], spec.name);
        assert_eq!(descriptor["annotations"]["specId"], spec.spec_id);
    }
}

#[test]
fn save_refuses_a_read_only_session() {
    let scratch = Scratch::new("read-only-session");
    let (mut dispatcher, auth) = dispatcher();
    let (path, original) = scratch.write_project("demo.yeban");
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "readOnly": true }),
    );
    assert_eq!(opened["data"]["readOnly"], true);
    assert_eq!(opened["data"]["lockMode"], "SharedRead");
    // 只读打开现在**真的持有一把共享建议锁**（锁在同一个 inode 上，所以能与
    // 排他写者互斥）。旧实现什么都不锁 ⇒ 写者照样能改，只读是口号。
    assert_eq!(opened["data"]["locked"], true);
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    assert!(lock.exists(), "只读打开必须留下共享锁的锚点（锁文件）");

    let saved = call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    assert_domain_error(&saved, "IO_ERROR", "只读会话落盘");
    assert_eq!(fs::read(&path).expect("读"), original);

    // 读者在场 ⇒ 排他写者必须被内核挡住（这正是"只读"应有的语义）。
    let blocked = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_domain_error(&blocked, "PROJECT_LOCKED", "读者在场时写者必须被拒");

    let closed = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": true }),
    );
    assert_eq!(closed["data"]["closed"], true);
    assert_eq!(closed["data"]["saved"], false, "只读会话不该尝试保存");
    assert_eq!(closed["data"]["releasedLock"], false);

    // 会话关闭后共享锁由 `Drop` 释放；残留的锁文件**没有持有者** ⇒ 可接管。
    let reopened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(reopened["status"], "success", "{reopened}");
    assert_eq!(
        reopened["data"]["tookOverStaleLock"], true,
        "读者退出后留下的锁文件不是永久锁: {reopened}"
    );
}

#[test]
fn the_workspace_is_never_used_as_scratch_space() {
    // 反证: 上面所有测试的工程路径都在 std::env::temp_dir() 之下。
    let scratch = Scratch::new("hygiene");
    let path = scratch.join("demo.yeban");
    assert!(
        path.starts_with(std::env::temp_dir()),
        "临时工程必须落在系统临时目录: {}",
        path.display()
    );
    assert!(
        !path.starts_with(Path::new(env!("CARGO_MANIFEST_DIR"))),
        "不得污染仓库"
    );
}

// ---------------------------------------------------------------------------
// `yeban_open_project` 的 `create: true`：主链路的第一步
// ---------------------------------------------------------------------------

/// 磁盘上这份文件的 SHA-256（**从字节读**，不是回抄响应）。
fn file_sha256(path: &Path) -> String {
    let bytes = fs::read(path).expect("读产物");
    yeban_model::AssetHash::of_bytes(&bytes).as_str().to_owned()
}

/// **从零建工程 ⇒ 建轨/主总线 ⇒ propose_section ⇒ merge ⇒ save ⇒ export_midi
/// ⇒ render_master ⇒ close** 的端到端判据。
///
/// 为什么必须存在：在这条判据之前，主链路的第一步是断的 —— 对不存在的路径
/// `yeban_open_project` 只会 `FILE_NOT_FOUND`，而**没有任何工具**能从零建工程；
/// 模型 `Op` 全集又写不了 `master_bus_track_id`（见
/// `crates/yeban-mcp/src/domain/project_create.rs` 模块头的逐条证据）。
///
/// ## 这条判据的牙长在哪
///
/// 三个量会**在"主总线缺失"或"建工程退回旧行为"时变红**：
///
/// 1. `create` 的响应里 `seed.masterBusTrackId` 必须是 26 字符且**不是**全零；
/// 2. `masterBusInRoutingGraph` 必须是 `true`，且文档里
///    `routing_graph.nodes` 真的含那条身份；
/// 3. `yeban_render_master` 必须 `status=success` 且磁盘上的 WAV 的 SHA-256
///    等于响应里的 `sha256`（旧行为这里一定是 `RENDER_FAILED MasterNotInGraph`
///    / `TRACK_NOT_FOUND`）。
///
/// 判据里的每一步都用**工具自己的响应**推进（`proposalId` 从提案响应里取），
/// 因此它不是"照着内部 API 拼出来的"，而是一条真能复跑的调用序列。
#[test]
fn create_project_then_whole_chain_reaches_a_rendered_master_and_midi() {
    let scratch = Scratch::new("create-chain");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("fresh.yeban");
    let wav = scratch.join("fresh.master.wav");

    // ---- ① 从**不存在的路径**建工程 ----
    assert!(!path.exists(), "前提: 目标路径必须不存在");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Fresh",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(created["data"]["created"], true, "{created}");
    assert!(
        path.exists(),
        "建工程必须真的在磁盘上留下容器: {}",
        path.display()
    );

    // ①a 主总线：身份非全零 + **真的在路由图节点表里**。
    let bus = created["data"]["seed"]["masterBusTrackId"]
        .as_str()
        .expect("seed.masterBusTrackId")
        .to_owned();
    assert_ne!(bus, "00000000000000000000000000", "主总线不得是全零身份");
    assert_eq!(bus.len(), 26, "主总线身份必须是 26 字符 ULID: {bus}");
    assert_eq!(
        created["data"]["seed"]["masterBusInRoutingGraph"], true,
        "主总线必须在路由图里（否则 render_master 报 MasterNotInGraph）: {created}"
    );
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let bus_id =
        <yeban_model::EntityId as std::str::FromStr>::from_str(&bus).expect("解析主总线身份");
    assert!(
        project.routing_graph.nodes.contains(&bus_id),
        "文档里的 routing_graph.nodes 必须含主总线"
    );
    assert_eq!(project.master_bus_track_id, bus_id, "文档与响应必须同源");
    assert!(
        project.tracks.contains_key(&bus_id),
        "主总线必须真的是一条音轨"
    );

    // ①b 默认必须给出**能渲染的最小内容**：工程里真的有 MIDI 音符。
    let default_notes: usize = project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(std::collections::BTreeMap::len)
        .sum();
    assert!(
        default_notes > 0,
        "默认工程必须有可渲染的 MIDI 内容 (否则 render_master 报 0 帧)"
    );

    // ---- ② propose_section（配器骨架）----
    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Intro", "stylePreset": "pop", "bars": 2 }),
    );
    assert_eq!(
        proposed["status"], "success",
        "主总线建好之后 propose_section 必须能跑: {proposed}"
    );
    assert_eq!(
        proposed["data"]["unwired"],
        json!([]),
        "骨架的全部 op 都已接线: {proposed}"
    );
    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    // ---- ③ merge ----
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "merge Intro" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(merged["data"]["merged"], true, "{merged}");

    // ---- ④ save ----
    let saved = call(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_eq!(saved["status"], "success", "{saved}");
    assert_eq!(saved["data"]["saved"], true, "{saved}");

    // ---- ⑤ export_midi（只读，字节以 base64 回传）----
    let midi = call(&mut dispatcher, &auth, "yeban_export_midi", json!({}));
    assert_eq!(midi["status"], "success", "{midi}");
    assert!(
        midi["data"]["notes"].as_u64().unwrap_or(0) >= default_notes as u64,
        "导出的音符数不得少于默认种子: {midi}"
    );

    // ---- ⑥ render_master（旧行为在这里必然 RENDER_FAILED）----
    let rendered = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(
        rendered["status"], "success",
        "主总线在路由图里 ⇒ 必须真的渲染出母带: {rendered}"
    );
    assert_eq!(rendered["data"]["rendered"], true, "{rendered}");
    assert_eq!(rendered["data"]["format"], "wav", "{rendered}");
    assert!(
        rendered["data"]["frames"].as_u64().unwrap_or(0) > 0,
        "母带不得是 0 帧: {rendered}"
    );
    assert_eq!(
        rendered["data"]["path"],
        json!(wav.display().to_string()),
        "缺省输出路径 = <工程 stem>.master.<format>: {rendered}"
    );
    // 产物必须真的在磁盘上，且它的 SHA-256 等于响应里的读数。
    assert!(wav.exists(), "母带必须落在磁盘上: {}", wav.display());
    assert_eq!(
        file_sha256(&wav),
        rendered["data"]["sha256"].as_str().expect("sha256"),
        "磁盘字节的摘要必须等于响应里的读数"
    );

    // ---- ⑦ close ----
    let closed = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": true }),
    );
    assert_eq!(closed["status"], "success", "{closed}");
    assert_eq!(closed["data"]["closed"], true, "{closed}");
    assert_eq!(closed["data"]["releasedLock"], true, "{closed}");
    assert!(
        dispatcher.domain().active_path().is_none(),
        "关闭后不得留下活跃工程"
    );
}

/// 建工程必须**明确拒绝**已存在的文件（绝不静默覆盖），并逐字节保住原文件。
#[test]
fn create_refuses_to_overwrite_an_existing_project() {
    let scratch = Scratch::new("create-conflict");
    let (mut dispatcher, auth) = dispatcher();
    let (path, original) = scratch.write_project("taken.yeban");

    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "create": true }),
    );
    assert_domain_error(&refused, "CONFLICT", "已存在的文件不得被新建覆盖");
    assert_eq!(
        refused["error"]["data"]["reason"], "projectAlreadyExists",
        "{refused}"
    );
    assert_eq!(
        fs::read(&path).expect("读原文件"),
        original,
        "原字节必须不变"
    );
}

/// `create: true` 与 `readOnly: true` 同给 ⇒ 既有的 `INVALID_PARAMETER_RANGE`
/// （**没有**发明新错误码，`ADR-0001` D25）。
#[test]
fn create_with_read_only_is_an_invalid_parameter_range() {
    let scratch = Scratch::new("create-readonly");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("never.yeban");
    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "create": true, "readOnly": true }),
    );
    assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", "create + readOnly");
    assert!(!path.exists(), "被拒的请求不得留下任何文件");
}

/// 建工程的最小内容实参**真的**改变产物（否则那几个参数就是装饰）。
#[test]
fn create_seed_arguments_change_the_document() {
    let scratch = Scratch::new("create-seed");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("seeded.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Seeded",
            "bpm": 96.0,
            "seed": {
                "trackCount": 2,
                "clipName": "Motif X",
                "notes": [{ "pitch": 72, "durationTicks": 480 }],
            },
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let project = dispatcher.domain().active_project().expect("活跃工程");
    assert_eq!(project.title, "Seeded");
    assert!((project.bpm - 96.0).abs() < f64::EPSILON);
    // 2 条内容轨 + 主总线。
    assert_eq!(project.tracks.len(), 3);
    // T-FIX-1425：seed 读数只数种子内容轨（主总线不计），从文档里数出来 = 2。
    assert_eq!(
        created["data"]["seed"]["trackCount"],
        json!(2),
        "读数必须从文档里数出来"
    );
    let pitches: Vec<u8> = project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values().map(|note| note.pitch))
        .collect();
    // T-FIX-1425：每条种子轨各配一份种子片段，2 轨 ⇒ 种子音符出现 2 次。
    assert_eq!(pitches, vec![72, 72], "种子音符必须真的进文档");
    assert!(
        project
            .clip_pool
            .values()
            .any(|entry| entry.name == "Motif X"),
        "片段名必须真的进文档"
    );
}

/// `create: true` 的 `timeSignature` 真的改变产物，且**下游真的按它算**。
///
/// ## 缺口（实测，不是推测）
///
/// `YebanProjectV1::time_signature` 是模型层一等字段，四个地方在消费它
/// （`section_build::ticks_per_bar` 的段落长度、SMF 的拍号元事件、会话读数、
/// 宿主的时间码），但模型 `Op` 全集里**没有**写它的变体 ⇒ 模板层（`create`）
/// 是唯一落点。在加这条实参之前，工具面建出来的工程**恒为 `4/4`**。
///
/// ## 这条判据的牙长在哪（四个独立读数）
///
/// 1. `create` 的响应 `seed.timeSignature` / `seed.ticksPerBar`（从**文档**算出的读数）；
/// 2. 文档里那条种子摆放的时值 = 一小节 = `2880`（`3/4` 的 3 拍 × 960 PPQ；
///    `4/4` 是 `3840`）—— 它由 `Op::AddClipPlacement` 的载荷**逐字节**决定，
///    因此"写死 `PPQ * 4`"会在这里变红；
/// 3. `yeban_propose_section` 的段落长度 = `bars × 2880`（配器与拍号共用同一个函数）；
/// 4. SMF：共享映射编出的字节被 `yeban_midi::midi::parse_smf` 读回，
///    conductor 轨上 tick 0 的拍号必须是 `(3, 4)`（`denominator_pow2 = 2`）。
#[test]
fn create_with_a_three_four_signature_reaches_the_seed_the_arrangement_and_the_smf() {
    let scratch = Scratch::new("create-3-4");
    // 三段各要一份**干净的会话**（`create` 对"已有另一个活跃工程"是 `CONFLICT`，
    // 那是另一条判据的地盘，不该在这里被顺带触发）。名字 `dispatcher` 的绑定会遮蔽
    // 同名工厂函数，因此它必须是**最后**一条。
    let (mut plain_dispatcher, plain_auth) = dispatcher();
    let (mut refusing_dispatcher, refusing_auth) = dispatcher();
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("waltz.yeban");

    // ---- ① 建一个 3/4 工程 ----
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Waltz",
            "timeSignature": "3/4",
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["seed"]["timeSignature"],
        json!({"numerator": 3, "denominator": 4}),
        "响应必须如实回读文档里的拍号: {created}"
    );
    assert_eq!(
        created["data"]["seed"]["ticksPerBar"],
        json!(2_880),
        "{created}"
    );

    // ---- ② 文档：拍号 + 种子摆放正好一小节 ----
    let project = dispatcher.domain().active_project().expect("活跃工程");
    assert_eq!(project.time_signature.numerator, 3);
    assert_eq!(project.time_signature.denominator, 4);
    let durations: Vec<u64> = project
        .tracks
        .values()
        .flat_map(|track| {
            track
                .clips
                .values()
                .map(|placement| placement.duration_ticks)
        })
        .collect();
    assert_eq!(durations, vec![2_880], "种子摆放必须正好一个 3/4 小节");

    // ---- ③ 稀疏视图把拍号读回来（与实参无关的第二条读路径）----
    let viewed = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["time_signature"] }),
    );
    assert_eq!(viewed["status"], "success", "{viewed}");
    assert_eq!(
        viewed["data"]["project"]["time_signature"],
        json!({"numerator": 3, "denominator": 4}),
        "{viewed}"
    );

    // ---- ④ 配器：段落长度按 3/4 算（2 小节 = 5760 tick）----
    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Waltz", "stylePreset": "pop", "bars": 2 }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    let section = &proposed["data"]["willCreate"]["sections"][0];
    assert_eq!(section["startTick"], json!(0), "{proposed}");
    assert_eq!(
        section["endTick"],
        json!(5_760),
        "2 个 3/4 小节 = 2 × 2880: {proposed}"
    );
    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "merge Waltz" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let merged_section = project
        .sections
        .values()
        .find(|candidate| candidate.name == "Waltz")
        .expect("段落必须真的进文档");
    assert_eq!(
        merged_section.end_tick - merged_section.start_tick,
        5_760,
        "文档里的段落长度必须等于响应里的派生读数"
    );

    // ---- ⑤ SMF：拍号进 conductor 轨，且能读回 ----
    let mapping = yeban_midi::export::export_from_project(project).expect("共享映射");
    let bytes = mapping.to_smf_bytes().expect("SMF 编码");
    let parsed = yeban_midi::midi::parse_smf(&bytes).expect("读回");
    let conductor = parsed.tempos.first().expect("tick 0 的 tempo + 拍号");
    assert_eq!(conductor.tick, 0);
    assert_eq!(conductor.numerator, Some(3), "拍号分子必须是 3");
    assert_eq!(
        conductor.denominator_pow2,
        Some(2),
        "分母 4 = 2^2（SMF 的 dd 字段）"
    );
    // 工具面自己也必须能导出（同一份映射，`extension_tools` 已钉住逐字节相等）。
    let exported = call(&mut dispatcher, &auth, "yeban_export_midi", json!({}));
    assert_eq!(exported["status"], "success", "{exported}");

    // ---- ⑥ 缺省路径仍是 4/4（逐字节等于接线之前）----
    let plain = scratch.join("plain.yeban");
    let default_created = call(
        &mut plain_dispatcher,
        &plain_auth,
        "yeban_open_project",
        json!({ "path": plain.display().to_string(), "create": true, "title": "Plain" }),
    );
    assert_eq!(default_created["status"], "success", "{default_created}");
    assert_eq!(
        default_created["data"]["seed"]["timeSignature"],
        json!({"numerator": 4, "denominator": 4})
    );
    assert_eq!(default_created["data"]["seed"]["ticksPerBar"], json!(3_840));

    // ---- ⑦ 越界拍号：响亮拒绝，且**一个字节都不写** ----
    let rejected = scratch.join("refused.yeban");
    let (status, outcome) = call_raw(
        &mut refusing_dispatcher,
        &refusing_auth,
        "yeban_open_project",
        json!({
            "path": rejected.display().to_string(),
            "create": true,
            "timeSignature": "4/5",
        }),
    );
    assert_eq!(status, 200, "领域失败必须走带内 ToolResponse");
    let refused = outcome.expect("带内 ToolResponse");
    assert_domain_error(&refused, "OUT_OF_RANGE", "分母 5 不在模型集合里");
    assert!(
        !rejected.exists(),
        "被拒的请求不得留下任何文件: {}",
        rejected.display()
    );
}

/// T-FIX-1732：写侧接受 `yeban_query_project` 的回读对象形状
/// `{numerator, denominator}`，建工程后 query 回读与写入语义一致（7/8）。
///
/// 红对照：改动前 `timeSignature` 只认 `"N/D"` 字符串 ⇒ 本判据在
/// `yeban_open_project` 就报 `INVALID_PARAMETER_RANGE`（`-32602`）。
#[test]
fn create_accepts_the_query_object_shape_and_query_reads_it_back() {
    let scratch = Scratch::new("create-object-ts");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("seven-eight.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Seven Eight",
            "timeSignature": {"numerator": 7, "denominator": 8},
        }),
    );
    assert_eq!(
        created["status"], "success",
        "对象形状必须被接受: {created}"
    );
    assert_eq!(
        created["data"]["seed"]["timeSignature"],
        json!({"numerator": 7, "denominator": 8}),
        "create 响应必须回读对象形状: {created}"
    );
    assert_eq!(
        created["data"]["seed"]["ticksPerBar"],
        json!(3_360),
        "7/8 一小节 = 7 × 480 = 3360 tick: {created}"
    );

    let queried = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["time_signature"] }),
    );
    assert_eq!(queried["status"], "success", "{queried}");
    assert_eq!(
        queried["data"]["project"]["time_signature"],
        json!({"numerator": 7, "denominator": 8}),
        "query 回读必须与写入语义一致: {queried}"
    );
}

/// **只对 `create: true` 有意义**的实参，在没有 `create` 时**响亮拒绝**，绝不静默丢弃。
///
/// 为什么这条必须存在：四个键（`title` / `bpm` / `timeSignature` / `seed`）都是
/// "模板层"的东西，打开已有工程时它们一个字节也改不了。若静默忽略，调用方会得到
/// `success`，却以为 `timeSignature: "3/4"` 生效了 —— 那正是本 crate 反复立过的
/// 纪律要拦住的事（`yeban_import_audio` 的 `placementWithoutTrack` 是同一款处置）。
#[test]
fn create_only_arguments_are_refused_when_create_is_absent() {
    let scratch = Scratch::new("create-only");
    let (path, _bytes) = scratch.write_project("existing.yeban");

    for (name, value) in [
        ("title", json!("Nope")),
        ("bpm", json!(96.0)),
        ("timeSignature", json!("3/4")),
        ("seed", json!({"trackCount": 2})),
    ] {
        let (mut dispatcher, auth) = dispatcher();
        let mut arguments = json!({ "path": path.display().to_string() });
        arguments[name] = value;
        let refused = call(&mut dispatcher, &auth, "yeban_open_project", arguments);
        assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", name);
        assert_eq!(
            refused["error"]["data"]["reason"],
            json!("createOnlyParameter"),
            "`{name}` 必须报出机器可读的理由: {refused}"
        );
        assert_eq!(
            refused["error"]["data"]["parameters"],
            json!([name]),
            "被拒的键必须逐个列出: {refused}"
        );
        assert!(
            dispatcher.domain().active_project().is_none(),
            "`{name}`: 被拒的请求不得打开任何工程"
        );
    }

    // 对照组：同样的工程、不带那四个键 ⇒ 正常打开（证明上面红的是"多给了键"）。
    let (mut dispatcher, auth) = dispatcher();
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(opened["data"]["opened"], true, "{opened}");
}

/// 建工程与既有幂等层的行为一致：同一个非空 `idempotencyKey` 只建**一次**
/// （第二次拿到 `replayed: true` 信封 + 首次的载荷），文件字节一位不改。
///
/// 为什么这条必须存在：`create: true` 是**有副作用**的（写一个新文件）。
/// 幂等层的价值正是在这种调用上 —— "同键不重复施加"是结构性的（命中缓存就
/// 走不到 `domain::execute`），但这条判据把"它真的适用于新建路径"钉成事实。
#[test]
fn create_project_respects_the_idempotency_key() {
    let scratch = Scratch::new("create-idem");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("idem-create.yeban");
    let arguments = json!({
        "path": path.display().to_string(),
        "create": true,
        "title": "Idem",
        "idempotencyKey": "create-once",
    });
    let first = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        arguments.clone(),
    );
    assert_eq!(first["status"], "success", "{first}");
    assert!(path.exists(), "首次必须真的落盘");
    let bytes_after_first = fs::read(&path).expect("读新建的工程");

    let second = call(&mut dispatcher, &auth, "yeban_open_project", arguments);
    assert_eq!(second["replayed"], true, "第二次必须命中缓存: {second}");
    // 重放的主体与首次逐字节相同（只换了信封与 id）。
    assert_eq!(first, second["response"]["result"], "重放必须返回首次结果");
    assert_eq!(
        fs::read(&path).expect("重读"),
        bytes_after_first,
        "命中缓存不得重写文件"
    );
    assert_eq!(dispatcher.replayed(), 1);
}

/// 没有 `idempotencyKey` 时，第二次 `create` 走的是**存在性拒绝**（不是缓存）：
/// 幂等层只在给了键时介入，因此"重复建同一个路径"是一个明确的 `CONFLICT`。
#[test]
fn create_without_a_key_rejects_the_second_attempt() {
    let scratch = Scratch::new("create-idem-none");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("twice.yeban");
    let arguments = json!({ "path": path.display().to_string(), "create": true });
    let first = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        arguments.clone(),
    );
    assert_eq!(first["status"], "success", "{first}");
    // ⚠ 第二次调用会撞上"已有另一个活跃工程"这条**同样**正确的前置检查
    // （与普通打开同口径）；把会话清干净才能测到**存在性**那条。
    let closed = call(&mut dispatcher, &auth, "yeban_close_project", json!({}));
    assert_eq!(closed["data"]["closed"], true, "{closed}");
    let second = call(&mut dispatcher, &auth, "yeban_open_project", arguments);
    assert_domain_error(&second, "CONFLICT", "第二次建同一个路径");
    assert_eq!(
        second["error"]["data"]["reason"], "projectAlreadyExists",
        "{second}"
    );
}

/// **概率触发在工具面上可达**：`yeban_edit_notes` 的 `add.note.probability` 真的
/// 进了工程（合并后逐字段可读），并且**真的可回退**（撤销逐字节复原）。
///
/// 改动之前 `parse_note` 根本不读这个字段 ⇒ 模型的 `probability` 能力在 MCP 工具面
/// 上不可达（渲染器也忽略它）。这条判据从**工具调用**开始，因此注入"删掉这个字段的
/// 解析"会立刻变红。
#[test]
fn edit_notes_add_carries_probability_into_the_project_and_undo_restores_it() {
    let scratch = Scratch::new("probability-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let clip = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI")
        .id
        .to_canonical_string();

    // 越界必须先响亮失败（不是静默夹紧到 1.0）。
    let bad = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip,
            "ops": [{"kind": "add", "note": {
                "startTick": 0, "pitch": 60, "durationTicks": 480, "probability": 1.5
            }}]
        }),
    );
    assert_domain_error(&bad, "OUT_OF_RANGE", "probability 1.5");
    assert_eq!(bad["error"]["data"]["field"], "probability", "{bad}");

    let bytes_before = project_bytes(&dispatcher);
    let note_id = yeban_mcp::domain::ids::deterministic_id("note:probability:e2e");
    let note_id = note_id.to_canonical_string();
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip, "includeOps": true,
            "ops": [{"kind": "add", "note": {
                "id": note_id, "startTick": 0, "pitch": 60,
                "durationTicks": 480, "probability": 0.25
            }}]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["AddNote"]["note"]["probability"], 0.25,
        "提案的 op 载荷必须带着概率: {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "概率音符" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let note = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values())
        .find(|note| note.id.to_canonical_string() == note_id)
        .expect("新音符必须在池里的那个片段里");
    assert_eq!(note.probability, Some(0.25), "合并后工程里必须带着概率");

    // 可回退：撤销一次 ⇒ 逐字节回到提案之前的工程。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (概率字段随 AddNote 一起可逆)"
    );
}

/// **工具面真的能写静态混音值**：`ops[].kind == "setParam"` 走完
/// `tools/call` → 提案 → 合并 → 撤销 的整条管线。
///
/// 这条判据对着一处**实测缺口**：模型早就有 `Op::SetParam`
/// （`AutomationTarget::TrackVolume` / `TrackPan` 直接读写 `TrackV3::volume_db` / `pan`），
/// 而在这个 kind 之前 **17** 个工具里**没有**任何一个能写它们
/// （`yeban_edit_automation` 写的是自动化**点**，`yeban_import_audio` 的 `gainDb`
/// 是**片段**增益）。三条注入都能让它变红：删掉 `parse_one` 的 `SET_PARAM_KIND` 分支
/// （未知 `kind`）、把 `old_val` 改成调用方声明（`data.proposal.ops[0]` 的载荷不再是
/// 文档现值）、或让 `compile` 无条件要求 MIDI 片段（音频片段那条路径变成 `CLIP_NOT_FOUND`）。
#[test]
fn edit_notes_set_param_writes_the_static_mix_value_and_undo_restores_it() {
    let scratch = Scratch::new("set-param-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Audio)
        .expect("样本里必须有音频轨");
    let (track_id, volume_before, pan_before) = (track.id, track.volume_db, track.pan);
    let track_text = track_id.to_canonical_string();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_none())
        .expect("样本里必须有非 MIDI 片段")
        .id
        .to_canonical_string();

    // 响亮失败三条：不可写的目标名 / 别名。
    let send_gain = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setParam", "lane": "SendGain", "value": 0.0}]}),
    );
    assert_domain_error(&send_gain, "INVALID_PARAMETER_RANGE", "SendGain 静态写");
    assert_eq!(
        send_gain["error"]["data"]["reason"], "staticLaneNotApplicable",
        "{send_gain}"
    );
    let alias = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setParam", "lane": "trackVolume", "value": 0.0}]}),
    );
    assert_domain_error(&alias, "INVALID_PARAMETER_RANGE", "别名");
    assert_eq!(
        alias["error"]["data"]["reason"], "unknownStaticLane",
        "{alias}"
    );

    let bytes_before = project_bytes(&dispatcher);
    // 目标是**非 MIDI**（音频）片段：纯静态写入不读片段内容, 因此必须被接受。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip, "includeOps": true,
            "ops": [
                {"kind": "setParam", "lane": "TrackVolume", "value": -11.5},
                {"kind": "setParam", "lane": "TrackPan", "value": 0.5}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    // 撤销载荷必须来自**当前文档**, 不是调用方声明。
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetParam"]["old_val"],
        json!(volume_before),
        "音量撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetParam"]["old_val"],
        json!(pan_before),
        "声相撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "静态混音值" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .track(&track_id)
        .expect("音轨");
    assert_eq!(after.volume_db, -11.5, "合并后静态音量必须真的改了");
    assert_eq!(after.pan, 0.5, "合并后静态声相必须真的改了");

    // 可回退：撤销一次 ⇒ 逐字节回到提案之前的工程。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (静态混音值随 Op::SetParam 一起可逆)"
    );
}

/// **工具面真的能写路由边的静态增益**：`ops[].kind == "setRoutingGain"` 走完
/// `tools/call` → 提案 → 合并 → 撤销 的整条管线。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::SetRoutingGain`（载荷是
/// `Option<f32>`：`None` = 单位增益），`read_param` / `write_param` **明文拒绝**
/// `SendGain`（"发送增益必须走 `Op::SetRoutingGain`"），`yeban_edit_automation`
/// 的 `staticValue` 又**报得出**这条边的现值 —— 而在这个 kind 之前，
/// `crates/yeban-mcp/src` 里**没有任何一个构造点**（改动前实测
/// `grep -rn 'Op::SetRoutingGain {' crates/yeban-mcp/src` 命中 **0 行**；
/// 仅有的两条提及都是文字，都在说"必须走它"）。于是工具面**读得出、写不了**。
///
/// 判据里两条写入是刻意的，各自钉住一件事：
///
/// - 第一条打在**单位增益**（`gain_db == None`）的边上 ⇒ 撤销载荷必须是 JSON `null`。
///   若撤销载荷走 `AutomationTarget::static_value`（那个入口把 `None` 折算成 `0.0`），
///   这里会读成 `0.0`，而且**模型会直接拒**（`same_gain` 逐位比较 ⇒ `OpStateMismatch`）；
/// - 第二条打在**有具体增益**的边上并写 `null` ⇒ `null` 必须真的把边变回单位增益
///   （`Some(0.0)` 是另一件事）。
///
/// 注入（实测红）：删掉 `parse_one` 的 `SET_ROUTING_GAIN_KIND` 分支（未知 `kind`）；
/// 把 `old_gain_db` 换成 `AutomationTarget::static_value` 的读数（第一条断言读到
/// `0.0`）；把 `new_gain_db` 由 `*gain_db` 改成 `Some(gain_db.unwrap_or(0.0))`
/// （第二条不再是 `null`）；或无条件要求 MIDI 片段。
#[test]
fn edit_notes_set_routing_gain_writes_the_edge_and_undo_restores_it() {
    let scratch = Scratch::new("routing-gain-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    // 样本里两种边都有：两条 `None`（单位增益）与一条 `Some(-12.0)`。
    let unit_edge = project
        .routing_graph
        .edges
        .values()
        .find(|edge| edge.gain_db.is_none())
        .expect("样本里必须有单位增益的边")
        .id;
    let gain_edge = project
        .routing_graph
        .edges
        .values()
        .find(|edge| edge.gain_db.is_some())
        .expect("样本里必须有带增益的边");
    let (gain_edge_id, gain_before) = (gain_edge.id, gain_edge.gain_db.expect("Some"));
    let (track_id, clip_id) = {
        let clip = project
            .clip_pool
            .values()
            .find(|entry| entry.content.notes().is_none())
            .expect("样本里必须有非 MIDI 片段")
            .id;
        let track = project
            .tracks
            .values()
            .find(|track| track.kind == yeban_model::TrackKind::Audio)
            .expect("样本里必须有音频轨")
            .id;
        (track, clip)
    };
    let (track_text, clip_text) = (
        track_id.to_canonical_string(),
        clip_id.to_canonical_string(),
    );
    let (unit_text, gain_text) = (
        unit_edge.to_canonical_string(),
        gain_edge_id.to_canonical_string(),
    );

    // 缺口的前一半：**读侧**报得出这条边的静态值（工具面此前只能读）。
    let reading = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_automation",
        json!({"trackId": track_text, "lane": "SendGain", "edgeId": unit_text, "ticks": [0]}),
    );
    assert_eq!(reading["status"], "success", "{reading}");
    assert_eq!(
        reading["data"]["read"]["values"][0]["staticValue"], 0.0,
        "读侧报的是把 `None` 折算成 0.0 之后的单位增益: {reading}"
    );

    // 响亮失败三条：未知键（含最危险的 `gainDb`）/ 不存在的边 / 收窄后非有限。
    let unknown = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip_text,
               "ops": [{"kind": "setRoutingGain", "edgeId": unit_text,
                        "gainDb": -3.0}]}),
    );
    assert_domain_error(&unknown, "INVALID_PARAMETER_RANGE", "模型字段名 `gainDb`");
    assert_eq!(
        unknown["error"]["data"]["reason"], "unknownRoutingGainField",
        "{unknown}"
    );
    let missing = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip_text,
               "ops": [{"kind": "setRoutingGain",
                        "edgeId": "01J8ZQ00000000000000000999", "value": -3.0}]}),
    );
    assert_domain_error(&missing, "ENTITY_NOT_FOUND", "不存在的路由边");
    assert_eq!(
        missing["error"]["data"]["reason"], "routingEdgeNotFound",
        "{missing}"
    );
    let non_finite = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip_text,
               "ops": [{"kind": "setRoutingGain", "edgeId": unit_text, "value": 1e300}]}),
    );
    assert_domain_error(
        &non_finite,
        "INVALID_PARAMETER_RANGE",
        "收窄到 f32 后非有限",
    );
    assert_eq!(
        non_finite["error"]["data"]["reason"], "nonFiniteValue",
        "{non_finite}"
    );

    let bytes_before = project_bytes(&dispatcher);
    // 目标是**非 MIDI**（音频）片段：纯路由级写入一个音符都不读, 因此必须被接受。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text, "includeOps": true,
            "ops": [
                {"kind": "setRoutingGain", "edgeId": unit_text, "value": -4.5},
                {"kind": "setRoutingGain", "edgeId": gain_text, "value": null}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["title"], "路由级编辑: 2 步",
        "描述必须如实说这是路由级编辑 (不冒充音轨级): {created}"
    );
    // 撤销载荷必须来自**当前文档**的**原样** `Option<f32>`。
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetRoutingGain"]["old_gain_db"],
        Value::Null,
        "单位增益那条边的撤销载荷必须是 `null` (不是 0.0): {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetRoutingGain"]["new_gain_db"],
        json!(-4.5),
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetRoutingGain"]["old_gain_db"],
        json!(gain_before),
        "撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetRoutingGain"]["new_gain_db"],
        Value::Null,
        "`null` 写进去的是单位增益: {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "路由边增益" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher.domain().active_project().expect("工程");
    assert_eq!(
        after.routing_graph.edge(&unit_edge).expect("边").gain_db,
        Some(-4.5),
        "合并后那条边必须真的改了"
    );
    assert_eq!(
        after.routing_graph.edge(&gain_edge_id).expect("边").gain_db,
        None,
        "写 `null` 必须真的把那条边变回单位增益"
    );

    // 合并之后同一个读入口报得出新值（读侧与写侧落在**同一个**模型字段上）。
    let reading = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_automation",
        json!({"trackId": track_text, "lane": "SendGain", "edgeId": unit_text, "ticks": [0]}),
    );
    assert_eq!(reading["status"], "success", "{reading}");
    assert_eq!(
        reading["data"]["read"]["values"][0]["staticValue"], -4.5,
        "写进去的值必须被读侧看见: {reading}"
    );

    // 可回退：撤销一次 ⇒ 逐字节回到提案之前的工程。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (路由边增益随 Op::SetRoutingGain 一起可逆)"
    );
}

/// **工具面真的能写通道条的静音 / 独奏**：`ops[].kind == "setTrackMute"` /
/// `"setTrackSolo"` 走完 `tools/call` → 提案 → 合并 → 撤销 的整条管线。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::SetTrackMute` / `Op::SetTrackSolo`
/// （载荷是 `bool`，各带 `old_mute` / `old_solo` 撤销载荷），母带渲染器的 `audible`
/// 判定真的读 `track.mute` / `track.solo`，而这两个变体在整个 `crates/yeban-mcp` 里
/// **一次都没有被构造过**（`git grep -c 'Op::SetTrackMute' HEAD -- crates/yeban-mcp/src`
/// 在改动前是 0 个文件）。注入都能让它变红：删掉 `parse_one` 的两个分支（未知 `kind`）、
/// 把 `TrackFlag::read` 写死成常量（`data.proposal.ops[*]` 的撤销载荷不再是文档现值）、
/// 或无条件要求 MIDI 片段（音频片段那条路径变成 `CLIP_NOT_FOUND`）。
///
/// 判据里的两段写入是刻意的：第二段在文档**已经是** `true` 时再写 `false`，
/// 因此"撤销载荷来自文档"这条断言有牙齿 —— 若只写一次（文档现值恰好是 `false`），
/// 把 `old_*` 写死成 `false` 的注入也能全绿（实测过一次，故补第二段）。
#[test]
fn edit_notes_track_flags_write_mute_and_solo_and_undo_restores_them() {
    let scratch = Scratch::new("track-flags-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Audio)
        .expect("样本里必须有音频轨");
    let (track_id, mute_before, solo_before) = (track.id, track.mute, track.solo);
    let track_text = track_id.to_canonical_string();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_none())
        .expect("样本里必须有非 MIDI 片段")
        .id
        .to_canonical_string();

    // 响亮失败：猜一个更短的名字（`setMute`）不是别名；`value` 不是布尔；
    // 开关对象里的蛇形 `track_id` 是未知键（逐条点名的唯一拼法是驼峰 `trackId`,
    // ⭐ 它自 WALL ② 拆除后是**合法**的可选字段, 这里改用蛇形守住"未知键一律拒"）。
    let alias = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setMute", "value": true}]}),
    );
    assert_domain_error(&alias, "INVALID_PARAMETER_RANGE", "`setMute` 别名");
    assert!(
        alias["error"]["data"]["supportedKinds"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "setTrackMute")),
        "未知 kind 的响应必须报出全集: {alias}"
    );
    let number = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setTrackMute", "value": 1}]}),
    );
    assert_domain_error(&number, "INVALID_PARAMETER_RANGE", "开关值不是布尔");
    assert_eq!(
        number["error"]["data"]["reason"], "valueMustBeBoolean",
        "{number}"
    );
    let nested = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setTrackMute", "value": true, "track_id": track_text}]}),
    );
    assert_domain_error(&nested, "INVALID_PARAMETER_RANGE", "蛇形 track_id");
    assert_eq!(
        nested["error"]["data"]["reason"], "unknownFlagField",
        "{nested}"
    );

    let bytes_before = project_bytes(&dispatcher);
    // 目标是**非 MIDI**（音频）片段：纯开关写入不读片段内容, 因此必须被接受。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip, "includeOps": true,
            "ops": [
                {"kind": "setTrackMute", "value": true},
                {"kind": "setTrackSolo", "value": true}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    // 撤销载荷必须来自**当前文档**, 不是调用方声明。
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["old_mute"],
        json!(mute_before),
        "静音撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetTrackSolo"]["old_solo"],
        json!(solo_before),
        "独奏撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["title"], "音轨级编辑: 2 步",
        "描述必须如实说这是音轨级编辑 (不冒充音符编辑): {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "通道条开关" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .track(&track_id)
        .expect("音轨");
    assert!(after.mute, "合并后静音必须真的生效");
    assert!(after.solo, "合并后独奏必须真的生效");

    // 第二段：文档此刻**已经是** `true`，再写 `false`。
    // 这一段是"撤销载荷来自文档"的**牙齿**：文档值恰好等于注入常量时，
    // 把 `old_mute` / `old_solo` 写死成 `false` 的注入也能全绿（实测过一次）。
    let bytes_after_first_merge = project_bytes(&dispatcher);
    let cleared = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip, "includeOps": true,
            "ops": [
                {"kind": "setTrackMute", "value": false},
                {"kind": "setTrackSolo", "value": false}
            ]
        }),
    );
    assert_eq!(cleared["status"], "success", "{cleared}");
    assert_eq!(
        cleared["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["old_mute"], true,
        "第二次写入的撤销载荷必须是上一次真的落盘的 true: {cleared}"
    );
    assert_eq!(
        cleared["data"]["proposal"]["ops"][1]["op"]["SetTrackSolo"]["old_solo"], true,
        "第二次写入的撤销载荷必须是上一次真的落盘的 true: {cleared}"
    );
    let cleared_id = cleared["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": cleared_id, "commitMessage": "取消开关" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .track(&track_id)
        .expect("音轨");
    assert!(!after.mute && !after.solo, "第二次合并必须把两个开关关掉");

    // 可回退：两步各自可撤销 ⇒ 第一次撤销回到第一段的状态, 第二次逐字节回到最初。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_first_merge,
        "一次撤销必须回到第一段合并之后的工程字节"
    );
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (静音 / 独奏随模型变体一起可逆)"
    );
}

/// ⭐ **WALL ② 拆除**：一次 `yeban_edit_notes` 里用 `ops[].trackId` 逐条点名
/// **三条不同音轨** 做静音 / 独奏 / 音量，走完 提案 → 合并 → 撤销 的整条管线。
/// 此前这三个形态的目标只能是顶层 `trackId` 那**一条**轨 ⇒ 跨轨批量必须拆成多个
/// 提案；现在批内每条都自备目标时顶层 `trackId` / `clipId` **接受但不读**。
///
/// 注入都能让它变红：删掉 `parse_one` 开关分支的 `read_optional_id`（`unknownFlagField`）、
/// 把 `compile` 里的 `unwrap_or(*track_id)` 改回 `*track_id`（`ops[0]` 的目标不再是 a）、
/// 或把 `plan_edit_notes` 的批谓词门控退回 `all_self_addressed`（信封指向 decoy 轨时
/// 回退形态会把三条全写到 decoy 上，或占位路径根本走不通）。
#[test]
fn edit_notes_per_op_track_id_batches_three_tracks_in_one_proposal() {
    let scratch = Scratch::new("per-op-track-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let ids: Vec<yeban_model::EntityId> = project.tracks.keys().copied().collect();
    assert!(ids.len() >= 3, "样本里必须有至少三条音轨: {}", ids.len());
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    let (mute_before, solo_before, volume_before) = (
        project.track(&a).expect("音轨").mute,
        project.track(&b).expect("音轨").solo,
        project.track(&c).expect("音轨").volume_db,
    );
    // 顶层两个实参传**别的**实体：批内每条都自备 `trackId` ⇒ 它们一个字节都不被读。
    let envelope_track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Audio)
        .expect("样本里必须有音频轨")
        .id;
    let envelope_clip = project
        .clip_pool
        .values()
        .next()
        .expect("样本里必须有片段池条目")
        .id;
    let bytes_before = project_bytes(&dispatcher);

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": envelope_track.to_canonical_string(),
            "clipId": envelope_clip.to_canonical_string(),
            "includeOps": true,
            "ops": [
                {"kind": "setTrackMute", "trackId": a.to_canonical_string(), "value": !mute_before},
                {"kind": "setTrackSolo", "trackId": b.to_canonical_string(), "value": !solo_before},
                {"kind": "setParam", "trackId": c.to_canonical_string(), "lane": "TrackVolume", "value": -6.5}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    // 目标身份逐条点名：载荷里的 `track_id` 必须是各自那条, 不是顶层 decoy。
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["track_id"],
        json!(a.to_canonical_string()),
        "静音目标必须是 ops[].trackId 点名的音轨: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["old_mute"],
        json!(mute_before),
        "撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetTrackSolo"]["track_id"],
        json!(b.to_canonical_string()),
        "独奏目标必须是 ops[].trackId 点名的音轨: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][2]["op"]["SetParam"]["target"],
        json!({"TrackVolume": {"track_id": c.to_canonical_string()}}),
        "setParam 目标必须是 ops[].trackId 点名的音轨: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][2]["op"]["SetParam"]["old_val"],
        json!(volume_before),
        "音量撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["title"], "音轨级编辑: 3 步",
        "描述必须如实说这是音轨级编辑: {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "跨轨批量" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert_eq!(
        project.track(&a).expect("音轨").mute,
        !mute_before,
        "a 的静音必须真的改了"
    );
    assert_eq!(
        project.track(&b).expect("音轨").solo,
        !solo_before,
        "b 的独奏必须真的改了"
    );
    assert_eq!(
        project.track(&c).expect("音轨").volume_db,
        -6.5,
        "c 的音量必须真的改了"
    );

    // 可回退：撤销一次 ⇒ 逐字节回到提案之前的工程。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (跨轨批量随同一个提案一起可逆)"
    );
}

/// **工具面真的能逐点编辑弯音曲线**（ADR-0019，抹平创作墙 ⑤）：在
/// `setPitchBendPoint` 之前，模型层的 `MidiNote::pitch_bend_curve` 只能被
/// `yeban_edit_notes` 的 `add` 整条写入，**没有任何工具能对既有音符增删改单个点**
/// （要改第 3 个点就得删掉整个音符重建）。
///
/// 判据的牙齿：
/// 1. 撤销载荷 `old_cents` 必须来自**当前文档**（不是调用方声明）；
/// 2. 删除用 `cents: null`（与 `setTempoPoint` 同形），删除不存在的 tick ⇒
///    结构化 `pitchBendPointNotFound`，而不是静默成功；
/// 3. 越界（±1200 之外）与未知键都响亮拒绝；
/// 4. 两次合并后撤销两次 ⇒ 逐字节回到提案之前的工程。
#[test]
fn edit_notes_set_pitch_bend_point_inserts_updates_and_deletes_one_point() {
    let scratch = Scratch::new("pitch-bend-point-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some_and(|notes| !notes.is_empty()))
        .expect("样本里必须有带音符的 MIDI 片段")
        .id;
    let clip_text = clip.to_canonical_string();
    let note_id = project
        .clip_pool
        .get(&clip)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.values().next())
        .expect("片段里必须至少有一个音符")
        .id;
    let note_text = note_id.to_canonical_string();
    let track_text = project
        .tracks
        .values()
        .find(|track| {
            track
                .clips
                .values()
                .any(|placement| placement.clip_id == clip)
        })
        .or_else(|| {
            project
                .tracks
                .values()
                .find(|track| track.kind == yeban_model::TrackKind::Midi)
        })
        .expect("样本里必须有摆放该片段的音轨")
        .id
        .to_canonical_string();
    let curve_before = project
        .clip_pool
        .get(&clip)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.get(&note_id))
        .expect("音符必须存在")
        .pitch_bend_curve
        .clone();
    assert!(
        curve_before.is_empty(),
        "夹具音符的弯音曲线必须为空 (插入路径才无歧义): {curve_before:?}"
    );

    let bytes_before = project_bytes(&dispatcher);

    // ① 一次提案里插两个点：两个 `old_cents` 都必须如实是 null。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text, "includeOps": true,
            "ops": [
                {"kind": "setPitchBendPoint", "noteId": note_text, "tick": 120, "cents": 300},
                {"kind": "setPitchBendPoint", "noteId": note_text, "tick": 240, "cents": -300}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let ops = created["data"]["proposal"]["ops"]
        .as_array()
        .expect("ops 数组");
    assert_eq!(
        ops[0]["op"]["SetNotePitchBendPoint"]["old_cents"],
        Value::Null,
        "插入时撤销载荷必须是 null: {created}"
    );
    assert_eq!(
        ops[0]["op"]["SetNotePitchBendPoint"]["new_cents"], 300,
        "{created}"
    );
    assert_eq!(
        ops[1]["op"]["SetNotePitchBendPoint"]["old_cents"],
        Value::Null,
        "{created}"
    );
    assert_eq!(
        ops[1]["op"]["SetNotePitchBendPoint"]["new_cents"], -300,
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["title"], "音符编辑: 2 步",
        "描述必须如实说这是音符级编辑: {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "插入两个弯音点" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let view = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    assert_eq!(view["status"], "success", "{view}");
    let stored =
        &view["data"]["project"]["clip_pool"][&clip_text]["content"]["Midi"]["notes"][&note_text];
    assert_eq!(
        stored["pitch_bend_curve"],
        json!([[120, 300], [240, -300]]),
        "插入的两个点必须真的落进文档: {stored}"
    );

    // ② 改一个点 + 删一个点：撤销载荷必须来自当前文档。
    let mutated = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text, "includeOps": true,
            "ops": [
                {"kind": "setPitchBendPoint", "noteId": note_text, "tick": 120, "cents": -50},
                {"kind": "setPitchBendPoint", "noteId": note_text, "tick": 240, "cents": null}
            ]
        }),
    );
    assert_eq!(mutated["status"], "success", "{mutated}");
    let ops = mutated["data"]["proposal"]["ops"]
        .as_array()
        .expect("ops 数组");
    assert_eq!(
        ops[0]["op"]["SetNotePitchBendPoint"]["old_cents"], 300,
        "改值的撤销载荷必须等于文档现值: {mutated}"
    );
    assert_eq!(
        ops[0]["op"]["SetNotePitchBendPoint"]["new_cents"], -50,
        "{mutated}"
    );
    assert_eq!(
        ops[1]["op"]["SetNotePitchBendPoint"]["old_cents"], -300,
        "删除的撤销载荷必须等于文档现值: {mutated}"
    );
    assert_eq!(
        ops[1]["op"]["SetNotePitchBendPoint"]["new_cents"],
        Value::Null,
        "{mutated}"
    );
    let proposal_id = mutated["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "改一个删一个" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let view = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    let stored =
        &view["data"]["project"]["clip_pool"][&clip_text]["content"]["Midi"]["notes"][&note_text];
    assert_eq!(
        stored["pitch_bend_curve"],
        json!([[120, -50]]),
        "改值与删除必须真的落进文档: {stored}"
    );

    // ③ 三条响亮失败。
    let ghost = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text,
            "ops": [{"kind": "setPitchBendPoint", "noteId": note_text, "tick": 999, "cents": null}]
        }),
    );
    assert_domain_error(&ghost, "ENTITY_NOT_FOUND", "删除不存在的弯音点");
    assert_eq!(
        ghost["error"]["data"]["reason"], "pitchBendPointNotFound",
        "{ghost}"
    );
    assert_eq!(ghost["error"]["data"]["tick"], 999, "{ghost}");

    let unknown = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text,
            "ops": [{"kind": "setPitchBendPoint", "noteId": note_text, "tick": 120,
                     "cents": 0, "curve": "linear"}]
        }),
    );
    assert_domain_error(&unknown, "INVALID_PARAMETER_RANGE", "未知键");
    assert_eq!(
        unknown["error"]["data"]["reason"], "unknownSetPitchBendPointField",
        "{unknown}"
    );

    let too_far = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text,
            "ops": [{"kind": "setPitchBendPoint", "noteId": note_text, "tick": 120, "cents": 1201}]
        }),
    );
    assert_domain_error(&too_far, "OUT_OF_RANGE", "cents 越界");
    assert_eq!(too_far["error"]["data"]["field"], "cents", "{too_far}");

    let non_integer = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip_text,
            "ops": [{"kind": "setPitchBendPoint", "noteId": note_text, "tick": 120, "cents": 12.5}]
        }),
    );
    assert_domain_error(&non_integer, "INVALID_PARAMETER_RANGE", "非整数音分");
    assert_eq!(
        non_integer["error"]["data"]["reason"], "centsMustBeInteger",
        "{non_integer}"
    );

    // ④ 两次合并 ⇒ 撤销两次回到提案之前的工程（逐字节）。
    for _ in 0..2 {
        let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
        assert_eq!(undone["status"], "success", "{undone}");
    }
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (两个提案一起可逆)"
    );
}

/// **工具面真的能取走一整条音轨**：`ops[].kind == "removeTrack"` 走完
/// `tools/call` → 提案 → 合并 → 撤销 的整条管线，而且它**自带寻址**（顶层
/// `trackId` / `clipId` 的内容不被读取）。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::RemoveTrack`（载荷 `track_id` +
/// 整条 `previous_track` 撤销载荷），而它在整个 `crates/yeban-mcp` 里**一次都没有被
/// 构造过**（两个口径实测都是 0：① `Op::RemoveTrack\s*\{` ② `Op::RemoveTrack\b`；
/// 同一模式对 `Op::AddTrack` 读 3 / 5 ⇒ 模式有效）。而 **写侧造得出音轨**：
/// `yeban_open_project` 的 `create: true` 与 `yeban_propose_section` 都真的构造
/// `Op::AddTrack` ⇒ 建得出的音轨取不走（唯一出路是 `yeban_undo`，那会连带回退同一
/// 提交里的其它一切）。读侧却一直在报身份（`yeban_query_project` 的 `tracks`）。
///
/// 判据的**牙齿**：① 被取走的那条音轨在夹具里**自己带着摆放**，因此"撤销载荷是整条
/// 音轨（含子结构）"这条断言有内容可查；② 顶层 `trackId` / `clipId` 传的是**别的**
/// 实体（另一条音轨 + 一个合法 ULID 片段身份），若实现改成读顶层身份就会取错对象或
/// 报错；③ 主总线那一次必须**响亮拒绝**（`CONFLICT`），而不是"顺带把主总线也摘了"。
#[test]
fn edit_notes_remove_track_deletes_one_track_and_undo_restores_it() {
    let scratch = Scratch::new("remove-track-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    // 被取走的那条：非主总线，且**自己带着摆放**（撤销载荷必须把子结构一起带回）。
    let target = project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id && !track.clips.is_empty())
        .expect("样本里必须有带摆放的非主总线音轨");
    let target_id = target.id;
    let target_clips = target.clips.len();
    let target_name = target.name.clone();
    let master_id = project.master_bus_track_id;
    // G2：取走它必须连带清掉它在路由图里的边与节点（下面逐条钉住）。
    let incident: Vec<String> = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.source_node == target_id || edge.destination_node == target_id)
        .map(|edge| edge.id.to_canonical_string())
        .collect();
    let node_in_graph = project.routing_graph.nodes.contains(&target_id);
    let nodes_before = project.routing_graph.nodes.len();
    let edges_before = project.routing_graph.edges.len();
    // 顶层两个实参传**别的**实体：本形态一个都不读。
    let envelope_track = project
        .tracks
        .values()
        .find(|track| track.id != target_id)
        .expect("样本里必须不止一条音轨")
        .id;
    let envelope_clip = project
        .clip_pool
        .values()
        .next()
        .expect("样本里必须有片段池条目")
        .id;
    let bytes_before = project_bytes(&dispatcher);

    let target_text = target_id.to_canonical_string();
    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": envelope_track.to_canonical_string(),
            "clipId": envelope_clip.to_canonical_string(),
            "ops": [{"kind": "removeTrack", "trackId": target_text}],
            "includeOps": true,
        }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    // T-FIX-2005376：`RemoveTrack` 自己原子收走节点与全部入/出边，提案只剩一条 op。
    let ops = &proposed["data"]["proposal"]["ops"];
    let planned = ops.as_array().expect("ops 必须是数组");
    assert_eq!(planned.len(), 1, "取走音轨只需要一条原子 op: {proposed}");
    let remove = &planned[0];
    let payload = &remove["op"]["RemoveTrack"];
    assert_eq!(payload["track_id"], json!(target_text));
    assert_eq!(
        payload["previous_track"]["name"],
        json!(target_name),
        "撤销载荷必须是**文档里那一条**音轨 (整条, 不是调用方声明的)"
    );
    assert_eq!(
        payload["previous_track"]["clips"]
            .as_object()
            .map(serde_json::Map::len),
        Some(target_clips),
        "撤销载荷必须把音轨自己的摆放一起带上"
    );
    let snapshot_node = payload
        .get("previous_routing_node")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    assert_eq!(
        snapshot_node, node_in_graph,
        "撤销载荷必须记下删除前该轨在不在图里: {proposed}"
    );
    let snapshot_edges: Vec<&str> = payload
        .get("previous_routing_edges")
        .and_then(serde_json::Value::as_array)
        .map(|edges| {
            edges
                .iter()
                .map(|edge| edge["id"].as_str().expect("边身份"))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        snapshot_edges,
        incident.iter().map(String::as_str).collect::<Vec<_>>(),
        "撤销载荷必须逐条收下删除前命中该轨的边: {proposed}"
    );
    assert!(
        node_in_graph,
        "夹具前提: 被取走的音轨必须在路由图里 (否则本判据的 G2 牙齿是空的)"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "取走音轨" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let after = dispatcher.domain().active_project().expect("工程");
    assert!(
        !after.tracks.contains_key(&target_id),
        "合并后那条音轨必须真的从 `tracks` 里消失"
    );
    assert!(
        after.tracks.contains_key(&envelope_track),
        "顶层 `trackId` 传的那条音轨**不是**目标, 必须一动不动"
    );
    assert!(after.tracks.contains_key(&master_id), "主总线必须还在");
    assert!(after.validate().is_ok(), "取走之后工程必须仍然合法");
    // G2：孤儿节点/悬空边会让 `yeban_render_master` **整体失败**（"路由图里的源节点
    // 没有对应的音轨"）⇒ 图必须与 `tracks` 同步减去这一条。
    assert!(
        after
            .routing_graph
            .nodes
            .iter()
            .all(|node| *node != target_id),
        "G2: 该轨的节点必须随音轨一起消失"
    );
    assert!(
        after
            .routing_graph
            .edges
            .values()
            .all(|edge| edge.source_node != target_id && edge.destination_node != target_id),
        "G2: 指向该轨的边必须随音轨一起消失"
    );
    assert_eq!(
        after.routing_graph.nodes.len(),
        nodes_before - usize::from(node_in_graph),
        "G2: 节点集合只少了这一条"
    );
    assert_eq!(
        after.routing_graph.edges.len(),
        edges_before - incident.len(),
        "G2: 边只少了命中该轨的那些"
    );
    // 真正的回归判据：删轨之后母带渲染必须整体成功（修复前这里是 RENDER_FAILED）。
    let rendered = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(
        rendered["status"], "success",
        "G2 回归: 取走音轨后路由图不得留下孤儿节点: {rendered}"
    );

    // 读侧与写侧落在同一个模型字段上: `yeban_query_project` 的 `project.tracks` 里没有它了。
    let reading = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 1000}),
    );
    assert_eq!(reading["status"], "success", "{reading}");
    assert!(
        reading["data"]["project"]["tracks"]
            .get(&target_text)
            .is_none(),
        "读侧必须报不出这条音轨了: {reading}"
    );
    assert!(
        reading["data"]["project"]["tracks"]
            .get(envelope_track.to_canonical_string())
            .is_some(),
        "别的音轨必须还被报出来 (阴性对照): {reading}"
    );

    // 可回退：一次撤销 ⇒ 逐字节回到提案之前的工程（含音轨自己的摆放）。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    let restored = dispatcher.domain().active_project().expect("工程");
    assert!(
        restored.routing_graph.nodes.contains(&target_id),
        "撤销必须把该轨的节点放回图里"
    );
    assert_eq!(
        restored
            .routing_graph
            .edges
            .values()
            .filter(|edge| edge.source_node == target_id || edge.destination_node == target_id)
            .count(),
        incident.len(),
        "撤销必须把命中的边全部放回"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (音轨随 Op::RemoveTrack 的逆 AddTrack 一起回来)"
    );

    // ---- 两条**批的形状自相矛盾**的口径在 `tools/call` 层也真的生效 ----
    // ① `removeTrack` 与别的 `kind` 同给 ⇒ 拒绝（摘掉它 / 改它是同一批里的两件事）。
    let mixed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": envelope_track.to_canonical_string(),
            "clipId": envelope_clip.to_canonical_string(),
            "ops": [
                {"kind": "removeTrack", "trackId": target_text},
                {"kind": "setTrackMute", "value": true},
            ],
        }),
    );
    assert_domain_error(&mixed, "INVALID_PARAMETER_RANGE", "取走与编辑不能同给");
    assert_eq!(
        mixed["error"]["data"]["reason"], "removeTrackTakesNoOtherOps",
        "{mixed}"
    );
    assert_eq!(
        mixed["error"]["data"]["trackId"],
        json!(target_text),
        "报出的必须是**被取走**的那条音轨: {mixed}"
    );
    // ② `removeTrack` 与 `placement` 同给 ⇒ 拒绝（摘掉它 / 在它上面摆是相反的两件事）。
    let with_placement = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": envelope_track.to_canonical_string(),
            "clipId": envelope_clip.to_canonical_string(),
            "ops": [{"kind": "removeTrack", "trackId": target_text}],
            "placement": {"startTick": 0},
        }),
    );
    assert_domain_error(
        &with_placement,
        "INVALID_PARAMETER_RANGE",
        "取走整条音轨与摆片段不能同给",
    );
    assert_eq!(
        with_placement["error"]["data"]["reason"], "removeTrackIsNotPlacement",
        "{with_placement}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "两次被拒的调用都不得改工程"
    );
}

/// **主总线取不走，而且失败是带内领域错误**：同一个 `removeTrack` 形态指向
/// `master_bus_track_id` 时，`tools/call` 报 `CONFLICT`
/// （`data.reason == "masterBusTrackCannotBeRemoved"`），工程一个字节都不改。
///
/// 这条与模型自己的不变量对齐：`Op::validate` 用 `OpStateMismatch` 拒绝取走主总线
/// （`YebanProjectV1::validate` 要求"有音轨时主总线在 `tracks` 里且 `kind == Master`"，
/// 而且 `master_bus_track_id` 不能悬空），本层把它提前报成契约码 `CONFLICT` —— 与
/// `removeRoutingNode` 拒绝主总线节点（`masterBusNodeCannotBeRemoved`）同一口径。
#[test]
fn edit_notes_remove_track_refuses_the_master_bus() {
    let scratch = Scratch::new("remove-track-master-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let master = project.master_bus_track_id;
    let master_text = master.to_canonical_string();
    // 顶层 `clipId` 只用来让信封**形状合法**（本形态一个都不读）。
    let envelope_clip = project
        .clip_pool
        .values()
        .next()
        .expect("样本里必须有片段池条目")
        .id
        .to_canonical_string();
    let other = project
        .tracks
        .values()
        .find(|track| track.id != master)
        .expect("样本里必须有非主总线音轨")
        .id
        .to_canonical_string();
    let bytes_before = project_bytes(&dispatcher);

    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": master_text,
            "clipId": envelope_clip,
            "ops": [{"kind": "removeTrack", "trackId": master_text}],
        }),
    );
    assert_domain_error(&refused, "CONFLICT", "主总线不能被取走");
    assert_eq!(
        refused["error"]["data"]["reason"], "masterBusTrackCannotBeRemoved",
        "{refused}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒的调用不得改工程"
    );

    // 阴性对照: 同一次调用换成一条非主总线音轨 ⇒ 建得出提案（上面红的不是"全都拒"）。
    let accepted = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": master_text,
            "clipId": envelope_clip,
            "ops": [{"kind": "removeTrack", "trackId": other}],
        }),
    );
    assert_eq!(accepted["status"], "success", "{accepted}");
}

/// **工具面真的能改设备链**：`ops[].kind == "insertDevice"` / `"removeDevice"` 走完
/// `tools/call` → 提案 → 合并 →（读侧）→ 撤销 的整条管线。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::InsertDevice` / `Op::RemoveDevice`
/// （各带自包含 / 从文档读的撤销载荷，`Op::validate` 已经管住槽位越界、设备身份重复与
/// 参数有限性），而这两个变体在整个 `crates/yeban-mcp/src` 里**一次都没有被构造过**
/// （两口径普查见 `domain/notes.rs` 模块头的表）⇒ 工具面能**看见**设备链
/// （`yeban_query_engine_state` 的 `tracks[].devices[]`，含 `latencySamples`）却
/// **造不出、也取不走**任何一台设备，而 `latency_samples` 是 PDC 的**唯一**延迟来源
/// （`ARCH-PDC-001`）。
///
/// 判据的**牙齿**：① 顶层 `trackId` / `clipId` 传的是**别的**实体（另一条音轨 + 一个
/// 合法片段身份），实现若读顶层身份就会取错对象；② 新设备的 `latencySamples` 必须
/// 出现在读侧的 `totalLatencySamples` 上（PDC 的输入真的变了，不只是形状变了）；
/// ③ 取走之后链上少一台且总延迟**回落**（阴性对照防"读侧永远报同一份"）；
/// ④ 两次撤销逐字节复原。
#[test]
fn edit_notes_device_crud_reaches_the_engine_state_reading_and_undo_restores_it() {
    let scratch = Scratch::new("device-crud-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let (track, chain_len, total_before) = project
        .tracks
        .values()
        .find(|track| !track.devices.is_empty())
        .map(|track| {
            let total: u64 = track
                .devices
                .iter()
                .map(|device| u64::from(device.latency_samples))
                .sum();
            (track.id, track.devices.len(), total)
        })
        .expect("样本里必须有带设备链的音轨");
    let track_text = track.to_canonical_string();
    // 顶层两个实参传**别的**实体：两个设备形态一个都不读。
    let envelope_track = project
        .tracks
        .values()
        .find(|candidate| candidate.id != track)
        .expect("样本里必须不止一条音轨")
        .id
        .to_canonical_string();
    let envelope_clip = project
        .clip_pool
        .values()
        .next()
        .expect("样本里必须有片段池条目")
        .id
        .to_canonical_string();
    let bytes_before = project_bytes(&dispatcher);
    let fresh = "01J8ZQ00000000000000000DEV";

    // ---- 插入：缺省 `slotIndex` ⇒ 追加到链尾 ----
    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": envelope_track,
            "clipId": envelope_clip,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_text,
                "device": {
                    "deviceId": fresh,
                    "name": "Probe Effect",
                    "kind": "ExternalEffect",
                    "bypassed": false,
                    "latencySamples": 64,
                    "params": [{"name": "mix", "value": 0.5}],
                },
            }],
            "includeOps": true,
        }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    let ops = &proposed["data"]["proposal"]["ops"];
    assert_eq!(ops.as_array().map(Vec::len), Some(1), "{proposed}");
    assert_eq!(
        ops[0]["op"]["InsertDevice"]["slot_index"], chain_len,
        "缺省 = 追加到链尾: {proposed}"
    );
    assert_eq!(
        ops[0]["op"]["InsertDevice"]["device"]["latency_samples"], 64,
        "PDC 的唯一延迟来源必须真的进载荷: {proposed}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "插一台设备" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");

    // 读侧（`yeban_query_engine_state` 的 `track.devices[]`）必须逐槽报出它，
    // 而且链的总延迟必须真的涨了 64。
    let reading = call(
        &mut dispatcher,
        &auth,
        "yeban_query_engine_state",
        json!({ "trackId": track_text }),
    );
    assert_eq!(reading["status"], "success", "{reading}");
    let devices = &reading["data"]["track"]["devices"];
    assert_eq!(
        devices[chain_len]["deviceId"], fresh,
        "读侧必须在新槽位报出这台设备: {reading}"
    );
    assert_eq!(devices[chain_len]["latencySamples"], 64, "{reading}");
    assert_eq!(
        reading["data"]["track"]["deviceCount"],
        chain_len + 1,
        "{reading}"
    );
    assert_eq!(
        reading["data"]["track"]["totalLatencySamples"],
        total_before + 64,
        "PDC 的输入必须真的变了 (不只是形状): {reading}"
    );

    // ---- 取走：按**身份**寻址（不是下标）----
    let removed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": envelope_track,
            "clipId": envelope_clip,
            "ops": [{"kind": "removeDevice", "trackId": track_text, "deviceId": fresh}],
            "includeOps": true,
        }),
    );
    assert_eq!(removed["status"], "success", "{removed}");
    assert_eq!(
        removed["data"]["proposal"]["ops"][0]["op"]["RemoveDevice"]["slot_index"], chain_len,
        "身份必须被翻译成它**当前**所在的槽位: {removed}"
    );
    assert_eq!(
        removed["data"]["proposal"]["ops"][0]["op"]["RemoveDevice"]["previous_device"]["latency_samples"],
        64,
        "撤销载荷必须是文档里那一台: {removed}"
    );
    let removed_id = removed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": removed_id, "commitMessage": "取走一台设备" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let reading = call(
        &mut dispatcher,
        &auth,
        "yeban_query_engine_state",
        json!({ "trackId": track_text }),
    );
    assert_eq!(
        reading["data"]["track"]["deviceCount"], chain_len,
        "取走之后链上必须少一台: {reading}"
    );
    assert_eq!(
        reading["data"]["track"]["totalLatencySamples"], total_before,
        "总延迟必须回落到原值 (阴性对照): {reading}"
    );

    // ---- 可回退：两次撤销 ⇒ 逐字节回到两次合并之前的工程 ----
    for _ in 0..2 {
        let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
        assert_eq!(undone["status"], "success", "{undone}");
    }
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "两次撤销必须逐字节复原 (设备随逆操作回来又走掉)"
    );
}

/// **插入设备的槽位越界是带内的 `OUT_OF_RANGE`**（不是夹紧、也不是实现级出口），
/// 且被拒的调用一个字节都不改工程；阴性对照是合法的链尾追加被放行。
#[test]
fn edit_notes_insert_device_refuses_an_out_of_range_slot() {
    let scratch = Scratch::new("device-slot-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let track = project
        .tracks
        .values()
        .find(|track| !track.devices.is_empty())
        .expect("样本里必须有带设备链的音轨");
    let chain_len = track.devices.len();
    let track_text = track.id.to_canonical_string();
    let envelope_clip = project
        .clip_pool
        .values()
        .next()
        .expect("样本里必须有片段池条目")
        .id
        .to_canonical_string();
    let bytes_before = project_bytes(&dispatcher);
    let device = json!({
        "deviceId": "01J8ZQ00000000000000000DEV",
        "name": "Probe",
        "kind": "InternalEffect",
        "bypassed": false,
        "latencySamples": 0,
        "params": [],
    });

    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text,
            "clipId": envelope_clip,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_text,
                "slotIndex": chain_len + 1,
                "device": device,
            }],
        }),
    );
    assert_domain_error(&refused, "OUT_OF_RANGE", "槽位越界必须被拒");
    assert_eq!(
        refused["error"]["data"]["reason"], "deviceSlotOutOfRange",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["len"], chain_len,
        "报文必须报出链长: {refused}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒的调用不得改工程"
    );

    // 阴性对照: 同一份形状, `slotIndex == 链长` (合法边界) ⇒ 建得出提案。
    let accepted = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text,
            "clipId": envelope_clip,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_text,
                "slotIndex": chain_len,
                "device": device,
            }],
        }),
    );
    assert_eq!(accepted["status"], "success", "{accepted}");
}

/// T-FIX-652 ①：**逐条 `ops[].trackId` 齐全时顶层 `trackId` 可省略** ——
/// 多轨 `setParam` 批不带顶层 `trackId` / `clipId` 也必须成功，且各落目标轨。
/// 同时钉住旧调用的逐字节兼容：只有顶层 `trackId`、op 内不给时仍写顶层那条。
#[test]
fn edit_notes_per_op_track_id_batch_without_the_envelope_still_targets_each_track() {
    let scratch = Scratch::new("t652-per-op-no-envelope");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let ids: Vec<yeban_model::EntityId> = project.tracks.keys().copied().collect();
    assert!(ids.len() >= 2, "样本里必须至少两条音轨: {}", ids.len());
    let (a, b) = (ids[0], ids[1]);
    let (volume_before, pan_before) = (
        project.track(&a).expect("音轨").volume_db,
        project.track(&b).expect("音轨").pan,
    );

    // 顶层 `trackId` / `clipId` 都不给：批内每条都自带 `ops[].trackId`。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "includeOps": true,
            "ops": [
                {"kind": "setParam", "trackId": a.to_canonical_string(), "lane": "TrackVolume", "value": -9.5},
                {"kind": "setParam", "trackId": b.to_canonical_string(), "lane": "TrackPan", "value": -0.5}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetParam"]["target"],
        json!({"TrackVolume": {"track_id": a.to_canonical_string()}}),
        "第一条必须落到 a: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetParam"]["target"],
        json!({"TrackPan": {"track_id": b.to_canonical_string()}}),
        "第二条必须落到 b: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetParam"]["old_val"],
        json!(pan_before),
        "撤销载荷必须等于 b 的文档现值: {created}"
    );

    // 旧调用（只有顶层 `trackId`, op 内不给）逐字节兼容。
    let legacy = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": a.to_canonical_string(),
            "includeOps": true,
            "ops": [
                {"kind": "setParam", "lane": "TrackVolume", "value": -3.0}
            ]
        }),
    );
    assert_eq!(legacy["status"], "success", "旧调用必须仍成功: {legacy}");
    assert_eq!(
        legacy["data"]["proposal"]["ops"][0]["op"]["SetParam"]["target"],
        json!({"TrackVolume": {"track_id": a.to_canonical_string()}}),
        "旧调用必须仍写顶层那条轨: {legacy}"
    );
    assert_eq!(
        legacy["data"]["proposal"]["ops"][0]["op"]["SetParam"]["old_val"],
        json!(volume_before),
        "{legacy}"
    );
}

/// T-FIX-652 ②：`insertDevice` **只给顶层 `trackId`、op 内不给**也必须成功，
/// 并且设备真的插到顶层那条轨（不是占位身份、不是别的轨）。
#[test]
fn edit_notes_insert_device_falls_back_to_the_envelope_track_id() {
    let scratch = Scratch::new("t652-device-envelope-fallback");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let track = project
        .tracks
        .values()
        .find(|track| !track.devices.is_empty())
        .expect("样本里必须有带设备链的音轨")
        .id;
    let chain_len = project.tracks[&track].devices.len();
    let device_id = yeban_model::EntityId::from_str("01J8ZQ000000000000000000T6").expect("ULID");

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "includeOps": true,
            "ops": [{
                "kind": "insertDevice",
                // 关键：op 内不给 `trackId` ⇒ 回退顶层。
                "slotIndex": chain_len,
                "device": {
                    "deviceId": device_id.to_canonical_string(),
                    "name": "T652 Probe",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": [],
                },
            }]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["InsertDevice"]["track_id"],
        json!(track.to_canonical_string()),
        "设备必须插到顶层 `trackId` 那条轨: {created}"
    );

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T652 device fallback" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert!(
        project.tracks[&track]
            .devices
            .iter()
            .any(|device| device.id == device_id),
        "合并后设备必须真的在那条轨上"
    );
}

/// T-FIX-652 ③：设备形态**顶层与逐条都缺** `trackId` ⇒ 响亮拒绝，错误点名
/// `ops[i].trackId` 并给可直接修正的 hint（⛔ 不笼统报"缺少 trackId"）。
#[test]
fn edit_notes_device_without_any_track_id_names_the_missing_location() {
    let scratch = Scratch::new("t652-device-no-track");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let bytes_before = project_bytes(&dispatcher);
    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            // 顶层 `trackId` 不给，op 内也不给。
            "ops": [{
                "kind": "insertDevice",
                "device": {
                    "deviceId": "01J8ZQ000000000000000000T6",
                    "name": "No Track",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": [],
                },
            }]
        }),
    );
    assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", "两处都缺必须响亮拒绝");
    assert_eq!(
        refused["error"]["data"]["reason"], "trackIdRequired",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["missing"], "ops[0].trackId",
        "错误必须点名 op 内的位置: {refused}"
    );
    let message = refused["error"]["message"]
        .as_str()
        .or_else(|| refused["error"]["message"].as_str())
        .unwrap_or_default();
    assert!(
        message.contains("ops[0].trackId"),
        "错误文案必须点名 `ops[0].trackId`: {refused}"
    );
    let hint = refused["error"]["data"]["hint"]
        .as_str()
        .unwrap_or_default();
    assert!(
        hint.contains("trackId"),
        "hint 必须给出可直接修正的方向: {refused}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒的调用不得改工程"
    );
}

/// **工具面真的能写自动化泳道自己的属性**：`ops[].kind == "setAutomationLane"` 走完
/// `tools/call` → 提案 → 合并 → 撤销 的整条管线，并且关掉读开关之后**唯一求值入口**
/// 真的返回"无自动化值"。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::SetAutomationLane` /
/// `Op::RemoveAutomationLane`（各带自包含撤销载荷），`AutomationLane::read_enabled`
/// 真的被 `YebanProjectV1::automation_value_at` 遵守，而这两个变体在整个
/// `crates/yeban-mcp` 里**一次都没有被构造过**（量法：对 `crates/yeban-mcp/src`
/// 全目录数 `Op::SetAutomationLane` 的出现次数，改动前是 0 次）。
///
/// 判据的**牙齿**：夹具的泳道是 `readEnabled = true` / `writeMode = Touch` /
/// `domain = Some(...)`，而这里写 `false` —— 两边不相等，因此"把 `old_lane` 写死成
/// 常量"或"把 `new_lane` 写死成默认隐式形状"的注入都会红。撤销判据用**逐字节**
/// 比较（不是逐字段），因为它同时覆盖三个属性。
///
/// 注入（都能让它变红）：删掉 `parse_one` 的 `setAutomationLane` 分支（未知 `kind`）；
/// 把 `old_lane` 从 `track.automation_lanes.get(&target)` 换成 `None`（模型报
/// `OpStateMismatch` ⇒ `CONFLICT`）；把 `remove` 与属性键的互斥检查删掉
/// （`removeTakesNoProperties` 那条不再红）。
#[test]
fn edit_notes_automation_lane_writes_the_read_switch_and_undo_restores_it() {
    let scratch = Scratch::new("automation-lane-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    // 样本里带 TrackVolume 泳道的那条音轨（`filled_project` 刻意给了三个属性）。
    let (track_id, target) = project
        .tracks
        .values()
        .find_map(|track| {
            let target = yeban_model::AutomationTarget::TrackVolume { track_id: track.id };
            track
                .automation_lanes
                .contains_key(&target)
                .then_some((track.id, target))
        })
        .expect("样本里必须有一条 TrackVolume 泳道");
    let lane_before = project
        .track(&track_id)
        .expect("音轨")
        .automation_lanes
        .get(&target)
        .expect("泳道")
        .clone();
    assert!(lane_before.read_enabled, "夹具前提: 读开关先是打开的");
    assert_eq!(
        lane_before.write_mode,
        yeban_model::AutomationWriteMode::Touch,
        "夹具前提: 写模式是 Touch"
    );
    assert!(lane_before.domain.is_some(), "夹具前提: 有显式取值域覆盖");
    // `readEnabled = true` 的泳道在唯一求值入口上**有**值（对照组的基线）。
    assert!(
        project
            .automation_value_at(&target, 0)
            .expect("求值")
            .is_some(),
        "读开的泳道必须在唯一求值入口上有值"
    );
    let track_text = track_id.to_canonical_string();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("样本里必须有 MIDI 片段")
        .id
        .to_canonical_string();

    // 响亮失败三条：下划线写法的属性名 / 未知目标名 / `remove` 与属性同给。
    let underscore = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setAutomationLane",
                        "lane": {"lane": "TrackVolume", "read_enabled": false}}]}),
    );
    assert_domain_error(&underscore, "INVALID_PARAMETER_RANGE", "下划线属性名");
    assert_eq!(
        underscore["error"]["data"]["reason"], "unknownLaneField",
        "{underscore}"
    );
    let alias = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setAutomationLane", "lane": {"lane": "trackVolume"}}]}),
    );
    assert_domain_error(&alias, "INVALID_PARAMETER_RANGE", "目标名别名");
    assert_eq!(
        alias["error"]["data"]["reason"], "unknownLaneTarget",
        "{alias}"
    );
    let both = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip,
               "ops": [{"kind": "setAutomationLane",
                        "lane": {"lane": "TrackVolume", "remove": true, "readEnabled": false}}]}),
    );
    assert_domain_error(&both, "INVALID_PARAMETER_RANGE", "取走与属性同给");
    assert_eq!(
        both["error"]["data"]["reason"], "removeTakesNoProperties",
        "{both}"
    );
    let bytes_before = project_bytes(&dispatcher);

    // 纯泳道写入：目标是 MIDI 片段, 但这条形态一个音符都不读（音轨级）。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_text, "clipId": clip, "includeOps": true,
            "ops": [
                {"kind": "setAutomationLane", "lane": {
                    "lane": "TrackVolume", "readEnabled": false,
                    "writeMode": "Latch", "domain": null
                }}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    // 撤销载荷必须来自**当前文档**, 不是调用方声明。
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetAutomationLane"]["old_lane"]["read_enabled"],
        json!(true),
        "撤销载荷必须等于文档现值: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetAutomationLane"]["old_lane"]["write_mode"],
        json!("Touch"),
        "撤销载荷必须带上文档的写模式: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["title"], "音轨级编辑: 1 步",
        "描述必须如实说这是音轨级编辑 (不冒充音符编辑): {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "关掉读开关" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    let lane_after = project
        .track(&track_id)
        .expect("音轨")
        .automation_lanes
        .get(&target)
        .expect("泳道仍在")
        .clone();
    assert!(!lane_after.read_enabled, "合并后读开关必须真的关掉");
    assert_eq!(
        lane_after.write_mode,
        yeban_model::AutomationWriteMode::Latch,
        "写模式必须真的改成 Latch"
    );
    assert_eq!(lane_after.domain, None, "`domain: null` 必须真的清掉覆盖");
    assert_eq!(
        lane_after.points, lane_before.points,
        "属性写入不许碰采样点"
    );
    // 已实现的能力**真的**变了：唯一求值入口在这一刻返回"无自动化值"。
    assert_eq!(
        project.automation_value_at(&target, 0).expect("求值"),
        None,
        "读关的泳道在唯一求值入口上必须返回「无自动化值」"
    );

    // 可回退：撤销一次 ⇒ 逐字节回到提案之前的工程（三个属性一起回原）。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (泳道属性随 Op::SetAutomationLane 一起可逆)"
    );
    assert!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .automation_value_at(&target, 0)
            .expect("求值")
            .is_some(),
        "撤销后读开关必须真的回到打开"
    );

    // 取走整条泳道也是可达的一步（`Op::RemoveAutomationLane`），撤销后逐字节回原。
    let removed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip, "includeOps": true,
               "ops": [{"kind": "setAutomationLane",
                        "lane": {"lane": "TrackVolume", "remove": true}}]}),
    );
    assert_eq!(removed["status"], "success", "{removed}");
    // 撤销载荷是**整条**泳道（含采样点），不是只记一个身份。
    assert_eq!(
        removed["data"]["proposal"]["ops"][0]["op"]["RemoveAutomationLane"]["previous_lane"]["points"]
            .as_object()
            .map(serde_json::Map::len),
        Some(lane_before.points.len()),
        "取走的撤销载荷必须带全部采样点: {removed}"
    );
    let removed_id = removed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": removed_id, "commitMessage": "取走泳道" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert!(
        !dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .track(&track_id)
            .expect("音轨")
            .automation_lanes
            .contains_key(&target),
        "合并后泳道必须真的不在文档里"
    );
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销取走必须逐字节把整条泳道装回来"
    );
}

/// **工具面真的能取走一个自动化点**：`ops[].kind == "removeAutomationPoint"` 走完
/// `tools/call` → 提案 → 合并 → 撤销 的整条管线，点真的从文档里消失，撤销逐字节复原。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::RemoveAutomationPoint`（自包含撤销载荷），
/// `yeban_edit_automation` 的写侧只能 `Op::SetAutomationPoint`（同一 `(目标, tick)`
/// 是**更新**）、读侧却早就报 `lane.points[].id` ⇒ 工具面"写得出、读得到、**取不走**"
/// （量法：`git grep -c 'RemoveAutomationPoint' HEAD -- crates/yeban-mcp/src`
/// 在改动前命中 **0** 个文件）。
///
/// 判据的**牙齿**：第一步用**另一个工具**（`yeban_edit_automation`，McpEdit 直接编辑）
/// 写一个**显式身份**的点，第二步用本工具按**同一个 tick** 取走它。因此
/// "按 `(目标, tick)` 重新派生一个身份"的实现在这里报 `ENTITY_NOT_FOUND`
/// （文档里的身份是调用方给的，不是派生值），只有**在文档上查找**才能命中。
///
/// 注入（都能让它变红）：删掉 `parse_one` 的 `removeAutomationPoint` 分支（未知 `kind`）；
/// 把 `previous_point` 换成常量（模型报 `OpStateMismatch` ⇒ `CONFLICT`）；
/// 把按 tick 的文档查找换成派生身份（`ENTITY_NOT_FOUND`）；
/// 把 `NoteOp::RemovePoint` 从 `is_note_level` 的对照里去掉（描述变成"音符编辑: 1 步"）。
#[test]
fn edit_notes_remove_automation_point_reaches_the_document_and_undo_restores_it() {
    let scratch = Scratch::new("remove-automation-point-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let (track_id, target) = project
        .tracks
        .values()
        .find_map(|track| {
            let target = yeban_model::AutomationTarget::TrackVolume { track_id: track.id };
            track
                .automation_lanes
                .contains_key(&target)
                .then_some((track.id, target))
        })
        .expect("样本里必须有一条 TrackVolume 泳道");
    let track_text = track_id.to_canonical_string();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("样本里必须有 MIDI 片段")
        .id
        .to_canonical_string();
    let points_before = project
        .track(&track_id)
        .expect("音轨")
        .automation_lanes
        .get(&target)
        .expect("泳道")
        .points
        .len();

    // 第一步：**另一个工具**写一个**显式身份**的点（直接编辑, 立刻提交）。
    let explicit = yeban_mcp::domain::ids::deterministic_id("point:e2e:remove-by-tick");
    let explicit_text = explicit.to_canonical_string();
    let written = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_automation",
        json!({
            "trackId": track_text, "lane": "TrackVolume",
            "point": {"tick": 1920, "value": -18.0, "curve": "SCurve"},
            "pointId": explicit_text,
        }),
    );
    assert_eq!(written["status"], "success", "{written}");
    assert_eq!(written["data"]["written"]["existed"], false, "{written}");
    assert_eq!(
        written["data"]["written"]["pointId"],
        json!(explicit_text),
        "夹具前提: 文档里的身份是调用方给的, 不是派生值: {written}"
    );
    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .track(&track_id)
            .expect("音轨")
            .automation_lanes
            .get(&target)
            .expect("泳道")
            .points
            .len(),
        points_before + 1,
        "写侧必须真的多了一个点"
    );

    // 响亮失败：两个寻址同给 / 都不给 / 顶层写 tick / 载荷里写泳道属性 / 点不存在。
    for (arguments, code, reason) in [
        (
            json!({"trackId": track_text, "clipId": clip,
                   "ops": [{"kind": "removeAutomationPoint",
                            "point": {"lane": "TrackVolume", "tick": 1920,
                                      "pointId": explicit_text}}]}),
            "INVALID_PARAMETER_RANGE",
            "pointAddressIsAmbiguous",
        ),
        (
            json!({"trackId": track_text, "clipId": clip,
                   "ops": [{"kind": "removeAutomationPoint", "point": {"lane": "TrackVolume"}}]}),
            "INVALID_PARAMETER_RANGE",
            "pointAddressRequired",
        ),
        (
            json!({"trackId": track_text, "clipId": clip,
                   "ops": [{"kind": "removeAutomationPoint", "tick": 1920,
                            "point": {"lane": "TrackVolume"}}]}),
            "INVALID_PARAMETER_RANGE",
            "unknownPointRemovalField",
        ),
        (
            json!({"trackId": track_text, "clipId": clip,
                   "ops": [{"kind": "removeAutomationPoint",
                            "point": {"lane": "TrackVolume", "tick": 1920,
                                      "readEnabled": false}}]}),
            "INVALID_PARAMETER_RANGE",
            "lanePropertiesNotApplicableToPointRemoval",
        ),
        (
            json!({"trackId": track_text, "clipId": clip,
                   "ops": [{"kind": "removeAutomationPoint",
                            "point": {"lane": "TrackVolume",
                                      "pointId": yeban_mcp::domain::ids::deterministic_id("ghost-point")
                                          .to_canonical_string()}}]}),
            "ENTITY_NOT_FOUND",
            "automationPointNotFound",
        ),
    ] {
        let response = call(&mut dispatcher, &auth, "yeban_edit_notes", arguments);
        assert_domain_error(&response, code, reason);
        assert_eq!(response["error"]["data"]["reason"], reason, "{response}");
    }
    let bytes_before = project_bytes(&dispatcher);

    // 第二步：按**同一个 tick** 取走那个点（提案一位都不改工程）。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip, "includeOps": true,
               "ops": [{"kind": "removeAutomationPoint",
                        "point": {"lane": "TrackVolume", "tick": 1920}}]}),
    );
    assert_eq!(created["status"], "success", "{created}");
    let op = &created["data"]["proposal"]["ops"][0]["op"]["RemoveAutomationPoint"];
    assert_eq!(
        op["point_id"],
        json!(explicit_text),
        "按 tick 必须命中文档里那个点 (显式身份): {created}"
    );
    assert_eq!(op["previous_point"]["tick"], json!(1920), "{created}");
    assert_eq!(op["previous_point"]["value"], json!(-18.0), "{created}");
    assert_eq!(
        created["data"]["proposal"]["title"], "音轨级编辑: 1 步",
        "描述必须如实说这是音轨级编辑 (不冒充音符编辑): {created}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "取走一个自动化点" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    let lane_after = project
        .track(&track_id)
        .expect("音轨")
        .automation_lanes
        .get(&target)
        .expect("泳道仍在")
        .clone();
    assert_eq!(
        lane_after.points.len(),
        points_before,
        "被取走的点必须真的不在文档里"
    );
    assert!(
        !lane_after.points.contains_key(&explicit),
        "被取走的点身份必须不在文档里"
    );
    assert_ne!(
        project.automation_value_at(&target, 1920).expect("求值"),
        Some(-18.0),
        "取走之后那一 tick 的值必须不再来自被取走的点"
    );
    let bytes_after_first_merge = project_bytes(&dispatcher);

    // 撤销：逐字节回到取走之前。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (点随 Op::RemoveAutomationPoint 一起可逆)"
    );

    // 寻址的第二条路：显式 `pointId`（`yeban_edit_automation` 读侧报的就是它）。
    let by_id = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": clip, "includeOps": true,
               "ops": [{"kind": "removeAutomationPoint",
                        "point": {"lane": "TrackVolume", "pointId": explicit_text}}]}),
    );
    assert_eq!(by_id["status"], "success", "{by_id}");
    assert_eq!(
        by_id["data"]["proposal"]["ops"][0]["op"]["RemoveAutomationPoint"]["point_id"],
        json!(explicit_text),
        "{by_id}"
    );
    let by_id_proposal = by_id["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": by_id_proposal, "commitMessage": "按身份取走" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_first_merge,
        "两条寻址路径必须把工程带到**同一个**状态"
    );
}

/// **连击与微时序在工具面上可达，且被母带渲染器真的消费**：
/// `yeban_edit_notes` 的 `add.note.ratchet` / `add.note.microTimingTicks` 进工程
/// （合并后逐字段可读），渲染响应的 `data.ratchet` 与逐源 `notesRatcheted` 反映它，
/// 撤销逐字节复原。
///
/// 改动之前 `parse_note` 根本不读这两个字段（**静默丢弃**），而渲染器**已经**按模型
/// 语义展开连击 ⇒ 已实现的能力在 17 个工具的面上不可达。这条判据从工具调用一路走到
/// 磁盘上的 WAV，因此注入"删掉这两个字段的解析"会当场变红。
///
/// 同一判据里还有两条**响亮失败**（与顶层实参同一条纪律：拼错的参数不许静默忽略）：
/// `ratchet: 4.5` 是形状错 ⇒ `INVALID_PARAMETER_RANGE`；`note.slyde` 是未知键 ⇒
/// `INVALID_PARAMETER_RANGE`，`data` 带 `supportedNoteFields`。
#[test]
fn edit_notes_ratchet_and_micro_timing_reach_the_rendered_master() {
    let scratch = Scratch::new("expressive-e2e");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("expressive.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Expressive",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");

    // 必须挑**真的被摆放**的 MIDI 片段: 只进池子不摆放的片段渲染器不会遍历。
    let (track, clip) = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        project
            .tracks
            .values()
            .find_map(|track| {
                track.clips.values().find_map(|placement| {
                    let entry = project.clip_pool.get(&placement.clip_id)?;
                    entry.content.notes().is_some().then(|| {
                        (
                            track.id.to_canonical_string(),
                            entry.id.to_canonical_string(),
                        )
                    })
                })
            })
            .expect("默认种子必须有一条被摆放的 MIDI 片段")
    };

    // ---- ① 形状错与未知键都必须**响亮**失败 ----
    let half = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip,
            "ops": [{"kind": "add", "note": {
                "startTick": 0, "pitch": 60, "durationTicks": 240, "ratchet": 4.5
            }}]
        }),
    );
    assert_domain_error(&half, "INVALID_PARAMETER_RANGE", "ratchet 必须是整数");

    let typo = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip,
            "ops": [{"kind": "add", "note": {
                "startTick": 0, "pitch": 60, "durationTicks": 240, "slyde": 1
            }}]
        }),
    );
    assert_domain_error(&typo, "INVALID_PARAMETER_RANGE", "未知键不得静默丢弃");
    assert_eq!(typo["error"]["data"]["field"], "slyde", "{typo}");
    let supported = typo["error"]["data"]["supportedNoteFields"]
        .as_array()
        .expect("supportedNoteFields 必须是数组");
    for expected in [
        "id",
        "startTick",
        "pitch",
        "durationTicks",
        "velocity",
        "probability",
        "ratchet",
        "microTimingTicks",
    ] {
        assert!(
            supported.iter().any(|value| value == expected),
            "支持集合必须含 {expected}: {typo}"
        );
    }
    // 越界（1..=16 / -240..=240）也是 `OUT_OF_RANGE`，不是静默夹紧。
    for (field, bad) in [
        ("ratchet", json!(0)),
        ("ratchet", json!(17)),
        ("microTimingTicks", json!(241)),
    ] {
        let out = call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track, "clipId": clip,
                "ops": [{"kind": "add", "note": {
                    "startTick": 0, "pitch": 60, "durationTicks": 240, field: bad
                }}]
            }),
        );
        assert_domain_error(&out, "OUT_OF_RANGE", field);
        assert_eq!(out["error"]["data"]["field"], field, "{out}");
    }

    // ---- ② 合法值 ⇒ 提案真的带着它们，且不动工程字节 ----
    let bytes_before = project_bytes(&dispatcher);
    let note_id = yeban_mcp::domain::ids::deterministic_id("note:ratchet:e2e");
    let note_id = note_id.to_canonical_string();
    let edited = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip, "includeOps": true,
            "ops": [{"kind": "add", "note": {
                "id": note_id, "startTick": 0, "pitch": 96,
                "durationTicks": 240, "ratchet": 4, "microTimingTicks": -12
            }}]
        }),
    );
    assert_eq!(edited["status"], "success", "{edited}");
    let payload = &edited["data"]["proposal"]["ops"][0]["op"]["AddNote"]["note"];
    assert_eq!(payload["ratchet"], 4, "提案 op 载荷必须带着连击: {edited}");
    // 工具面的实参名是 camelCase（`microTimingTicks`），落进工程的是模型自己的
    // 持久化键（`micro_timing_ticks`）—— 两处名字不同是**同一份字段**，不是两份。
    assert_eq!(payload["micro_timing_ticks"], -12, "{edited}");
    assert_eq!(project_bytes(&dispatcher), bytes_before, "提案不得改工程");

    // ---- ③ 合并 ⇒ 工程里逐字段可读 ----
    let proposal_id = edited["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "连击 + 微时序" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let persisted = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values())
        .find(|note| note.id.to_canonical_string() == note_id)
        .expect("新音符必须在池里的那个片段里");
    assert_eq!(persisted.ratchet, Some(4), "合并后工程里必须带着连击");
    assert_eq!(
        persisted.micro_timing_ticks,
        Some(-12),
        "合并后工程里必须带着微时序"
    );

    // ---- ④ 母带渲染器**真的**消费它们 ----
    let rendered = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    assert!(
        rendered["data"]["ratchet"]["notesExpanded"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "至少一个音符必须被登记为连击: {rendered}"
    );
    assert!(
        rendered["data"]["ratchet"]["pulses"].as_u64().unwrap_or(0) >= 4,
        "连击脉冲数必须真的展开: {rendered}"
    );
    let ratcheted: u64 = rendered["data"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .map(|source| source["notesRatcheted"].as_u64().unwrap_or(0))
        .sum();
    assert!(ratcheted >= 1, "逐源读数必须反映连击: {rendered}");
    let wav = scratch.join("expressive.master.wav");
    assert!(wav.exists(), "母带必须落在磁盘上: {}", wav.display());
    assert_eq!(
        file_sha256(&wav),
        rendered["data"]["sha256"].as_str().expect("sha256"),
        "磁盘字节的摘要必须等于响应里的读数"
    );

    // ---- ⑤ 可回退：撤销一次 ⇒ 逐字节回到提案之前的工程 ----
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "撤销必须逐字节复原 (连击与微时序随 AddNote 一起可逆)"
    );
}

/// 合并上一步拿到的提案（提案类工具的下一步永远是这一步；判据里出现多次，抽成一行）。
///
/// # Panics
///
/// 提案响应不含 `proposalId`，或合并失败。
fn merge(dispatcher: &mut Dispatcher, auth: &str, proposal: &Value, message: &str) {
    let proposal_id = proposal["data"]["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("提案必须有 proposalId: {proposal}"))
        .to_owned();
    let merged = call(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": message }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
}

/// **needs-6 的关闭判据**（`docs/ledger/mcp-tools-expansion-notes.md` §6）：
/// "没有『放置/引用片段』的工具" —— `Op::AddClipPlacement` 在 MCP 侧只有三个写者
/// （`yeban_open_project` 的 `seed`、`yeban_propose_section` **自建**的声部、
/// `yeban_import_audio` 的**音频**片段），而**已经在 `clip_pool` 里**的片段
/// （尤其 `create: true` 刚建出来的 MIDI 材料）**没有任何工具**能摆到音轨上。
/// 渲染器只遍历 `track.clips` ⇒ 那些材料一帧都不出声。
///
/// 这条判据从工具调用一路走到**磁盘上的 WAV**，因此"摆放真的改变了母带"是实测的，
/// 不是声明的：
///
/// 1. **阴性对照**（这条判据的承重结构）：先把材料建进池子、**不摆放**，
///    此时母带字节必须与建材料**之前**逐字节相同（`sha256` 相等、帧数相等）——
///    这一条钉住"池子里的片段不出声"这个前提本身；
/// 2. 再用 `placement` 把它摆到时间轴上 ⇒ 母带 `sha256` 必须**变**且帧数**变长**；
/// 3. 摆放逐字段可读（`startTick`/`durationTicks`/`muted`/身份）；
/// 4. 撤销逐字节复原。
///
/// 另有三条**响亮失败**（同一判据内，全部要求工程字节不变）：`placement` 与
/// `create: true` 同给 / `placement` 里的未知键 / 同一摆放身份重复提交。
#[test]
fn needs_6_placement_puts_pool_material_on_the_timeline_and_the_master_hears_it() {
    let scratch = Scratch::new("needs-6-placement");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("placement.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Placement",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");

    // 种子里**已经摆好**的 MIDI 片段所在的那条音轨（渲染器只看得到被摆放的东西）。
    let track = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        project
            .tracks
            .values()
            .find_map(|track| {
                track
                    .clips
                    .values()
                    .any(|placement| {
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .is_some_and(|entry| entry.content.notes().is_some())
                    })
                    .then(|| track.id.to_canonical_string())
            })
            .expect("默认种子必须有一条被摆放的 MIDI 片段")
    };

    // ---- ① 阴性对照: 材料在池子里但没摆放 ⇒ 母带一位都不变 ----
    let rendered_before = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(rendered_before["status"], "success", "{rendered_before}");
    let sha_before = rendered_before["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let frames_before = rendered_before["data"]["frames"].as_u64().expect("frames");
    // 逐源**排程到的音符数**（判据用它证明新片的音符真的进了排程，而不只是"文件变长了"）。
    let scheduled_notes = |rendered: &Value| -> u64 {
        rendered["data"]["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .map(|source| source["notes"].as_u64().unwrap_or(0))
            .sum()
    };
    let notes_before = scheduled_notes(&rendered_before);

    let pool_clip =
        yeban_mcp::domain::ids::deterministic_id("clip:needs-6:pool-only").to_canonical_string();
    let material = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "clipName": "PoolOnly", "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 100, "durationTicks": 480}}],
        }),
    );
    assert_eq!(material["status"], "success", "{material}");
    merge(&mut dispatcher, &auth, &material, "池子材料");

    {
        let project = dispatcher.domain().active_project().expect("工程");
        assert!(
            project
                .clip_pool
                .keys()
                .any(|id| id.to_canonical_string() == pool_clip),
            "材料必须真的进了池子"
        );
        assert!(
            !project.tracks.is_empty(),
            "工程必须至少有一条音轨（否则下面那条恒真）"
        );
        assert!(
            project.tracks.values().all(|track| track
                .clips
                .values()
                .all(|placement| placement.clip_id.to_canonical_string() != pool_clip)),
            "`create: true` **不摆放** —— 这正是 needs-6 描述的状态"
        );
    }
    let rendered_pool_only = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(
        rendered_pool_only["data"]["sha256"].as_str(),
        Some(sha_before.as_str()),
        "阴性对照: 池子里的片段没被摆放 ⇒ 母带字节必须逐字节不变: {rendered_pool_only}"
    );
    assert_eq!(
        rendered_pool_only["data"]["frames"].as_u64(),
        Some(frames_before),
        "阴性对照: 没摆放的片段不得改变母带长度"
    );
    let bytes_before_placement = project_bytes(&dispatcher);

    // ---- ② `ops: []` 单独给（没有 placement）仍然响亮失败: 空数组守卫没被放松 ----
    let empty_ops = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({ "trackId": track, "clipId": pool_clip, "ops": [] }),
    );
    assert_domain_error(
        &empty_ops,
        "INVALID_PARAMETER_RANGE",
        "空 ops 不是一次编辑请求",
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_placement,
        "失败不得改工程"
    );

    // ---- ③ 摆放: 空 `ops` + `placement` 合法, 且编译成**一条** AddClipPlacement ----
    let placed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"startTick": 7680, "muted": false},
            "includeOps": true,
        }),
    );
    assert_eq!(placed["status"], "success", "{placed}");
    assert_eq!(
        placed["data"]["willCreate"]["opKinds"],
        json!(["AddClipPlacement"]),
        "摆放必须编译成一条 AddClipPlacement: {placed}"
    );
    let placement_payload = &placed["data"]["proposal"]["ops"][0]["op"]["AddClipPlacement"];
    assert_eq!(
        placement_payload["placement"]["clip_id"], pool_clip,
        "摆放必须指向池子里那条材料: {placed}"
    );
    assert_eq!(
        placement_payload["placement"]["start_tick"], 7680,
        "{placed}"
    );
    assert_eq!(
        placement_payload["placement"]["duration_ticks"], 480,
        "时值缺省 = 片段内容长度 (最后一个音符的结束 tick): {placed}"
    );
    assert_eq!(placement_payload["placement"]["muted"], false, "{placed}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_placement,
        "提案不得改工程字节"
    );
    let placement_id = placed["data"]["willCreate"]["placements"][0]["id"]
        .as_str()
        .expect("placement id")
        .to_owned();
    merge(&mut dispatcher, &auth, &placed, "摆放池子材料");

    // ---- ④ 摆放逐字段可读 ----
    {
        let project = dispatcher.domain().active_project().expect("工程");
        let track_entry = project
            .tracks
            .values()
            .find(|entry| entry.id.to_canonical_string() == track)
            .expect("目标音轨");
        let placement = track_entry
            .clips
            .values()
            .find(|placement| placement.id.to_canonical_string() == placement_id)
            .expect("时间轴上必须有这条摆放");
        assert_eq!(placement.start_tick, 7680);
        assert_eq!(placement.duration_ticks, 480);
        assert!(!placement.muted);
        assert_eq!(placement.clip_id.to_canonical_string(), pool_clip);
    }

    // ---- ⑤ 母带**真的**听得见它: 字节变、帧数变长 ----
    let rendered_placed = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(rendered_placed["status"], "success", "{rendered_placed}");
    assert_ne!(
        rendered_placed["data"]["sha256"].as_str(),
        Some(sha_before.as_str()),
        "摆放之后母带必须变 (阴性对照已经证明不摆放时它不变): {rendered_placed}"
    );
    let frames_placed = rendered_placed["data"]["frames"].as_u64().expect("frames");
    assert!(
        frames_placed > frames_before,
        "摆在 7680 tick 之后母带必须更长: {frames_placed} vs {frames_before}"
    );
    // 长度变长**还不够**：一条"只把时间轴拉长、但不排程新片音符"的注入也会让字节变、
    // 让帧数变长。因此再钉一条**排程读数**：逐源音符数恰好 +1（新片只有 1 个音符），
    // 且最长源的 `endTick` 恰好是摆放的末端 7680 + 480。
    assert_eq!(
        scheduled_notes(&rendered_placed),
        notes_before + 1,
        "新片的音符必须真的进排程: {rendered_placed}"
    );
    let max_end_tick = rendered_placed["data"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .map(|source| source["endTick"].as_u64().unwrap_or(0))
        .max()
        .expect("至少一个源");
    assert_eq!(
        max_end_tick, 8160,
        "时间轴末端必须落在摆放末端 (7680 + 480): {rendered_placed}"
    );
    let wav = scratch.join("placement.master.wav");
    assert_eq!(
        file_sha256(&wav),
        rendered_placed["data"]["sha256"].as_str().expect("sha256"),
        "磁盘字节的摘要必须等于响应里的读数"
    );

    // ---- ⑥ 三条响亮失败 (全部要求工程字节不变) ----
    let bytes_after_placement = project_bytes(&dispatcher);
    // (a) 同一摆放身份重复提交 ⇒ CONFLICT (幂等重放请走 idempotencyKey)。
    let dup = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"startTick": 7680},
        }),
    );
    assert_domain_error(&dup, "CONFLICT", "同一条摆放不重复提交");
    assert_eq!(
        dup["error"]["data"]["reason"], "placementAlreadyExists",
        "{dup}"
    );
    // (b) `create: true` + `placement.kind: "move"` ⇒ INVALID_PARAMETER_RANGE。
    //     `ADR-0018`: create 与 placement **可以**同给（成功路径见
    //     `edit_notes_create_and_place_in_one_proposal_is_atomic_and_undoable`），
    //     但新片段还没有可平移 / 取走的摆放 ⇒ `kind` 只能是 `add`。
    let fresh = yeban_mcp::domain::ids::deterministic_id("clip:needs-6:create-and-place")
        .to_canonical_string();
    let both = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": fresh, "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}],
            "placement": {"kind": "move", "startTick": 0},
        }),
    );
    assert_domain_error(&both, "INVALID_PARAMETER_RANGE", "新建时找不到可平移的摆放");
    assert_eq!(
        both["error"]["data"]["reason"], "createPlacementKindMustBeAdd",
        "{both}"
    );
    // (c) `placement` 里的未知键 ⇒ INVALID_PARAMETER_RANGE + 支持集合 (不静默丢弃)。
    let typo = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"startTick": 0, "repeatCount": 4},
        }),
    );
    assert_domain_error(&typo, "INVALID_PARAMETER_RANGE", "未知摆放键不得静默丢弃");
    assert_eq!(
        typo["error"]["data"]["reason"], "unknownPlacementField",
        "{typo}"
    );
    assert_eq!(typo["error"]["data"]["field"], "repeatCount", "{typo}");
    let supported = typo["error"]["data"]["supportedPlacementFields"]
        .as_array()
        .expect("supportedPlacementFields 必须是数组");
    for expected in [
        "startTick",
        "durationTicks",
        "placementId",
        "muted",
        "loopEnabled",
        "loopStartTick",
        "loopEndTick",
    ] {
        assert!(
            supported.iter().any(|value| value == expected),
            "支持集合必须含 {expected}: {typo}"
        );
    }
    // (d) 零时值 ⇒ 响亮拒绝 (不是静默夹紧到 1)。
    let zero = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"startTick": 0, "durationTicks": 0},
        }),
    );
    assert_domain_error(&zero, "INVALID_PARAMETER_RANGE", "零时值的摆放必须被拒");
    assert_eq!(
        zero["error"]["data"]["field"], "placement.durationTicks",
        "{zero}"
    );
    // (e) 两个端点必须真的存在。
    let ghost = yeban_mcp::domain::ids::deterministic_id("ghost").to_canonical_string();
    let ghost_clip = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({ "trackId": track, "clipId": ghost, "ops": [], "placement": {"startTick": 0} }),
    );
    assert_domain_error(&ghost_clip, "CLIP_NOT_FOUND", "幽灵片段必须响亮失败");
    let ghost_track = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({ "trackId": ghost, "clipId": pool_clip, "ops": [], "placement": {"startTick": 0} }),
    );
    assert_domain_error(&ghost_track, "TRACK_NOT_FOUND", "幽灵音轨必须响亮失败");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_placement,
        "五条失败都不得改动工程字节"
    );

    // ---- ⑦ 可回退: 撤销一次 ⇒ 逐字节回到摆放之前的工程 ----
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_placement,
        "撤销必须逐字节复原 (摆放随 AddClipPlacement 一起可逆)"
    );
    let rendered_after_undo = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48_000 }),
    );
    assert_eq!(
        rendered_after_undo["data"]["sha256"].as_str(),
        Some(sha_before.as_str()),
        "撤销之后母带必须回到摆放之前的字节: {rendered_after_undo}"
    );
}

/// **`ADR-0018`（WALL ① 关闭判据）**：`create: true` 与 `placement` 同给时，
/// 一次提案**原子**生成 `Op::AddClip` + `Op::AddClipPlacement`。
///
/// 判据覆盖三件事：
/// 1. 编译出的 op 顺序是 `AddClip` → `AddClipPlacement`，且
///    `placement.durationTicks` 缺省由新片段的全部音符推导（最后结束 tick = 1440）；
/// 2. 合并后材料与摆放**同时**生效（池里有 2 个音符、时间轴上有 1 条新摆放）；
/// 3. 一次 `yeban_undo` 把两者一起摘掉，工程逐字节回到提案之前。
///
/// 末尾再钉一次**向后兼容**：只给 `create: true`、不给 `placement` 时，
/// 提案仍然只有一条 `AddClip`（`ADR-0018` D2 的逐字节契约）。
#[test]
fn edit_notes_create_and_place_in_one_proposal_is_atomic_and_undoable() {
    let scratch = Scratch::new("create-and-place");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("create-and-place.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "CreateAndPlace",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");

    let track = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        project
            .tracks
            .values()
            .find(|track| !track.clips.is_empty())
            .map(|track| track.id.to_canonical_string())
            .expect("默认种子必须有一条带摆放的音轨")
    };
    let (clips_before, pool_before) = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        let clips = project
            .tracks
            .values()
            .find(|candidate| candidate.id.to_canonical_string() == track)
            .map_or(0, |candidate| candidate.clips.len());
        (clips, project.clip_pool.len())
    };
    let bytes_before = project_bytes(&dispatcher);
    let clip_id =
        yeban_mcp::domain::ids::deterministic_id("clip:adr-0018:atomic").to_canonical_string();

    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip_id, "clipName": "Atomic", "create": true,
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
                {"kind": "add", "note": {"startTick": 480, "pitch": 67, "durationTicks": 960}},
            ],
            "placement": {"startTick": 1920},
            "includeOps": true,
        }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    assert_eq!(
        proposed["data"]["willCreate"]["opKinds"],
        json!(["AddClip", "AddClipPlacement"]),
        "建材料与摆放必须落在同一次提案: {proposed}"
    );
    let ops = op_bodies(&proposed["data"]["proposal"]);
    assert_eq!(ops.len(), 2, "一次提案恰好两条 op: {proposed}");
    assert_eq!(
        ops[0]["AddClip"]["clip"]["id"].as_str(),
        Some(clip_id.as_str()),
        "第一条必须是 AddClip: {proposed}"
    );
    let placement_payload = &ops[1]["AddClipPlacement"];
    assert_eq!(
        placement_payload["placement"]["clip_id"], clip_id,
        "{proposed}"
    );
    assert_eq!(
        placement_payload["placement"]["start_tick"], 1920,
        "{proposed}"
    );
    assert_eq!(
        placement_payload["placement"]["duration_ticks"], 1440,
        "缺省时值 = 新片最后一个音符的结束 tick (480 + 960): {proposed}"
    );
    let placement_id = proposed["data"]["willCreate"]["placements"][0]["id"]
        .as_str()
        .expect("placement id")
        .to_owned();
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "提案不得改工程字节"
    );

    merge(&mut dispatcher, &auth, &proposed, "新建并摆放");

    {
        let project = dispatcher.domain().active_project().expect("工程");
        let entry = project
            .clip_pool
            .iter()
            .find(|(id, _)| id.to_canonical_string() == clip_id)
            .map(|(_, entry)| entry)
            .expect("合并后材料必须在池子里");
        assert_eq!(
            entry.content.notes().map(std::collections::BTreeMap::len),
            Some(2),
            "新片段必须带两个音符"
        );
        let track_entry = project
            .tracks
            .values()
            .find(|candidate| candidate.id.to_canonical_string() == track)
            .expect("目标音轨");
        assert_eq!(
            track_entry.clips.len(),
            clips_before + 1,
            "时间轴上必须多出一条摆放"
        );
        let placement = track_entry
            .clips
            .values()
            .find(|placement| placement.id.to_canonical_string() == placement_id)
            .expect("摆放必须真的落在时间轴上");
        assert_eq!(placement.clip_id.to_canonical_string(), clip_id);
        assert_eq!(placement.start_tick, 1920);
        assert_eq!(placement.duration_ticks, 1440);
        assert_eq!(project.clip_pool.len(), pool_before + 1);
    }

    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "一次撤销必须逐字节复原 (逆序摘除摆放与材料)"
    );
    {
        let project = dispatcher.domain().active_project().expect("工程");
        assert!(
            project
                .clip_pool
                .keys()
                .all(|id| id.to_canonical_string() != clip_id),
            "撤销后材料必须离开池子"
        );
        assert!(
            !project.tracks.is_empty(),
            "工程必须至少有一条音轨（否则下面那条恒真）"
        );
        assert!(
            project.tracks.values().all(|track| track
                .clips
                .values()
                .all(|placement| placement.clip_id.to_canonical_string() != clip_id)),
            "撤销后摆放必须离开时间轴"
        );
    }

    // ---- 向后兼容（ADR-0018 D2）: 只 create、不给 placement ⇒ 仍只有一条 AddClip ----
    let pool_only_id =
        yeban_mcp::domain::ids::deterministic_id("clip:adr-0018:pool-only").to_canonical_string();
    let material_only = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_only_id, "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 72, "durationTicks": 480}}],
        }),
    );
    assert_eq!(material_only["status"], "success", "{material_only}");
    assert_eq!(
        material_only["data"]["willCreate"]["opKinds"],
        json!(["AddClip"]),
        "不给 placement 时行为与旧实现一致: {material_only}"
    );
}

/// **T-FIX-863：裸音符调用必须得到指向包装形态的错误**。
///
/// `create:true` 的描述称 `ops` 只允许 `add`，诱使调用方直接传裸音符对象；
/// 旧错误只说"缺少 kind"、不指向包装要求，调用方无从修正（ISS-MWYA0NYK-1F0D50：
/// 上报人首跑浪费 5 次 create + 25 次级联 `CLIP_NOT_FOUND`）。
/// 本判据：`create:true` + 裸音符 ⇒ `INVALID_PARAMETER_RANGE`，reason
/// `bareNoteNeedsAddWrapper`，文案指名 `{"kind":"add","note":{...}}` 包装形态，
/// 且被拒调用不改动工程；同形状的包装形态照常成功。
#[test]
fn edit_notes_bare_note_in_create_names_the_add_wrapper() {
    let scratch = Scratch::new("bare-note-create");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("bare-note-create.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "BareNote",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let track = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        project
            .tracks
            .values()
            .find(|track| !track.clips.is_empty())
            .map(|track| track.id.to_canonical_string())
            .expect("默认种子必须有一条带摆放的音轨")
    };
    let bytes_before = project_bytes(&dispatcher);
    let clip_id =
        yeban_mcp::domain::ids::deterministic_id("clip:fix-863:bare-note").to_canonical_string();

    // 裸音符：只有音符字段、没有 kind。
    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip_id, "create": true,
            "ops": [{"startTick": 0, "pitch": 60, "durationTicks": 480}],
        }),
    );
    assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", "裸音符必须被拒");
    assert_eq!(
        refused["error"]["data"]["reason"], "bareNoteNeedsAddWrapper",
        "{refused}"
    );
    let message = refused["error"]["message"]
        .as_str()
        .expect("错误必须带 message");
    assert!(
        message.contains("{\"kind\":\"add\"") && message.contains("\"note\""),
        "错误必须指名包装形态: {message}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒调用不得改动工程"
    );

    // 同形状的包装形态照常成功（对照：失败的是"裸"，不是"这个音符"）。
    let proposed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": clip_id, "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}],
        }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
}

/// **摆放编辑的关闭判据**：`placement.kind` 让一条**已经在时间轴上**的摆放可以被
/// **平移**与**取走**（`Op::MoveClipPlacement` / `Op::RemoveClipPlacement`）。
///
/// 在 `ff23302`（`add` 形态）之后，工具面能**加**一条摆放，却**没有**任何工具能挪它
/// 或取走它 —— 那两个 `Op` 在模型层早已实现（各自带自包含撤销载荷），渲染器也
/// **真的**按 `track.clips` 出片，因此"挪不动 / 取不走"是一条可听的能力缺口：
/// 摆错位置只剩"整次调用撤销"，而撤到那一步之前的编辑会一起丢。
///
/// 判据从工具调用一路走到**磁盘上的 WAV**，因此"取走真的让它不出声"是实测的：
///
/// 1. `add` 摆到 tick 7680 ⇒ 母带 `sha256` 变、帧数变长（阴性对照由 needs-6 那条
///    判据承担；这一条自己再证一次"变了"）；
/// 2. `move` 到 tick 15360 ⇒ 编译成**一条** `MoveClipPlacement`，其 `old_start_tick`
///    必须是**文档**里的 7680（不是调用方声明的），`new_start_tick` 是 15360；
///    合并后母带 `sha256` 再变、**帧数严格变长**；
/// 3. `remove` ⇒ 编译成**一条** `RemoveClipPlacement`，其 `previous_placement`
///    逐字段等于文档里那一条；合并后母带 `sha256` 与帧数**逐字节回到 `add` 之前**
///    （阴性对照的镜像：池子里的材料还在，但时间轴上没有了 ⇒ 一帧都不出声）；
/// 4. 两次编辑各自**逐字节可回退**（撤销一次 ⇒ 回到施加前）；
/// 5. 五条响亮失败（未知形态 / 幽灵摆放 / 片段不一致 / 本形态不适用的键 /
///    零位移），全部要求工程字节不变。
#[test]
fn placement_edits_move_and_remove_a_placement_and_the_master_follows() {
    let scratch = Scratch::new("placement-edit");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("placement-edit.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "PlacementEdit",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");

    // 种子里**已经摆好** MIDI 片段的那条音轨（渲染器只看得到被摆放的东西）。
    let track = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        project
            .tracks
            .values()
            .find_map(|track| {
                track
                    .clips
                    .values()
                    .any(|placement| {
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .is_some_and(|entry| entry.content.notes().is_some())
                    })
                    .then(|| track.id.to_canonical_string())
            })
            .expect("默认种子必须有一条被摆放的 MIDI 片段")
    };

    let render = |dispatcher: &mut Dispatcher| -> Value {
        let rendered = call(
            dispatcher,
            &auth,
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48_000 }),
        );
        assert_eq!(rendered["status"], "success", "{rendered}");
        rendered
    };

    // ---- ⓪ 基线：还没有这条材料时的母带（下面 `remove` 之后必须逐字节回到它）----
    let baseline = render(&mut dispatcher);
    let sha_baseline = baseline["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let frames_baseline = baseline["data"]["frames"].as_u64().expect("frames");

    // ---- ① 建材料（进池子）再 `add` 摆到 7680 ----
    let pool_clip = yeban_mcp::domain::ids::deterministic_id("clip:placement-edit:pool-only")
        .to_canonical_string();
    let material = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "clipName": "EditMe", "create": true,
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 100, "durationTicks": 480}}],
        }),
    );
    assert_eq!(material["status"], "success", "{material}");
    merge(&mut dispatcher, &auth, &material, "池子材料");

    let placed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"startTick": 7680},
            "includeOps": true,
        }),
    );
    assert_eq!(placed["status"], "success", "{placed}");
    assert_eq!(
        placed["data"]["willCreate"]["opKinds"],
        json!(["AddClipPlacement"]),
        "{placed}"
    );
    let placement_id = placed["data"]["willCreate"]["placements"][0]["id"]
        .as_str()
        .expect("placement id")
        .to_owned();
    merge(&mut dispatcher, &auth, &placed, "摆放材料");

    let after_add = render(&mut dispatcher);
    let sha_after_add = after_add["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let frames_after_add = after_add["data"]["frames"].as_u64().expect("frames");
    assert_ne!(
        sha_after_add, sha_baseline,
        "摆了东西母带必须变: {after_add}"
    );
    assert!(
        frames_after_add > frames_baseline,
        "摆在 7680 tick 之后母带必须更长: {frames_after_add} vs {frames_baseline}"
    );
    let bytes_after_add = project_bytes(&dispatcher);

    // ---- ② `move`: 7680 → 15360, 旧起点必须取自**文档** ----
    let moved = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"kind": "move", "placementId": placement_id, "startTick": 15360},
            "includeOps": true,
        }),
    );
    assert_eq!(moved["status"], "success", "{moved}");
    assert_eq!(
        moved["data"]["willCreate"]["opKinds"],
        json!(["MoveClipPlacement"]),
        "`move` 必须编译成一条 MoveClipPlacement: {moved}"
    );
    let move_payload = &moved["data"]["proposal"]["ops"][0]["op"]["MoveClipPlacement"];
    assert_eq!(
        move_payload["old_start_tick"], 7680,
        "旧起点必须取自文档, 不是调用方声明的: {moved}"
    );
    assert_eq!(move_payload["new_start_tick"], 15360, "{moved}");
    assert_eq!(move_payload["placement_id"], placement_id, "{moved}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_add,
        "提案不得改工程字节"
    );
    merge(&mut dispatcher, &auth, &moved, "平移摆放");

    // ③ 逐字段可读：真的挪了, 且**没有**多出一条摆放。
    {
        let project = dispatcher.domain().active_project().expect("工程");
        let track_entry = project
            .tracks
            .values()
            .find(|entry| entry.id.to_canonical_string() == track)
            .expect("目标音轨");
        let mine: Vec<_> = track_entry
            .clips
            .values()
            .filter(|placement| placement.id.to_canonical_string() == placement_id)
            .collect();
        assert_eq!(mine.len(), 1, "平移不得新增第二条摆放: {mine:?}");
        assert_eq!(mine[0].start_tick, 15360);
        assert_eq!(mine[0].clip_id.to_canonical_string(), pool_clip);
        assert_eq!(
            track_entry
                .clips
                .values()
                .filter(|placement| placement.clip_id.to_canonical_string() == pool_clip)
                .count(),
            1,
            "同一条材料在这条音轨上只该有一条摆放"
        );
    }
    let after_move = render(&mut dispatcher);
    let sha_after_move = after_move["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let frames_after_move = after_move["data"]["frames"].as_u64().expect("frames");
    assert_ne!(
        sha_after_move, sha_after_add,
        "平移之后母带必须再变 (起点的变化真的进了排程): {after_move}"
    );
    assert!(
        frames_after_move > frames_after_add,
        "挪到 15360 tick 之后母带必须更长: {frames_after_move} vs {frames_after_add}"
    );
    let bytes_after_move = project_bytes(&dispatcher);

    // ---- ④ `remove`: 取走之后母带必须逐字节回到 `add` 之前 ----
    let removed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"kind": "remove", "placementId": placement_id},
            "includeOps": true,
        }),
    );
    assert_eq!(removed["status"], "success", "{removed}");
    assert_eq!(
        removed["data"]["willCreate"]["opKinds"],
        json!(["RemoveClipPlacement"]),
        "`remove` 必须编译成一条 RemoveClipPlacement: {removed}"
    );
    let remove_payload = &removed["data"]["proposal"]["ops"][0]["op"]["RemoveClipPlacement"];
    assert_eq!(
        remove_payload["previous_placement"]["start_tick"], 15360,
        "撤销载荷必须是文档里那一条摆放 (平移之后的起点): {removed}"
    );
    assert_eq!(
        remove_payload["previous_placement"]["clip_id"], pool_clip,
        "{removed}"
    );
    merge(&mut dispatcher, &auth, &removed, "取走摆放");
    {
        let project = dispatcher.domain().active_project().expect("工程");
        assert!(
            !project.tracks.is_empty(),
            "工程必须至少有一条音轨（否则下面那条恒真）"
        );
        assert!(
            project.tracks.values().all(|track| track
                .clips
                .values()
                .all(|placement| placement.clip_id.to_canonical_string() != pool_clip)),
            "取走之后这条材料不得再出现在任何音轨的时间轴上"
        );
        assert!(
            project
                .clip_pool
                .keys()
                .any(|id| id.to_canonical_string() == pool_clip),
            "`remove` **只**取走摆放, 池子里的材料不动"
        );
    }
    let after_remove = render(&mut dispatcher);
    assert_eq!(
        after_remove["data"]["sha256"].as_str(),
        Some(sha_baseline.as_str()),
        "取走摆放之后母带必须逐字节回到 `add` 之前: {after_remove}"
    );
    assert_eq!(
        after_remove["data"]["frames"].as_u64(),
        Some(frames_baseline),
        "取走摆放之后母带长度必须回到 `add` 之前"
    );

    // ---- ⑤ 两条编辑各自逐字节可回退 ----
    let undo_remove = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undo_remove["status"], "success", "{undo_remove}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_move,
        "撤销 `remove` 必须逐字节回到平移之后"
    );
    let undo_move = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undo_move["status"], "success", "{undo_move}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_add,
        "撤销 `move` 必须逐字节回到 `add` 之后"
    );
    // 再回到"什么都还没摆"的状态：撤销 `add`。
    let undo_add = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undo_add["status"], "success", "{undo_add}");
    let back_to_onset = render(&mut dispatcher);
    assert_eq!(
        back_to_onset["data"]["sha256"].as_str(),
        Some(sha_baseline.as_str()),
        "三次撤销之后母带必须回到基线字节: {back_to_onset}"
    );

    // ---- ⑥ 五条响亮失败 (全部要求工程字节不变) ----
    // 先重新摆一条，好让 (c)/(d)/(e) 有一个真实存在的摆放可以指名。
    let re_placed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"startTick": 0},
            "includeOps": true,
        }),
    );
    assert_eq!(re_placed["status"], "success", "{re_placed}");
    let re_placement_id = re_placed["data"]["willCreate"]["placements"][0]["id"]
        .as_str()
        .expect("placement id")
        .to_owned();
    merge(&mut dispatcher, &auth, &re_placed, "重新摆放");
    let bytes_before_failures = project_bytes(&dispatcher);
    // (a) 未知形态 ⇒ INVALID_PARAMETER_RANGE + 支持集合 (不静默按 add 处理)。
    let bad_kind = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"kind": "shift", "placementId": re_placement_id, "startTick": 0},
        }),
    );
    assert_domain_error(
        &bad_kind,
        "INVALID_PARAMETER_RANGE",
        "未知摆放形态不得静默按 add 处理",
    );
    assert_eq!(
        bad_kind["error"]["data"]["reason"], "unknownPlacementKind",
        "{bad_kind}"
    );
    // (b) 已经 `remove` 过的那条摆放 ⇒ ENTITY_NOT_FOUND (不是静默新建一条)。
    let ghost = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"kind": "remove", "placementId": placement_id},
        }),
    );
    assert_domain_error(&ghost, "ENTITY_NOT_FOUND", "幽灵摆放必须响亮失败");
    assert_eq!(
        ghost["error"]["data"]["reason"], "placementNotFound",
        "{ghost}"
    );
    // (c) `clipId` 与文档里那条摆放引用的片段不一致 ⇒ 不静默改用文档那一条。
    let other_clip = {
        let project = dispatcher.domain().active_project().expect("工程");
        project
            .clip_pool
            .keys()
            .map(EntityId::to_canonical_string)
            .find(|id| *id != pool_clip)
            .expect("样本里必须还有第二条片段池条目")
    };
    let mismatch = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": other_clip, "ops": [],
            "placement": {"kind": "remove", "placementId": re_placement_id},
        }),
    );
    assert_domain_error(
        &mismatch,
        "INVALID_PARAMETER_RANGE",
        "片段不一致必须响亮失败",
    );
    assert_eq!(
        mismatch["error"]["data"]["reason"], "placementClipMismatch",
        "{mismatch}"
    );
    // (d) 本形态不适用但别处合法的键 ⇒ `placementFieldNotApplicable` (不静默丢弃)。
    let inapplicable = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"kind": "remove", "placementId": re_placement_id, "durationTicks": 480},
        }),
    );
    assert_domain_error(
        &inapplicable,
        "INVALID_PARAMETER_RANGE",
        "本形态不适用的键必须被拒",
    );
    assert_eq!(
        inapplicable["error"]["data"]["reason"], "placementFieldNotApplicable",
        "{inapplicable}"
    );
    // (e) 零位移 ⇒ CONFLICT (没有可提交的改动, 不制造一条空提案)。
    let zero_move = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track, "clipId": pool_clip, "ops": [],
            "placement": {"kind": "move", "placementId": re_placement_id, "startTick": 0},
        }),
    );
    assert_domain_error(&zero_move, "CONFLICT", "零位移必须响亮失败");
    assert_eq!(
        zero_move["error"]["data"]["reason"], "placementAlreadyAtStartTick",
        "{zero_move}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_failures,
        "五条失败都不得改动工程字节"
    );
}

/// **片段池取走的关闭判据**：`ops[].kind == "removeClip"` 走完
/// `tools/call` → 提案 → 合并 → 撤销 的整条管线，池子里的条目真的消失，撤销逐字节复原。
///
/// 这条判据对着一处**实测缺口**：模型有 `Op::RemoveClip`（自包含撤销载荷），
/// `yeban_edit_notes` 的 `create: true` 能把 MIDI 材料**放进**池子、`placement` 能把
/// 已有材料摆上时间轴 / 把摆放取走，而池子里的条目**没有任何工具**能取走
/// （量法：改前 `git grep -c 'RemoveClip {' HEAD -- crates/yeban-mcp/src` 命中 **0** 个文件）。
/// `yeban_query_project` 的实体索引却在报每一条 `{"kind":"clip","id":…}` ⇒
/// 工具面"看得到、建得出、**取不走**"；`yeban_undo` 补不上它（撤销是栈顶回退，
/// 不能只取走一条旧材料而保住之后的编辑）。
///
/// 判据的**牙齿**：目标片段由**顶层 `clipId`** 给出（本形态自带空载荷），因此
/// "取走的身份"改成派生值 / 别的条目在这里会红 —— 提案里的 `clip_id` 与
/// `previous_clip` 都钉在字面值上，标题也必须如实说这是"取走片段池条目"。
///
/// 注入（都能让它变红）：删掉 `parse_one` 的 `removeClip` 分支（未知 `kind`）；
/// 把 `previous_clip` 换成常量（模型报 `OpStateMismatch` ⇒ `CONFLICT`）；
/// 去掉 `reject_remove_clip_fields`（嵌套 `clipId` 那条被静默接受）；
/// 去掉 `removeClipTakesNoOtherOps` / `removeClipIsNotPlacement` 两条排他检查
/// （那两条必须被拒的调用被接受）；把描述分支去掉（标题变成"音轨级编辑: 1 步"）。
#[test]
fn pool_entry_removal_reaches_the_document_and_undo_restores_it() {
    let scratch = Scratch::new("remove-clip-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let track = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("样本里必须有 MIDI 音轨");
    let track_text = track.id.to_canonical_string();
    let placed_midi = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("样本里必须有 MIDI 片段")
        .id;
    let placed_midi_text = placed_midi.to_canonical_string();
    // 阴性对照用：那条片段**还被摆放引用**（模型 `ClipInUse` 的前置条件不成立）。
    let (placed_track, placed_placement) = project
        .tracks
        .values()
        .find_map(|track| {
            track
                .clips
                .values()
                .find(|placement| placement.clip_id == placed_midi)
                .map(|placement| (track.id, placement.id))
        })
        .expect("样本里的 MIDI 片段必须被摆放引用");
    let pool_before = project.clip_pool.len();

    // 一条**没有任何摆放引用**的新材料（`Op::RemoveClip` 的前置条件成立）。
    let new_clip = yeban_mcp::domain::ids::deterministic_id("clip:e2e:remove-clip");
    let new_clip_text = new_clip.to_canonical_string();

    // 第一步：用本工具的 `create: true` 建材料（`Op::AddClip`）⇒ 读侧必须看得到它。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": new_clip_text, "create": true,
               "clipName": "待取走",
               "ops": [{"kind": "add",
                        "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}]}),
    );
    assert_eq!(created["status"], "success", "{created}");
    merge(&mut dispatcher, &auth, &created, "建材料");
    let queried = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "limit": 100 }),
    );
    let entity_ids: Vec<&str> = queried["data"]["entities"]
        .as_array()
        .expect("实体索引")
        .iter()
        .filter_map(|record| record["id"].as_str())
        .collect();
    assert!(
        entity_ids.contains(&new_clip_text.as_str()),
        "读侧必须报出刚建的池条目身份: {queried}"
    );
    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .clip_pool
            .len(),
        pool_before + 1,
        "夹具前提: 池子里真的多了一条"
    );
    let bytes_before_failures = project_bytes(&dispatcher);

    // 第二步：五条响亮失败（工程字节必须一位不变）。
    // (a) 与 `ops` 里的其它形态同给 ⇒ 不能既编辑一条片段又把它取走。
    let mixed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": new_clip_text,
               "ops": [{"kind": "removeClip"}, {"kind": "setTrackMute", "value": true}]}),
    );
    assert_domain_error(&mixed, "INVALID_PARAMETER_RANGE", "池级形态必须单独出现");
    assert_eq!(
        mixed["error"]["data"]["reason"], "removeClipTakesNoOtherOps",
        "{mixed}"
    );
    // (b) 与 `placement` 同给 ⇒ 取走池里的材料与动时间轴上的摆放是两件事。
    let with_placement = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": placed_track.to_canonical_string(), "clipId": placed_midi_text,
               "ops": [{"kind": "removeClip"}],
               "placement": {"kind": "remove",
                             "placementId": placed_placement.to_canonical_string()}}),
    );
    assert_domain_error(
        &with_placement,
        "INVALID_PARAMETER_RANGE",
        "池级形态与摆放互斥",
    );
    assert_eq!(
        with_placement["error"]["data"]["reason"], "removeClipIsNotPlacement",
        "{with_placement}"
    );
    // (c) 操作对象里的嵌套 `clipId`（"看起来对"的错法）⇒ 响亮拒绝, 不静默丢弃。
    let nested = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": new_clip_text,
               "ops": [{"kind": "removeClip", "clipId": placed_midi_text}]}),
    );
    assert_domain_error(&nested, "INVALID_PARAMETER_RANGE", "嵌套 clipId 必须被拒");
    assert_eq!(
        nested["error"]["data"]["reason"], "unknownRemoveClipField",
        "{nested}"
    );
    // (d) 池里没有这个身份 ⇒ `CLIP_NOT_FOUND`（不静默成功）。
    let ghost = yeban_mcp::domain::ids::deterministic_id("ghost-pool-entry");
    let missing = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": ghost.to_canonical_string(),
               "ops": [{"kind": "removeClip"}]}),
    );
    assert_domain_error(&missing, "CLIP_NOT_FOUND", "幽灵池条目必须响亮失败");
    // (e) 还有**任何**摆放引用它 ⇒ 模型自己的 `ClipInUse` ⇒ `CONFLICT`。
    let in_use = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": placed_midi_text,
               "ops": [{"kind": "removeClip"}]}),
    );
    assert_domain_error(&in_use, "CONFLICT", "被摆放引用的池条目不得被取走");
    assert!(
        in_use["error"]["data"]["model"]
            .as_str()
            .is_some_and(|model| model.contains("ClipInUse")),
        "必须是模型自己的 ClipInUse: {in_use}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_failures,
        "五条失败都不得改动工程字节"
    );

    // 第三步：真的取走那条没被引用的材料（提案一位都不改工程）。
    let removal = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": track_text, "clipId": new_clip_text, "includeOps": true,
               "ops": [{"kind": "removeClip"}]}),
    );
    assert_eq!(removal["status"], "success", "{removal}");
    assert_eq!(
        removal["data"]["proposal"]["title"],
        json!(format!("取走片段池条目: {new_clip_text}")),
        "描述必须如实说这是池级取走 (不冒充音符 / 音轨级编辑): {removal}"
    );
    let op = &removal["data"]["proposal"]["ops"][0]["op"]["RemoveClip"];
    assert_eq!(op["clip_id"], json!(new_clip_text), "{removal}");
    assert_eq!(
        op["previous_clip"]["name"],
        json!("待取走"),
        "撤销载荷必须是文档现值: {removal}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_failures,
        "提案不得改工程"
    );

    merge(&mut dispatcher, &auth, &removal, "取走池条目");
    let project = dispatcher.domain().active_project().expect("工程");
    assert!(
        !project.clip_pool.contains_key(&new_clip),
        "被取走的池条目必须真的不在文档里"
    );
    assert_eq!(
        project.clip_pool.len(),
        pool_before,
        "池子必须回到建材料之前的条数 (没有顺手取走别的)"
    );
    let queried = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "limit": 100 }),
    );
    let entity_ids: Vec<&str> = queried["data"]["entities"]
        .as_array()
        .expect("实体索引")
        .iter()
        .filter_map(|record| record["id"].as_str())
        .collect();
    assert!(
        !entity_ids.contains(&new_clip_text.as_str()),
        "读侧不得再报出被取走的身份: {queried}"
    );

    // 第四步：撤销 ⇒ 逐字节回到取走之前（池条目随 `Op::RemoveClip` 一起可逆）。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before_failures,
        "撤销必须逐字节复原 (池条目与它的名字一起回来)"
    );
    assert!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .clip_pool
            .contains_key(&new_clip),
        "撤销之后材料必须真的在池子里"
    );
}

/// T-FIX-1151：`removeClip` 是池级删除，删掉原轨后不要求顶层 `trackId`；
/// 混合批次里真正读轨的形态仍必须 `trackIdRequired` 并点名 kind。
#[test]
fn pool_remove_clip_does_not_require_envelope_track_after_track_gone() {
    let scratch = Scratch::new("remove-clip-no-track");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);
    let project = dispatcher.domain().active_project().expect("工程");
    let target = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("样本里必须有 MIDI 音轨")
        .id;
    let target_text = target.to_canonical_string();
    let new_clip = yeban_mcp::domain::ids::deterministic_id("clip:e2e:remove-clip-no-track");
    let new_clip_text = new_clip.to_canonical_string();

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": target_text, "clipId": new_clip_text, "create": true,
               "clipName": "无轨待取走",
               "ops": [{"kind": "add",
                        "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}]}),
    );
    assert_eq!(created["status"], "success", "{created}");
    merge(&mut dispatcher, &auth, &created, "建材料");

    let removed_track = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": target_text,
               "ops": [{"kind": "removeTrack", "trackId": target_text}]}),
    );
    assert_eq!(removed_track["status"], "success", "{removed_track}");
    merge(&mut dispatcher, &auth, &removed_track, "删原轨");
    let project = dispatcher.domain().active_project().expect("工程");
    assert!(!project.tracks.contains_key(&target), "原轨必须真的没了");
    assert!(
        project.clip_pool.contains_key(&new_clip),
        "删轨后池条目仍在（这正是调用方没有轨可借的场景）"
    );

    let removal = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"clipId": new_clip_text, "includeOps": true,
               "ops": [{"kind": "removeClip"}]}),
    );
    assert_eq!(
        removal["status"], "success",
        "池级取走不得要求顶层 trackId: {removal}"
    );
    merge(&mut dispatcher, &auth, &removal, "无轨取走");
    assert!(
        !dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .clip_pool
            .contains_key(&new_clip),
        "池条目必须真的被取走"
    );

    // 混合批次含读轨形态：缺顶层 trackId 仍必须结构化报错，并点名读轨 kind。
    // `removeClip` 只能单独出现，这里用两条都读顶层轨的形态构成批次。
    let mixed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"ops": [{"kind": "setTrackMute", "value": true},
                       {"kind": "setTrackSolo", "value": false}]}),
    );
    assert_domain_error(&mixed, "INVALID_PARAMETER_RANGE", "混合批次缺轨");
    assert_eq!(
        mixed["error"]["data"]["reason"], "trackIdRequired",
        "{mixed}"
    );
    let kinds = mixed["error"]["data"]["requiredByKinds"]
        .as_array()
        .expect("requiredByKinds");
    assert!(
        kinds.iter().any(|kind| kind == "setTrackMute")
            && kinds.iter().any(|kind| kind == "setTrackSolo"),
        "必须点名两条读轨 kind: {mixed}"
    );
}

/// 池级形态**不要求片段是 MIDI**：`yeban_import_audio` 放进池子的**音频**条目
/// 在它的摆放被取走之后同样取得走 —— 那是工具面上**唯一**的池回收通路
/// （此前音频条目永远留在池子里）。负向的一半在同一判据里：摆放还在时模型报 `ClipInUse`。
///
/// 注入（都能让它变红）：把 `RemoveClip` 从 `is_note_level` 的对照里去掉 ⇒ 音频条目
/// 在编译期撞上"必须是 MIDI 片段"的断言（`CLIP_NOT_FOUND`），第一步红；
/// 把"先取走摆放"那一步跳过 ⇒ 第二步红（`CONFLICT`）。
#[test]
fn pool_entry_removal_also_covers_a_non_midi_entry_once_unplaced() {
    let scratch = Scratch::new("remove-audio-clip-e2e");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let audio_clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_none())
        .expect("样本里必须有非 MIDI 片段")
        .id;
    let audio_text = audio_clip.to_canonical_string();
    let (owner, placement_id) = project
        .tracks
        .values()
        .find_map(|track| {
            track
                .clips
                .values()
                .find(|placement| placement.clip_id == audio_clip)
                .map(|placement| (track.id, placement.id))
        })
        .expect("样本里的音频片段必须被摆放引用");
    let owner_text = owner.to_canonical_string();
    let pool_before = project.clip_pool.len();
    let bytes_before = project_bytes(&dispatcher);

    // 摆放还在 ⇒ 池条目取不走（模型前置条件, 本层不复制一份）。
    let in_use = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": owner_text, "clipId": audio_text,
               "ops": [{"kind": "removeClip"}]}),
    );
    assert_domain_error(&in_use, "CONFLICT", "被摆放引用的音频池条目不得被取走");

    // 先取走摆放（`Op::RemoveClipPlacement`）。
    let unplaced = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": owner_text, "clipId": audio_text, "ops": [],
               "placement": {"kind": "remove",
                             "placementId": placement_id.to_canonical_string()}}),
    );
    assert_eq!(unplaced["status"], "success", "{unplaced}");
    merge(&mut dispatcher, &auth, &unplaced, "取走摆放");
    assert!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .track(&owner)
            .expect("音轨")
            .clips
            .is_empty(),
        "摆放必须真的不在了"
    );
    let bytes_unplaced = project_bytes(&dispatcher);
    assert_ne!(bytes_unplaced, bytes_before, "取走摆放必须真的改了工程");

    // 现在同一条池条目取得走（它一个音符都不读 ⇒ 不要求 MIDI）。
    let removal = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({"trackId": owner_text, "clipId": audio_text, "includeOps": true,
               "ops": [{"kind": "removeClip"}]}),
    );
    assert_eq!(removal["status"], "success", "{removal}");
    assert_eq!(
        removal["data"]["proposal"]["ops"][0]["op"]["RemoveClip"]["previous_clip"]["name"],
        json!("Kick"),
        "撤销载荷必须是文档里那条音频条目: {removal}"
    );
    assert_eq!(project_bytes(&dispatcher), bytes_unplaced, "提案不得改工程");
    merge(&mut dispatcher, &auth, &removal, "取走音频池条目");
    let project = dispatcher.domain().active_project().expect("工程");
    assert!(
        !project.clip_pool.contains_key(&audio_clip),
        "音频池条目必须真的不在文档里"
    );
    assert_eq!(project.clip_pool.len(), pool_before - 1);

    // 两次撤销 ⇒ 逐字节回到最初（先回材料, 再回摆放）。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_unplaced,
        "第一次撤销恢复材料"
    );
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "第二次撤销连摆放一起逐字节复原"
    );
}

/// **`yeban_close_project` 的缺省行为是"先保存"**（`saveFirst` 缺省 `true`）。
///
/// 为什么需要它：`saveFirst` 的缺省值是**唯一**决定"关闭时会不会把未落盘的改动丢掉"的那一位，
/// 而第四批注入把 `arg_bool(call, "saveFirst", true)` 改成 `false` 时**全量测试全绿**
/// —— 既有用例要么显式给 `true`、要么显式给 `false`，**没有一条不给**。
///
/// 单位 = 一次 `tools/call` 的响应 + 磁盘上那份工程的字节。判据**不依赖墙钟**。
///
/// 注入（实测红）：把缺省值 `true` 改成 `false` ⇒ 第 1 段 `saved` 与磁盘内容两条断言红。
#[test]
fn closing_without_the_flag_saves_first_by_default() {
    let scratch = Scratch::new("close-default-saves");
    let (mut first, auth) = dispatcher();
    let (path, _opened) = open(&scratch, &mut first, &auth);

    // 造一次**真的改动**：改宏旋钮（会展开级联自动化点）并合并。
    let track = macro_track(&first);
    let proposal = propose_macro(&mut first, &auth, &track, 0.875);
    let merged = call(
        &mut first,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "改动" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let in_memory = project_bytes(&first);

    // 不带任何实参关闭 ⇒ 必须**先保存**。
    let closed = call(&mut first, &auth, "yeban_close_project", json!({}));
    assert_eq!(closed["status"], "success", "{closed}");
    assert_eq!(
        closed["data"]["saved"], true,
        "**不给 `saveFirst`** 时必须先保存（缺省 true）: {closed}"
    );
    let from_disk = yeban_mcp::domain::store::load_project(&path).expect("读回磁盘上的工程");
    // 口径与 [`project_bytes`] 逐字一致（`to_string_pretty` + 末尾换行）。
    let mut disk = serde_json::to_string_pretty(&from_disk.project).expect("JSON");
    disk.push('\n');
    assert_eq!(
        yeban_model::AssetHash::of_bytes(disk.as_bytes()).as_str(),
        yeban_model::AssetHash::of_bytes(in_memory.as_bytes()).as_str(),
        "磁盘上的工程必须包含那次改动"
    );

    // 阴性对照：显式 `saveFirst: false` ⇒ `saved == false`，磁盘**不含**第二次改动。
    let (mut second, auth_second) = dispatcher();
    let reopened = call(
        &mut second,
        &auth_second,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(reopened["status"], "success", "{reopened}");
    let track = macro_track(&second);
    let discarded_proposal = propose_macro(&mut second, &auth_second, &track, 0.125);
    let _ = call(
        &mut second,
        &auth_second,
        "yeban_merge_proposal",
        json!({ "proposalId": discarded_proposal, "commitMessage": "第二次改动" }),
    );
    let discarded = project_bytes(&second);
    let closed = call(
        &mut second,
        &auth_second,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["data"]["saved"], false, "{closed}");
    let from_disk = yeban_mcp::domain::store::load_project(&path).expect("读回");
    let mut disk = serde_json::to_string_pretty(&from_disk.project).expect("JSON");
    disk.push('\n');
    assert_ne!(
        yeban_model::AssetHash::of_bytes(disk.as_bytes()).as_str(),
        yeban_model::AssetHash::of_bytes(discarded.as_bytes()).as_str(),
        "`saveFirst: false` 不得把第二次改动写盘"
    );
}

/// **缺省值语义的黄金表**（`saveFirst` 那一课的其余实例，方向 6）。
///
/// 为什么需要它：第四批发现"关掉工程时缺省会不会丢改动"这一位**从未进判据**；
/// 同一形状的风险在工具面上有多处 —— 每个可选实参的缺省都决定"不给它时会发生什么"，
/// 而**既有用例普遍显式给值**，于是缺省本身没人管。本判据逐个**不给**它们并断言行为。
///
/// 单位 = 一次 `tools/call` 的响应 ＋ 文件系统。判据**不依赖墙钟**。
///
/// 注入（实测红）：把任一缺省翻过来（`readOnly`→true、`create`→true、`limit`→1）
/// ⇒ 对应的那一行红。
#[test]
fn every_documented_tool_default_is_the_value_the_tool_uses() {
    use yeban_mcp::domain::notes::DEFAULT_NEW_CLIP_NAME;
    use yeban_mcp::domain::view::DEFAULT_LIMIT;

    let scratch = Scratch::new("defaults");
    let (mut first, auth) = dispatcher();

    // ① `readOnly` 缺省 = false：拿到的是**排他**锁，且响应如实上报。
    //    ⭐ R148/R154：这一行**声称**测缺省 ⇒ 它**不得**自己把 `readOnly`/`create` 传进去。
    let (path, _bytes) = scratch.write_project("demo.yeban");
    let arguments = json!({ "path": path.display().to_string() });
    assert_eq!(
        arguments.as_object().expect("对象").len(),
        1,
        "只设必要输入（`path`）—— 多设一个键就会遮蔽缺省：{arguments}"
    );
    let opened = call(&mut first, &auth, "yeban_open_project", arguments);
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(
        opened["data"]["readOnly"], false,
        "`readOnly` 缺省必须 false"
    );
    assert_eq!(
        opened["data"]["lockMode"], "ExclusiveWrite",
        "缺省必须是写锁（不是共享读锁）: {opened}"
    );

    // ② `create` 缺省 = false：不存在的路径 ⇒ `FILE_NOT_FOUND`，**绝不静默新建**。
    let (mut second, auth_second) = dispatcher();
    let missing = scratch.join("absent.yeban");
    let refused = call(
        &mut second,
        &auth_second,
        "yeban_open_project",
        json!({ "path": missing.display().to_string() }),
    );
    assert_eq!(refused["status"], "error", "{refused}");
    assert_eq!(refused["error"]["code"], "FILE_NOT_FOUND", "{refused}");
    assert!(!missing.exists(), "`create` 缺省不得静默新建工程文件");

    // ③ `limit`/`offset` 缺省 = `DEFAULT_LIMIT`(=100) / 0，且**没有**被夹紧。
    // ⭐ R148/R154：`limit`/`offset` 的缺省行同理 —— 一个键都不设。
    let query_arguments = json!({});
    assert!(
        query_arguments.as_object().expect("对象").is_empty(),
        "只设必要输入（`yeban_query_project` 没有必填实参）"
    );
    let query = call(&mut first, &auth, "yeban_query_project", query_arguments);
    assert_eq!(query["status"], "success", "{query}");
    assert_eq!(query["data"]["page"]["limit"], DEFAULT_LIMIT);
    assert_eq!(query["data"]["page"]["offset"], 0);
    assert_eq!(query["data"]["page"]["limitClamped"], false);
    assert_eq!(DEFAULT_LIMIT, 100, "缺省页大小是已发布的字面量");

    // ④ `open(create:true)` 模板的缺省：`trackCount` = 1（非 Master 口径，1 条 MIDI）、
    //    种子音符 4 个、模板片段名是 **`"Motif"`**。
    let (mut third, auth_third) = dispatcher();
    let fresh = scratch.join("fresh.yeban");
    let created = call(
        &mut third,
        &auth_third,
        "yeban_open_project",
        json!({ "path": fresh.display().to_string(), "create": true }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["project"]["noteCount"].as_u64(),
        Some(yeban_mcp::domain::project_create::DEFAULT_SEED_NOTES.len() as u64),
        "种子音符数必须等于登记表长度（⛔ 不靠名字推）: {created}"
    );
    // T-FIX-1425：create 响应 trackCount 只数非 Master 轨，缺省 = 1 条 MIDI 轨。
    assert_eq!(
        created["data"]["project"]["trackCount"], 1,
        "缺省 = 1 条 MIDI 轨（主总线不计）: {created}"
    );
    let pool = call(
        &mut third,
        &auth_third,
        "yeban_query_project",
        json!({ "fields": ["clip_pool"] }),
    );
    let created_names: Vec<&str> = pool["data"]["project"]["clip_pool"]
        .as_object()
        .expect("clip_pool")
        .values()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert!(
        created_names.contains(&"Motif"),
        "`create:true` 模板的片段名必须是 `Motif`: {created_names:?}"
    );
    // ⚠ **两个缺省片段名不是同一个字面量**（⛔ 不靠名字推，R78①）：
    //   模板 = `"Motif"`，而 `yeban_edit_notes(create:true)` 的缺省 = `DEFAULT_NEW_CLIP_NAME`。
    assert_ne!(
        "Motif", DEFAULT_NEW_CLIP_NAME,
        "模板片段名与 edit_notes 的缺省片段名是两个字面量（混用会让判据指错东西）"
    );

    // ⑤ `yeban_edit_notes(create:true)` 的 `clipName` 缺省 = `DEFAULT_NEW_CLIP_NAME`（`"Clip"`）。
    let (track, _clip) = {
        let project = third.domain().active_project().expect("工程").clone();
        let track = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .expect("非主总线音轨")
            .id
            .to_canonical_string();
        (track, ())
    };
    let draft = call(
        &mut third,
        &auth_third,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            // `clipId` 是本工具签名的**必填**实参（`create:true` 时它是"将要新建的"身份）。
            "clipId": yeban_model::EntityId::new().to_canonical_string(),
            "create": true,
            "ops": [{"kind": "add",
                     "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}],
        }),
    );
    assert_eq!(draft["status"], "success", "{draft}");
    // 两方向：**合并前**池里没有 `DEFAULT_NEW_CLIP_NAME`（模板给的是 `Motif`），
    // **合并后**它出现了 ⇒ 这个名字只能来自 `clipName` 的缺省。
    assert!(
        !created_names.contains(&DEFAULT_NEW_CLIP_NAME),
        "合并前池里不得已有 `{DEFAULT_NEW_CLIP_NAME}`（否则下面那条断言是空的）: {created_names:?}"
    );
    let proposal_id = draft["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id");
    let merged = call(
        &mut third,
        &auth_third,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "缺省片段名" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let pool = call(
        &mut third,
        &auth_third,
        "yeban_query_project",
        json!({ "fields": ["clip_pool"] }),
    );
    let final_names: Vec<&str> = pool["data"]["project"]["clip_pool"]
        .as_object()
        .expect("clip_pool")
        .values()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert!(
        final_names.contains(&DEFAULT_NEW_CLIP_NAME),
        "缺省片段名必须是 `{DEFAULT_NEW_CLIP_NAME}`: {final_names:?}"
    );
}

/// **D46 已收口：`idempotencyKey` 的边界 = "空串视为未提供" ＋ `maxLength = 256`。**
///
/// ## 收口读数（谁定的、定在哪）
///
/// * 契约 `schemas/mcp-tools.schema.json`（**集成者按 ADR-0001 D46 改**，提交 `7cc80cd2`）
///   的公共 `arguments.properties.idempotencyKey` 与 7 个扩展工具实参定义共 **8 处**
///   写着 `"maxLength": 256`。
/// * ⚠ **第五批的实测教训（R142"静默永不生效"）**：只改 schema **不会**改变行为 ——
///   本判据曾钉住"64 KiB 键被接受"，schema 改完之后它**照样绿**。
///   因此收口必须**实现侧**也执行：`ParamSpec` 增加 `min_len`/`max_len`，
///   `validate_arguments` 真的判、`input_schema()` 如实广播（本 crate 内改动）。
///
/// ## 单位与量
///
/// `maxLength` 按 **Unicode 码点**计数（JSON Schema 语义）。超界在**契约层**
/// （`ToolSpec::validate_arguments`）被拦成 JSON-RPC `-32602` —— 与"类型错/拼错键"同一条出口，
/// 不进领域、不落幂等表。
///
/// 注入（实测红，R142 的**配对已知红**）：把 `COMMON_PARAMS` 里那条
/// `max_len: Some(256)` 去掉 ⇒ 第 3/4 段红（257 个字符又被接受）。
#[test]
fn the_idempotency_key_boundary_is_emptiness_and_256_codepoints() {
    let scratch = Scratch::new("idem-boundary");
    let (mut first, auth) = dispatcher();
    open(&scratch, &mut first, &auth);
    let track = macro_track(&first);

    // ① 空串 = **未提供**：两次都真的施加（没有 `replayed` 信封）。
    let blank = json!({"trackId": track, "macroIndex": 0, "value": 0.11,
                       "idempotencyKey": ""});
    let before = first.domain().proposal_count();
    let a = call(&mut first, &auth, "yeban_set_macro", blank.clone());
    assert_eq!(a["status"], "success", "{a}");
    assert!(a.get("replayed").is_none(), "空串不得进幂等表");
    let b = call(&mut first, &auth, "yeban_set_macro", blank.clone());
    assert!(
        b.get("replayed").is_none(),
        "空串第二次仍必须真的施加（契约: 空串按未提供处理）: {b}"
    );
    assert_eq!(
        first.domain().proposal_count(),
        before + 2,
        "两次空串调用必须各建一条提案"
    );

    // ② 非空（≤ 256 码点）= 重放。
    let keyed = json!({"trackId": track, "macroIndex": 0, "value": 0.22,
                       "idempotencyKey": "k-boundary"});
    let c = call(&mut first, &auth, "yeban_set_macro", keyed.clone());
    assert!(c.get("replayed").is_none(), "{c}");
    let d = call(&mut first, &auth, "yeban_set_macro", keyed);
    assert_eq!(d["replayed"], true, "非空键必须重放: {d}");

    // ③ near-miss（R142）：**恰好 256 个码点**必须**被接受**（闸门含端点）。
    let exactly = "k".repeat(256);
    let (status, outcome) = call_raw(
        &mut first,
        &auth,
        "yeban_set_macro",
        json!({"trackId": track, "macroIndex": 0, "value": 0.33,
               "idempotencyKey": exactly}),
    );
    assert_eq!(status, 200, "恰好 256 码点必须被接受: {outcome:?}");
    assert!(outcome.is_ok(), "{outcome:?}");

    // ④ **257 个码点 ⇒ 参数校验失败**（JSON-RPC `-32602`，不进领域、不落幂等表）。
    let over = "k".repeat(257);
    let cached_before = first.domain().proposal_count();
    let (status, outcome) = call_raw(
        &mut first,
        &auth,
        "yeban_set_macro",
        json!({"trackId": track, "macroIndex": 0, "value": 0.44,
               "idempotencyKey": over}),
    );
    assert_eq!(status, 400, "超界幂等键必须被拒: {outcome:?}");
    let error = outcome.expect_err("必须是 JSON-RPC 层错误");
    assert_eq!(error.code, -32602, "必须走既有的参数码: {error:?}");
    assert!(
        error.message.contains("idempotencyKey") || format!("{error:?}").contains("idempotencyKey"),
        "错误必须点名参数: {error:?}"
    );
    assert_eq!(
        first.domain().proposal_count(),
        cached_before,
        "被拒的调用不得进领域（也就不会落幂等表）"
    );

    // ⑤ 多字节字符按**码点**计（⛔ 不是字节）：256 个汉字必须被接受。
    let wide = "汉".repeat(256);
    assert_eq!(wide.len(), 256 * 3, "夹具前提：每个汉字 3 字节");
    let (status, outcome) = call_raw(
        &mut first,
        &auth,
        "yeban_set_macro",
        json!({"trackId": track, "macroIndex": 0, "value": 0.55,
               "idempotencyKey": wide}),
    );
    assert_eq!(
        status, 200,
        "`maxLength` 按 Unicode 码点计 ⇒ 256 个汉字（768 字节）必须被接受: {outcome:?}"
    );

    // ⑥ 广播方向（两方向之二）：**每个**工具的 `tools/list` schema 都必须声明
    //    `idempotencyKey.maxLength = 256`（契约里是 8 处：公共 ＋ 7 个扩展定义）。
    for spec in yeban_mcp::tools::TOOLS {
        let advertised = spec.input_schema();
        assert_eq!(
            advertised["properties"]["idempotencyKey"]["maxLength"], 256,
            "`{}` 的 `tools/list` 必须广播 maxLength: {advertised}",
            spec.name
        );
    }
}

/// `#347` `[MCP-TOOL-002]` `[MCP-TOOL-008]` `[ARCH-DET-001]`：
/// `setTimeSignature` 通过 JSON-RPC 分发层走完整提案生命周期
/// （`yeban_edit_notes` -> `yeban_merge_proposal` -> `yeban_query_project` -> `yeban_undo` / `yeban_redo`），
/// 并且通过真执行的 A/B 母带渲染测试证明：基于 tick 的离线母带渲染对工程拍号变化保持位级一致（bit-identical）。
#[test]
fn set_time_signature_dispatches_through_proposal_lifecycle_and_master_render_ab_is_bit_identical()
{
    // -----------------------------------------------------------------------
    // 1. Setup
    // -----------------------------------------------------------------------
    let scratch = Scratch::new("set-time-signature-e2e");
    let (mut first, auth) = dispatcher();
    let (_project_path, _opened) = open(&scratch, &mut first, &auth);

    let active_project = first.domain().active_project().expect("活跃工程必须存在");
    let initial_canonical_bytes =
        yeban_mcp::undo_session::canonical_project_bytes(active_project).expect("规范化工程字节");
    let initial_pretty_bytes = project_bytes(&first);
    let initial_time_signature = active_project.time_signature;
    assert_eq!(initial_time_signature.numerator, 4, "初始拍号分子必须是 4");
    assert_eq!(
        initial_time_signature.denominator, 4,
        "初始拍号分母必须是 4"
    );

    let queried_initial = call(
        &mut first,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["time_signature"] }),
    );
    assert_eq!(queried_initial["status"], "success", "{queried_initial}");
    assert_eq!(
        queried_initial["data"]["project"]["time_signature"],
        json!({ "numerator": 4, "denominator": 4 }),
        "初始查询拍号必须是 4/4: {queried_initial}"
    );

    // -----------------------------------------------------------------------
    // 2. Baseline Master Render (Arm A — 4/4)
    // -----------------------------------------------------------------------
    let render_a_path = scratch.join("master-4-4.wav");
    let render_a = call(
        &mut first,
        &auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48_000,
            "path": scratch.text("master-4-4.wav"),
        }),
    );
    assert_eq!(render_a["status"], "success", "{render_a}");
    assert_eq!(render_a["data"]["rendered"], true, "{render_a}");
    let master_digest_4_4 = render_a["data"]["masterDigest"]
        .as_str()
        .expect("masterDigest 必须是字符串")
        .to_owned();
    assert!(
        !master_digest_4_4.is_empty(),
        "Arm A 的 masterDigest 不得为空"
    );
    let wav_4_4 = fs::read(&render_a_path).expect("读取 Arm A WAV 文件");
    assert!(
        wav_4_4.len() > 44,
        "Arm A WAV 文件长度必须大于 44 字节头部: {} 字节",
        wav_4_4.len()
    );

    // -----------------------------------------------------------------------
    // 3. Dispatch-layer `setTimeSignature` Proposal & Merge (4/4 -> 6/8)
    // -----------------------------------------------------------------------
    let track_id = first
        .domain()
        .active_project()
        .expect("活跃工程")
        .tracks
        .keys()
        .next()
        .expect("工程至少有一条音轨")
        .to_canonical_string();
    let proposal_count_before = first.domain().proposal_count();

    // 3a. dryRun: true 不得创建提案、不得改变工程状态
    let dry_run = call(
        &mut first,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{ "kind": "setTimeSignature", "timeSignature": "6/8" }],
            "dryRun": true,
        }),
    );
    assert_eq!(dry_run["status"], "success", "{dry_run}");
    assert_eq!(
        first.domain().proposal_count(),
        proposal_count_before,
        "dryRun 调用不得增加提案数"
    );
    assert_eq!(
        first
            .domain()
            .active_project()
            .expect("活跃工程")
            .time_signature,
        initial_time_signature,
        "dryRun 调用不得改变活跃工程拍号"
    );

    // 3b. 真实创建提案
    let edit = call(
        &mut first,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{ "kind": "setTimeSignature", "timeSignature": "6/8" }],
        }),
    );
    assert_eq!(edit["status"], "success", "{edit}");
    assert_eq!(edit["data"]["pendingMerge"], true, "{edit}");
    assert_eq!(
        first.domain().proposal_count(),
        proposal_count_before + 1,
        "真实调用必须新建一条提案"
    );
    let proposal_id = edit["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId 必须是字符串")
        .to_owned();

    // 3c. 合并提案
    let merged = call(
        &mut first,
        &auth,
        "yeban_merge_proposal",
        json!({
            "proposalId": proposal_id,
            "commitMessage": "set meter to 6/8",
        }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(merged["data"]["merged"], true, "{merged}");

    // 3d. 查询工程确认 6/8
    let queried_6_8 = call(
        &mut first,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["time_signature"] }),
    );
    assert_eq!(queried_6_8["status"], "success", "{queried_6_8}");
    assert_eq!(
        queried_6_8["data"]["project"]["time_signature"],
        json!({ "numerator": 6, "denominator": 8 }),
        "合并后查询工程拍号必须是 6/8: {queried_6_8}"
    );
    let current_signature = first
        .domain()
        .active_project()
        .expect("活跃工程")
        .time_signature;
    assert_eq!(
        current_signature,
        yeban_model::TimeSignature {
            numerator: 6,
            denominator: 8,
        },
        "活跃工程内存中拍号必须更新为 6/8"
    );
    assert_ne!(
        initial_time_signature, current_signature,
        "合并后的 6/8 拍号必须与初始 4/4 拍号不同"
    );

    // -----------------------------------------------------------------------
    // 4. Executed A/B Master Render Comparison (Arm B — 6/8 vs Arm A — 4/4)
    // -----------------------------------------------------------------------
    let render_b_path = scratch.join("master-6-8.wav");
    let render_b = call(
        &mut first,
        &auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48_000,
            "path": scratch.text("master-6-8.wav"),
        }),
    );
    assert_eq!(render_b["status"], "success", "{render_b}");
    assert_eq!(render_b["data"]["rendered"], true, "{render_b}");
    let master_digest_6_8 = render_b["data"]["masterDigest"]
        .as_str()
        .expect("masterDigest 必须是字符串");
    assert_eq!(
        master_digest_6_8, master_digest_4_4,
        "Arm B (6/8) 与 Arm A (4/4) 的 masterDigest 必须完全相同"
    );
    let wav_6_8 = fs::read(&render_b_path).expect("读取 Arm B WAV 文件");
    assert_eq!(
        wav_6_8, wav_4_4,
        "Arm B 与 Arm A 的母带 WAV 字节必须逐字节完全一致（证明离线渲染器是基于 tick 的，不依赖拍号）"
    );

    // -----------------------------------------------------------------------
    // 5. Undo / Redo Round-Trip
    // -----------------------------------------------------------------------
    let undone = call(&mut first, &auth, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        first
            .domain()
            .active_project()
            .expect("活跃工程")
            .time_signature,
        initial_time_signature,
        "撤销后拍号必须复原为 4/4"
    );
    let canonical_undone = yeban_mcp::undo_session::canonical_project_bytes(
        first.domain().active_project().expect("活跃工程"),
    )
    .expect("撤销后规范化工程字节");
    assert_eq!(
        canonical_undone, initial_canonical_bytes,
        "撤销后规范化工程字节必须逐字节复原到初始状态"
    );
    assert_eq!(
        project_bytes(&first),
        initial_pretty_bytes,
        "撤销后格式化 JSON 工程必须逐字节复原到初始状态"
    );

    let redone = call(&mut first, &auth, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(redone["status"], "success", "{redone}");
    assert_eq!(
        first
            .domain()
            .active_project()
            .expect("活跃工程")
            .time_signature,
        yeban_model::TimeSignature {
            numerator: 6,
            denominator: 8,
        },
        "重做后拍号必须重新变为 6/8"
    );

    // -----------------------------------------------------------------------
    // 6. Dispatch-layer Rejection of Invalid Time Signature
    // -----------------------------------------------------------------------
    let invalid_denom = call(
        &mut first,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{ "kind": "setTimeSignature", "timeSignature": "4/3" }],
        }),
    );
    assert_domain_error(
        &invalid_denom,
        ErrorCode::OutOfRange.as_str(),
        "非法分母 4/3 必须被拒绝为 OUT_OF_RANGE",
    );

    let invalid_num = call(
        &mut first,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{ "kind": "setTimeSignature", "timeSignature": "0/4" }],
        }),
    );
    assert_domain_error(
        &invalid_num,
        ErrorCode::OutOfRange.as_str(),
        "越界分子 0/4 必须被拒绝为 OUT_OF_RANGE",
    );

    let malformed_shape = call(
        &mut first,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{ "kind": "setTimeSignature", "timeSignature": "6-8" }],
        }),
    );
    assert_domain_error(
        &malformed_shape,
        ErrorCode::InvalidParameterRange.as_str(),
        "非法形状 6-8 必须被拒绝为 INVALID_PARAMETER_RANGE",
    );

    assert_eq!(
        first
            .domain()
            .active_project()
            .expect("活跃工程")
            .time_signature,
        yeban_model::TimeSignature {
            numerator: 6,
            denominator: 8,
        },
        "非法拍号调用被拒绝后，活跃工程拍号必须保持为 6/8"
    );
}

#[test]
fn test_e2e_note_channel_syllable_and_key_signature() {
    let scratch = Scratch::new("note-channel-syllable-key-sig");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let track_id = macro_track(&dispatcher);
    let clip_id = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();

    // 1. 在 clip 中添加带有 channel 和 syllable 的 note 并提案
    let add_res = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [
                {
                    "kind": "add",
                    "note": {
                        "startTick": 9600,
                        "pitch": 64,
                        "durationTicks": 480,
                        "velocity": 90,
                        "channel": 3,
                        "syllable": "夜半"
                    }
                }
            ]
        }),
    );
    assert_eq!(add_res["status"], "success", "{add_res}");
    let proposal_id = add_res["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    // 合并提案
    let merge_res = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({
            "proposalId": proposal_id,
            "commitMessage": "add note with channel and syllable"
        }),
    );
    assert_eq!(merge_res["status"], "success", "{merge_res}");

    // 断言活跃工程中的音符有 channel=Some(3) 和 syllable=Some("夜半")
    {
        let project = dispatcher.domain().active_project().expect("工程");
        let clip_entry = project
            .clip_pool
            .get(&EntityId::from_str(&clip_id).expect("clip id"))
            .expect("clip");
        let notes = clip_entry.content.notes().expect("midi notes");
        let added_note = notes
            .values()
            .find(|n| n.start_tick == 9600 && n.pitch == 64)
            .expect("找到添加的音符");
        assert_eq!(added_note.channel, Some(3));
        assert_eq!(added_note.syllable.as_deref(), Some("夜半"));
    }

    // 2. setKeySignature 提案并合并：设为 D 大调 (2 个升号, 大调)
    let set_key_res = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [
                {
                    "kind": "setKeySignature",
                    "keySignature": {
                        "sharpsFlats": 2,
                        "isMinor": false
                    }
                }
            ]
        }),
    );
    assert_eq!(set_key_res["status"], "success", "{set_key_res}");
    let key_prop_id = set_key_res["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    let merge_key_res = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({
            "proposalId": key_prop_id,
            "commitMessage": "set key signature to D major"
        }),
    );
    assert_eq!(merge_key_res["status"], "success", "{merge_key_res}");

    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .key_signature,
        Some(yeban_model::KeySignature {
            sharps_flats: 2,
            is_minor: false
        })
    );

    // 3. setKeySignature 清空：keySignature = null
    let clear_key_res = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [
                {
                    "kind": "setKeySignature",
                    "keySignature": null
                }
            ]
        }),
    );
    assert_eq!(clear_key_res["status"], "success", "{clear_key_res}");
    let clear_prop_id = clear_key_res["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    let merge_clear_res = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({
            "proposalId": clear_prop_id,
            "commitMessage": "clear key signature"
        }),
    );
    assert_eq!(merge_clear_res["status"], "success", "{merge_clear_res}");

    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .key_signature,
        None
    );

    // 4. 撤销恢复到 D 大调
    let undo_res = call(&mut dispatcher, &auth, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(undo_res["status"], "success", "{undo_res}");
    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("工程")
            .key_signature,
        Some(yeban_model::KeySignature {
            sharps_flats: 2,
            is_minor: false
        })
    );
}

/// `note.phonemes` 的端到端闭环：字符串数组经提案 → 合并 → 逐值读回，
/// 非法形状在提案期就被响亮拒绝且工程一字不动。
#[test]
fn test_e2e_note_phonemes_round_trip() {
    let scratch = Scratch::new("note-phonemes");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let track_id = macro_track(&dispatcher);
    let clip_id = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();

    let expected: Vec<String> = vec!["l".to_owned(), "a".to_owned(), "夜".to_owned()];
    let add_res = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [
                {
                    "kind": "add",
                    "note": {
                        "startTick": 9600,
                        "pitch": 64,
                        "durationTicks": 480,
                        "syllable": "夜半",
                        "phonemes": expected.clone()
                    }
                }
            ]
        }),
    );
    assert_eq!(add_res["status"], "success", "{add_res}");
    let proposal_id = add_res["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    let merge_res = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({
            "proposalId": proposal_id,
            "commitMessage": "add note with phonemes"
        }),
    );
    assert_eq!(merge_res["status"], "success", "{merge_res}");

    let note_count_after_merge;
    {
        let project = dispatcher.domain().active_project().expect("工程");
        let clip_entry = project
            .clip_pool
            .get(&EntityId::from_str(&clip_id).expect("clip id"))
            .expect("clip");
        let notes = clip_entry.content.notes().expect("midi notes");
        note_count_after_merge = notes.len();
        let added_note = notes
            .values()
            .find(|note| note.start_tick == 9600 && note.pitch == 64)
            .expect("找到添加的音符");
        assert_eq!(added_note.phonemes, expected, "音素序列必须逐值读回");
        assert_eq!(added_note.syllable.as_deref(), Some("夜半"));
    }

    // 非法形状：非数组、以及数组里混非字符串 ⇒ INVALID_PARAMETER_RANGE，工程不动
    for bad in [
        json!("la"),
        json!(1),
        json!({}),
        json!(["l", 1]),
        json!(["l", null]),
    ] {
        let rejected = call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "ops": [
                    {
                        "kind": "add",
                        "note": {
                            "startTick": 10080,
                            "pitch": 65,
                            "durationTicks": 240,
                            "phonemes": bad
                        }
                    }
                ]
            }),
        );
        assert_domain_error(
            &rejected,
            ErrorCode::InvalidParameterRange.as_str(),
            &format!("非法 phonemes {bad} 必须被拒绝"),
        );
    }

    {
        let project = dispatcher.domain().active_project().expect("工程");
        let clip_entry = project
            .clip_pool
            .get(&EntityId::from_str(&clip_id).expect("clip id"))
            .expect("clip");
        let notes = clip_entry.content.notes().expect("midi notes");
        assert_eq!(
            notes.len(),
            note_count_after_merge,
            "被拒绝的调用不得新增任何音符"
        );
        let kept = notes
            .values()
            .find(|note| note.start_tick == 9600 && note.pitch == 64)
            .expect("先前合并的音符");
        assert_eq!(kept.phonemes, expected, "被拒绝的调用不得改动既有音素");
    }
}

// ---------------------------------------------------------------------------
// ⭐ MCP-TOOL-003：`setTempoPoint` / `setTimeSignaturePoint` 端到端闭环
// ---------------------------------------------------------------------------

/// 测试侧的**独立** base64 解码器（RFC 4648 §4）—— 与被测的编码器分开写。
///
/// 与 `tests/extension_tools.rs` 的 `decode_base64` 同职责（判据本地，测试文件
/// 之间不共享代码）：只有"另一份实现"才能证明字节层面的往返。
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

/// `needle` 在 `haystack` 里出现的**次数**（逐字节滑窗）。
fn count_needle(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

/// `FF 51 03 <mpqn 三字节大端>`：SMF 速度元事件的完整字节。
fn ff51_pattern(mpqn: u32) -> Vec<u8> {
    let be = mpqn.to_be_bytes();
    vec![0xFF, 0x51, 0x03, be[1], be[2], be[3]]
}

/// `FF 58 04 <分子> <分母的 2 幂> 24 8`：SMF 拍号元事件的完整字节
/// （尾部两条是 MIDI Clocks/24 per quarter 与 32nd notes/quarter 的固定惯例值）。
fn ff58_pattern(numerator: u8, denominator_pow2: u8) -> Vec<u8> {
    vec![0xFF, 0x58, 0x04, numerator, denominator_pow2, 24, 8]
}

/// 从零建一份**新工程**（`create: true`，缺省 120 BPM / 4/4），返回 `(路径, trackId)`。
///
/// `trackId` 取主总线之外的第一条音轨 —— `setTempoPoint` / `setTimeSignaturePoint`
/// 是**顶层文档字段**形态（不寻址音轨，但工具签名仍要求 `trackId` 存在）。
fn create_fresh_project(
    scratch: &Scratch,
    dispatcher: &mut Dispatcher,
    auth: &str,
) -> (PathBuf, String) {
    let path = scratch.join("tempo-meter.yeban");
    assert!(!path.exists(), "前提: 目标路径必须不存在");
    let created = call(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "TempoMeter",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let bus = dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .master_bus_track_id;
    let track_id = dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .tracks
        .keys()
        .find(|id| *id != &bus)
        .expect("新工程必须有主总线之外的音轨")
        .to_canonical_string();
    (path, track_id)
}

/// 用 `yeban_edit_notes` 造一条提案并合并，断言两步都成功。
fn propose_and_merge(
    dispatcher: &mut Dispatcher,
    auth: &str,
    track: &str,
    ops: Value,
    message: &str,
) {
    let created = call(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({ "trackId": track, "ops": ops }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": message }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(merged["data"]["merged"], true, "{merged}");
}

/// 判据 ①+④：新工程经 `tools/call` 写入**四个映射点** ⇒ 合并后 `tempo_map` /
/// `time_signature_map` 精确含这些点，且 `yeban_export_midi` 的 SMF 字节里
/// **conductor 轨（轨 0）**在 tick 3840 / 7680 恰好各含一条 Tempo 与 TimeSignature
/// 元事件 [MCP-TOOL-003] [ARCH-EXT-002]。
#[test]
fn tempo_and_time_signature_points_propagate_from_tools_call_to_exported_smf() {
    let scratch = Scratch::new("tempo-meter-export");
    let (mut dispatcher, auth) = dispatcher();
    let (_path, track_id) = create_fresh_project(&scratch, &mut dispatcher, &auth);

    propose_and_merge(
        &mut dispatcher,
        &auth,
        &track_id,
        json!([
            {"kind": "setTempoPoint", "tick": 3840, "bpm": 144.0},
            {"kind": "setTempoPoint", "tick": 7680, "bpm": 96.0},
            {"kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4"},
            {"kind": "setTimeSignaturePoint", "tick": 7680, "timeSignature": "6/8"},
        ]),
        "merge tempo & meter points",
    );

    // ---- 活跃工程的两个 map 必须**精确**等于写入的点 ----
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let expected_tempo: BTreeMap<u64, f64> =
        [(3840u64, 144.0f64), (7680, 96.0)].into_iter().collect();
    assert_eq!(project.tempo_map, expected_tempo, "{project:?}");
    let expected_meter: BTreeMap<u64, yeban_model::TimeSignature> = [
        (
            3840u64,
            yeban_model::TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        ),
        (
            7680,
            yeban_model::TimeSignature {
                numerator: 6,
                denominator: 8,
            },
        ),
    ]
    .into_iter()
    .collect();
    assert_eq!(project.time_signature_map, expected_meter, "{project:?}");

    // ---- ④ 端到端导出：base64 → 真字节 → `parse_smf` 回读 ----
    let exported = call(&mut dispatcher, &auth, "yeban_export_midi", json!({}));
    assert_eq!(exported["status"], "success", "{exported}");
    assert_eq!(
        exported["data"]["tempos"], 3,
        "tick 0 基准 + 2 个变化点: {}",
        exported["data"]
    );
    let bytes = decode_base64(exported["data"]["content"].as_str().expect("content"));
    let parsed = yeban_midi::midi::parse_smf(&bytes).expect("导出的字节必须能被 SMF 读取面读回");

    // 回读记录：tick 3840 与 7680 各一条**速度 + 拍号同 tick 配对**的记录。
    let at = |tick: u64| -> &yeban_midi::midi::MidiTempo {
        parsed
            .tempos
            .iter()
            .find(|record| record.tick == tick)
            .unwrap_or_else(|| panic!("回读缺 tick {tick}: {:?}", parsed.tempos))
    };
    assert_eq!(
        at(3840).microseconds_per_quarter,
        yeban_midi::midi::MidiTempo::from_bpm(144.0).microseconds_per_quarter
    );
    assert_eq!(
        (at(3840).numerator, at(3840).denominator_pow2),
        (Some(3), Some(2))
    );
    assert_eq!(
        at(7680).microseconds_per_quarter,
        yeban_midi::midi::MidiTempo::from_bpm(96.0).microseconds_per_quarter
    );
    assert_eq!(
        (at(7680).numerator, at(7680).denominator_pow2),
        (Some(6), Some(3))
    );
    assert_eq!(
        at(0).microseconds_per_quarter,
        Some(500_000),
        "tick 0 基准 = 120 BPM"
    );
    assert_eq!(
        (at(0).numerator, at(0).denominator_pow2),
        (Some(4), Some(2))
    );

    // ---- conductor 轨必须是**轨 0**，且元事件只出现在那一条 MTrk 里 ----
    let chunks = yeban_midi::midi::track_chunks(&bytes).expect("chunk 切分");
    let mtrks: Vec<&yeban_midi::midi::TrackChunk> = chunks
        .iter()
        .filter(|chunk| chunk.fourcc == *b"MTrk")
        .collect();
    assert!(
        mtrks.len() >= 2,
        "SMF 1: conductor + 至少一条音符轨, 实际 {} 条 MTrk",
        mtrks.len()
    );
    let conductor = &bytes[mtrks[0].payload.clone()];
    let expected_patterns: Vec<Vec<u8>> = vec![
        ff51_pattern(
            yeban_midi::midi::MidiTempo::from_bpm(120.0)
                .microseconds_per_quarter
                .expect("120 BPM 必须可表达"),
        ),
        ff51_pattern(
            yeban_midi::midi::MidiTempo::from_bpm(144.0)
                .microseconds_per_quarter
                .expect("144 BPM 必须可表达"),
        ),
        ff51_pattern(
            yeban_midi::midi::MidiTempo::from_bpm(96.0)
                .microseconds_per_quarter
                .expect("96 BPM 必须可表达"),
        ),
        ff58_pattern(3, 2),
        ff58_pattern(6, 3),
        ff58_pattern(4, 2),
    ];
    for pattern in &expected_patterns {
        assert_eq!(
            count_needle(conductor, pattern),
            1,
            "conductor 轨必须恰好一条 {:?}: {bytes:?}",
            &pattern[..2.min(pattern.len())]
        );
    }
    for lane in &mtrks[1..] {
        let payload = &bytes[lane.payload.clone()];
        assert_eq!(
            count_needle(payload, &[0xFF, 0x51, 0x03]),
            0,
            "音符轨不得写 Tempo 元事件"
        );
        assert_eq!(
            count_needle(payload, &[0xFF, 0x58, 0x04]),
            0,
            "音符轨不得写 TimeSignature 元事件"
        );
    }
}

/// 判据 ②（边界防线）：`tick: 0` 在**解析期**就被响亮拒绝 ——
/// `INVALID_PARAMETER_RANGE` + `reason: "tempoMapZeroTick"`，不建提案、不改工程。
#[test]
fn tempo_and_time_signature_points_at_tick_zero_are_rejected_loudly() {
    let scratch = Scratch::new("tempo-meter-zero");
    let (mut dispatcher, auth) = dispatcher();
    let (_path, track_id) = create_fresh_project(&scratch, &mut dispatcher, &auth);
    let proposals_before = dispatcher.domain().proposal_count();
    let bytes_before = project_bytes(&dispatcher);

    for (kind, payload) in [
        ("setTempoPoint", json!({ "tick": 0u64, "bpm": 120.0 })),
        (
            "setTimeSignaturePoint",
            json!({ "tick": 0u64, "timeSignature": "3/4" }),
        ),
    ] {
        let mut op = payload;
        op["kind"] = Value::from(kind);
        let refused = call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({ "trackId": &track_id, "ops": [op] }),
        );
        assert_domain_error(
            &refused,
            "INVALID_PARAMETER_RANGE",
            &format!("`{kind}` 的 tick 0 必须被响亮拒绝"),
        );
        assert_eq!(
            refused["error"]["data"]["reason"], "tempoMapZeroTick",
            "{refused}"
        );
        assert_eq!(refused["error"]["data"]["tick"], 0, "{refused}");
    }

    assert_eq!(
        dispatcher.domain().proposal_count(),
        proposals_before,
        "被拒绝的形态不得留下提案"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒绝的调用不得改动工程"
    );
}

/// 判据 ③（删除与撤销）：`bpm: null` / `timeSignature: null` 删除 tick 3840 的点 ⇒
/// 合并后该点从两个 map 消失（tick 7680 保留）；`yeban_undo` 撤销后**恢复如初**。
#[test]
fn tempo_and_time_signature_points_deletion_is_reverted_by_undo() {
    let scratch = Scratch::new("tempo-meter-undo");
    let (mut dispatcher, auth) = dispatcher();
    let (_path, track_id) = create_fresh_project(&scratch, &mut dispatcher, &auth);

    propose_and_merge(
        &mut dispatcher,
        &auth,
        &track_id,
        json!([
            {"kind": "setTempoPoint", "tick": 3840, "bpm": 144.0},
            {"kind": "setTempoPoint", "tick": 7680, "bpm": 96.0},
            {"kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4"},
            {"kind": "setTimeSignaturePoint", "tick": 7680, "timeSignature": "6/8"},
        ]),
        "merge tempo & meter points",
    );

    // 删除 tick 3840 的两个点（`null` 是删除的唯一拼法）。
    propose_and_merge(
        &mut dispatcher,
        &auth,
        &track_id,
        json!([
            {"kind": "setTempoPoint", "tick": 3840, "bpm": null},
            {"kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": null},
        ]),
        "delete tick 3840 points",
    );
    {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        assert_eq!(
            project.tempo_map,
            [(7680u64, 96.0f64)]
                .into_iter()
                .collect::<BTreeMap<u64, f64>>(),
            "tick 3840 必须已删除且 7680 保留: {project:?}"
        );
        assert_eq!(
            project
                .time_signature_map
                .keys()
                .copied()
                .collect::<Vec<u64>>(),
            vec![7680],
            "tick 3840 的拍号点必须已删除"
        );
    }

    // 撤销删除 ⇒ 两个点逐位恢复。
    let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(undone["status"], "success", "{undone}");
    let project = dispatcher.domain().active_project().expect("活跃工程");
    assert_eq!(
        project.tempo_map,
        [(3840u64, 144.0f64), (7680, 96.0)]
            .into_iter()
            .collect::<BTreeMap<u64, f64>>(),
        "撤销后速度点必须恢复如初: {project:?}"
    );
    assert_eq!(
        project
            .time_signature_map
            .get(&3840)
            .expect("撤销后 3840 的拍号点"),
        &yeban_model::TimeSignature {
            numerator: 3,
            denominator: 4,
        }
    );
    assert_eq!(
        project
            .time_signature_map
            .get(&7680)
            .expect("撤销后 7680 的拍号点"),
        &yeban_model::TimeSignature {
            numerator: 6,
            denominator: 8,
        }
    );
}

// ---------------------------------------------------------------------------
// OpenTune 真插件线（Job 1c）：扫描＋MCP 装载
// ---------------------------------------------------------------------------

/// OpenTune bundle 路径：环境变量优先，未设时用默认安装路径。
fn opentune_path() -> String {
    match std::env::var("OPENTUNE_VST3_PATH") {
        Ok(path) if !path.is_empty() => path,
        _ => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/home/hatch".to_owned());
            format!("{home}/.vst3/OpenTune.vst3")
        }
    }
}

/// 真 OpenTune bundle 的 MCP 扫描＋装载：`yeban_scan_plugins`（无实参，
/// `~/.vst3` 是默认根）须列出 OpenTune 为可用效果器；`yeban_load_plugin`
///（`kind: "effect"`，`autoMerge: true`）须在目标轨链尾追加一台
/// `ExternalEffect` 设备，绑定记 `{path, class: "OpenTune"}`，
/// `latency_samples` 为实例上报值（实测 0）。
///
/// 默认 `#[ignore]`：依赖本机外的 bundle，不进 CI。跑法（须 `--nocapture`）：
/// `cargo test -p yeban-mcp --test tools_e2e opentune -- --ignored --nocapture`
#[test]
#[ignore = "依赖本机外的真 OpenTune bundle，不进 CI"]
fn opentune_scan_and_load_via_mcp() {
    // Wang 2026-11-24：VST3 只接 GUI，两个 MCP 工具已硬禁用；原真插件链路
    // 测试作废，改为钉住“即便给了真 bundle 也一律响亮拒绝”。
    let (mut dispatcher, auth) = dispatcher();
    let scanned = call(&mut dispatcher, &auth, "yeban_scan_plugins", json!({}));
    assert_eq!(scanned["status"], "error");
    assert_eq!(scanned["error"]["data"]["reason"], "vst3GuiOnly");
    let loaded = call(
        &mut dispatcher,
        &auth,
        "yeban_load_plugin",
        json!({"pluginPath": opentune_path()}),
    );
    assert_eq!(loaded["status"], "error");
    assert_eq!(loaded["error"]["data"]["reason"], "vst3GuiOnly");
}

// ---------------------------------------------------------------------------
// T-FIX-662：内置样本作为可写副本打开 + save 的 `path` 另存为
// ---------------------------------------------------------------------------

#[test]
fn builtin_sample_opens_as_writable_copy_and_save_as_switches_the_active_path() {
    let scratch = Scratch::new("sample-save-as");
    let (mut dispatcher, auth) = dispatcher();

    // ① 只给 `sample`，不给 path：物化到唯一临时路径，回执必须报明实际路径。
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "sample": "filled" }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(opened["data"]["opened"], true, "{opened}");
    assert_eq!(opened["data"]["created"], true, "{opened}");
    assert_eq!(opened["data"]["sample"], "filled", "{opened}");
    assert_eq!(
        opened["data"]["readOnly"], false,
        "样本必须是可写副本: {opened}"
    );
    let sample_path = PathBuf::from(opened["data"]["path"].as_str().expect("内置样本的实际路径"));
    assert!(
        sample_path.exists(),
        "样本必须真的物化到磁盘: {sample_path:?}"
    );
    let original_sample_bytes = fs::read(&sample_path).expect("读样本文件");

    // ② 真编辑：建一条宏提案并合并（样本的 `filled` 夹具带宏）。
    let track = macro_track(&dispatcher);
    let proposal = propose_macro(&mut dispatcher, &auth, &track, 0.42);
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "sample edit" }),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");

    // ③ 另存为新路径：活跃工程切过去，原样本文件必须逐字节不变。
    let copy = scratch.join("copy.yeban");
    let saved = call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "path": copy.display().to_string() }),
    );
    assert_eq!(saved["status"], "success", "{saved}");
    assert_eq!(saved["data"]["saved"], true, "{saved}");
    assert_eq!(saved["data"]["saveAs"], true, "{saved}");
    assert_eq!(saved["data"]["path"], copy.display().to_string(), "{saved}");
    assert_eq!(
        dispatcher.domain().active_path(),
        Some(copy.as_path()),
        "另存后活跃工程必须指向新路径"
    );
    assert!(copy.exists(), "另存文件必须存在");
    assert_ne!(
        fs::read(&copy).expect("读另存文件"),
        original_sample_bytes,
        "另存出的容器必须带着这次编辑，不是原样本的字节复制"
    );
    // T-FIX-696：另存为把活跃工程切到调用方路径后，原 sample-only 临时副本
    // 到此退休并立即回收；否则每次另存都会在 /tmp 多留一份。
    assert!(
        !sample_path.exists(),
        "另存为后临时副本必须回收: {sample_path:?}"
    );
    assert_eq!(
        saved["data"]["retiredTempCopyRemoved"], true,
        "另存回执必须报明临时副本已回收: {saved}"
    );

    // ④ 关闭后重开新路径：另存出的容器必须能独立打开（不是只换了个指针）。
    let closed = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["data"]["closed"], true, "{closed}");
    let reopened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": copy.display().to_string() }),
    );
    assert_eq!(reopened["status"], "success", "{reopened}");
    assert_eq!(reopened["data"]["opened"], true, "{reopened}");
    assert_eq!(
        reopened["data"]["path"],
        copy.display().to_string(),
        "{reopened}"
    );
    assert_eq!(
        reopened["data"]["historyRestored"], true,
        "另存出的提交图谱必须能恢复: {reopened}"
    );

    let _ = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = fs::remove_file(&sample_path);
    let _ = fs::remove_file(format!("{}.lock", sample_path.display()));
}

// T-FIX-696：sample-only 打开的临时副本在 close 时必须连同 `.lock` 一起回收；
// 连续多轮 open/close 不得在 /tmp 留下随次数增长的副本。
#[test]
fn sample_only_open_close_reclaims_temp_copy_and_does_not_accumulate() {
    let tmp = std::env::temp_dir();
    let (mut dispatcher, auth) = dispatcher();
    let mut opened_paths = Vec::new();

    for round in 0..3 {
        let opened = call(
            &mut dispatcher,
            &auth,
            "yeban_open_project",
            json!({ "sample": "filled" }),
        );
        assert_eq!(opened["status"], "success", "round {round}: {opened}");
        assert_eq!(
            opened["data"]["ephemeralSampleCopy"], true,
            "sample-only 必须标记为临时副本: {opened}"
        );
        assert_eq!(
            opened["data"]["tempCopyCleanup"], "yeban_close_project",
            "回执必须给出回收点: {opened}"
        );
        let path = PathBuf::from(opened["data"]["path"].as_str().expect("临时副本路径"));
        assert!(
            path.starts_with(&tmp),
            "sample-only 应落在临时目录: {path:?}"
        );
        assert!(path.exists(), "副本必须先真的物化: {path:?}");
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("yeban-mcp-sample-filled-")),
            "sample-only 路径形状: {path:?}"
        );

        let closed = call(
            &mut dispatcher,
            &auth,
            "yeban_close_project",
            json!({ "saveFirst": false }),
        );
        assert_eq!(closed["status"], "success", "round {round}: {closed}");
        assert_eq!(
            closed["data"]["tempCopyRemoved"], true,
            "close 必须报明临时副本已回收: {closed}"
        );
        assert!(
            !path.exists(),
            "round {round}: close 后容器必须消失: {path:?}"
        );
        let lock = PathBuf::from(format!("{}.lock", path.display()));
        assert!(
            !lock.exists(),
            "round {round}: close 后 .lock 必须消失: {lock:?}"
        );
        opened_paths.push(path);
    }

    assert_eq!(opened_paths.len(), 3, "三轮都必须真正打开过");
    for path in opened_paths {
        assert!(!path.exists(), "任何一轮都不得留下副本: {path:?}");
    }
}

// T-FIX-696 的边界：sample + 显式 path 归调用方所有，close 绝不删用户文件。
#[test]
fn sample_with_explicit_path_survives_close() {
    let scratch = Scratch::new("sample-explicit-path");
    let target = scratch.join("mine.yeban");
    let (mut dispatcher, auth) = dispatcher();

    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "sample": "filled", "path": target.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(
        opened["data"]["ephemeralSampleCopy"],
        Value::Null,
        "显式 path 不能被标记成临时副本: {opened}"
    );
    assert!(target.exists(), "显式 path 必须物化: {target:?}");

    let closed = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["status"], "success", "{closed}");
    assert!(
        !closed["data"]
            .as_object()
            .unwrap_or(&serde_json::Map::new())
            .contains_key("tempCopyRemoved"),
        "显式 path 的 close 不应有临时副本清理字段: {closed}"
    );
    assert!(target.exists(), "close 不得删除调用方显式路径: {target:?}");

    let _ = fs::remove_file(&target);
    let _ = fs::remove_file(format!("{}.lock", target.display()));
}

#[test]
fn read_only_project_save_is_refused_with_a_save_as_hint_and_path_succeeds() {
    let scratch = Scratch::new("readonly-save-as");
    let (mut dispatcher, auth) = dispatcher();
    let (path, original_bytes) = scratch.write_project("readonly.yeban");
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "readOnly": true }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    assert_eq!(opened["data"]["readOnly"], true, "{opened}");

    // 无 `path`：拒绝并给可执行的另存指引（不是只说“只读”）。
    let refused = call(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_domain_error(&refused, "IO_ERROR", "只读工程保存");
    let message = refused["error"]["message"].as_str().expect("错误文案");
    assert!(
        message.contains("path"),
        "拒绝文案必须指向 path 另存: {message}"
    );
    assert!(
        refused["error"]["data"]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("path")),
        "hint 必须给出可执行的另存指引: {refused}"
    );

    // 给 `path`：写到新文件并切换为可写活跃工程。
    let copy = scratch.join("copy.yeban");
    let saved = call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "path": copy.display().to_string() }),
    );
    assert_eq!(saved["status"], "success", "{saved}");
    assert_eq!(saved["data"]["saveAs"], true, "{saved}");
    assert_eq!(
        saved["data"]["readOnly"], false,
        "另存后必须切换为可写: {saved}"
    );
    assert_eq!(dispatcher.domain().active_path(), Some(copy.as_path()));
    assert_eq!(
        fs::read(&path).expect("读原工程"),
        original_bytes,
        "只读工程另存不得改写原文件"
    );

    // 后续无 `path` 保存必须落新文件（活跃路径已切换）。
    let next = call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({ "force": true }),
    );
    assert_eq!(next["data"]["path"], copy.display().to_string(), "{next}");
    assert!(
        next["data"].get("saveAs").is_none(),
        "旧调用（无 path）的回执形状必须保持不变: {next}"
    );

    let _ = call(
        &mut dispatcher,
        &auth,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
}

#[test]
fn unknown_sample_and_contradictory_sample_parameters_are_refused_loudly() {
    let scratch = Scratch::new("sample-refusals");
    let (mut dispatcher, auth) = dispatcher();

    let unknown = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "sample": "nope" }),
    );
    assert_domain_error(&unknown, "INVALID_PARAMETER_RANGE", "未知样本");
    assert_eq!(
        unknown["error"]["data"]["reason"], "unknownSample",
        "{unknown}"
    );
    let available = unknown["error"]["data"]["available"]
        .as_array()
        .expect("可用样本列表");
    assert!(available.iter().any(|name| name == "filled"), "{unknown}");

    let read_only_sample = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "sample": "filled", "readOnly": true }),
    );
    assert_domain_error(&read_only_sample, "INVALID_PARAMETER_RANGE", "只读打开样本");
    assert_eq!(
        read_only_sample["error"]["data"]["reason"], "sampleIsNotReadOnly",
        "{read_only_sample}"
    );

    let (existing, _) = scratch.write_project("existing.yeban");
    let target_exists = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "sample": "filled", "path": existing.display().to_string() }),
    );
    assert_domain_error(&target_exists, "CONFLICT", "样本目标已存在");
    assert_eq!(
        target_exists["error"]["data"]["reason"], "projectAlreadyExists",
        "{target_exists}"
    );

    let create_and_sample = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "create": true,
            "sample": "filled",
            "path": scratch.join("new.yeban").display().to_string()
        }),
    );
    assert_domain_error(
        &create_and_sample,
        "INVALID_PARAMETER_RANGE",
        "create 与 sample 同给",
    );
    assert_eq!(
        create_and_sample["error"]["data"]["reason"], "createAndSample",
        "{create_and_sample}"
    );

    let neither = call(&mut dispatcher, &auth, "yeban_open_project", json!({}));
    assert_domain_error(&neither, "INVALID_PARAMETER_RANGE", "path/sample 都缺");
    assert_eq!(
        neither["error"]["data"]["reason"], "pathOrSampleRequired",
        "{neither}"
    );

    // 键在场但类型不对：响亮拒绝，不静默当作"没给"。
    let (bad_status, bad_outcome) = call_raw(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({ "sample": 7 }),
    );
    assert_eq!(bad_status, 400, "schema 层必须拒绝非字符串 sample");
    assert!(
        bad_outcome.is_err(),
        "非字符串 sample 不得被静默当作缺省: {bad_outcome:?}"
    );
}

/// T-FIX-708 ①：**纯路由级批不给顶层 `trackId` / `clipId` 也必须成功** ——
/// `addRoutingNode` / `connectRouting` 的寻址全在 `nodeId` / `edgeId` 里，
/// 整批不读信封音轨（旧口径会在 `arg_id` 先以"缺少 trackId"拒绝）。
#[test]
fn edit_notes_pure_routing_batch_needs_no_envelope_track() {
    let scratch = Scratch::new("t708-pure-routing-no-envelope");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let master = project.master_bus_track_id;
    let new_node = yeban_model::EntityId::from_str("01J8ZQ00000000000000000N8X").expect("ULID");
    let edge = yeban_model::EntityId::from_str("01J8ZQ00000000000000000NE8").expect("ULID");
    assert!(
        !project.routing_graph.nodes.contains(&new_node),
        "夹具前提: 节点身份必须是新的"
    );

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "includeOps": true,
            // 关键: 顶层 `trackId` / `clipId` 都不给。
            "ops": [
                {"kind": "addRoutingNode", "nodeId": new_node.to_canonical_string()},
                {
                    "kind": "connectRouting",
                    "edgeId": edge.to_canonical_string(),
                    "sourceNode": new_node.to_canonical_string(),
                    "destinationNode": master.to_canonical_string(),
                    "edgeKind": "TrackToBus"
                }
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"].as_array().map(Vec::len),
        Some(2),
        "两条路由 op 都必须编译进提案: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["AddRoutingNode"]["node"],
        json!(new_node.to_canonical_string()),
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["ConnectRouting"]["edge"]["id"],
        json!(edge.to_canonical_string()),
        "{created}"
    );

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T708 pure routing" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert!(project.routing_graph.nodes.contains(&new_node));
    assert!(project.routing_graph.edges.contains_key(&edge));
}

/// T-FIX-708 ②：信封给了**主总线**身份、批内全是自寻址路由形态时不得误报
/// `TRACK_NOT_FOUND`（信封身份对本批一个字节都不读）。
#[test]
fn edit_notes_self_addressed_routing_batch_accepts_the_master_envelope() {
    let scratch = Scratch::new("t708-routing-master-envelope");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let master = project.master_bus_track_id;
    let new_node = yeban_model::EntityId::from_str("01J8ZQ00000000000000000N9M").expect("ULID");
    assert!(!project.routing_graph.nodes.contains(&new_node));

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": master.to_canonical_string(),
            "includeOps": true,
            "ops": [
                {"kind": "addRoutingNode", "nodeId": new_node.to_canonical_string()}
            ]
        }),
    );
    assert_eq!(
        created["status"], "success",
        "主总线信封不得让自寻址批报 TRACK_NOT_FOUND: {created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["AddRoutingNode"]["node"],
        json!(new_node.to_canonical_string()),
        "{created}"
    );
}

/// T-FIX-708 ③（回归）：真正需要信封音轨的形态（设备形态，逐条与顶层都缺）
/// 仍必须响亮拒绝，并把位置点名到 `ops[i].trackId` —— 放宽路由不得顺手放过它。
#[test]
fn edit_notes_routing_relaxation_does_not_weaken_device_track_requirement() {
    let scratch = Scratch::new("t708-device-still-required");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "ops": [{
                "kind": "insertDevice",
                "device": {
                    "deviceId": "01J8ZQ000000000000000000T6",
                    "name": "No Track T708",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": [],
                },
            }]
        }),
    );
    assert_domain_error(
        &refused,
        "INVALID_PARAMETER_RANGE",
        "设备形态两处都缺仍必须拒绝",
    );
    assert_eq!(
        refused["error"]["data"]["reason"], "trackIdRequired",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["missing"], "ops[0].trackId",
        "必须点名实际缺失位置: {refused}"
    );
}

/// T-FIX-724 ①：一次 `edit_notes` 发**多条 `addTrack`**、不给顶层 `trackId`
/// 必须成功 —— `addTrack` 的身份就是 `ops[].trackId`，顶层信封一个字节都不读
/// （旧口径会在 schema/入口先以缺 `trackId` 拒绝）。
#[test]
fn edit_notes_multiple_add_track_ops_need_no_envelope_track() {
    let scratch = Scratch::new("t724-multiple-add-track");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let a = yeban_model::EntityId::from_str("01J8ZQ00000000000000000AT1").expect("ULID");
    let b = yeban_model::EntityId::from_str("01J8ZQ00000000000000000AT2").expect("ULID");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "includeOps": true,
            // 关键: 顶层 `trackId` / `clipId` 都不给, 批内两条各自自带身份。
            "ops": [
                {"kind": "addTrack", "trackId": a.to_canonical_string(), "name": "T724 A", "trackKind": "Midi"},
                {"kind": "addTrack", "trackId": b.to_canonical_string(), "name": "T724 B", "trackKind": "Audio"}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T724 add tracks" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert!(
        project.tracks.contains_key(&a),
        "第一条新轨必须落地: {created}"
    );
    assert!(
        project.tracks.contains_key(&b),
        "第二条新轨必须落地: {created}"
    );
}

/// T-FIX-724 ②：`setTrackMute` 批每条自带 `ops[].trackId`、顶层不给也必须成功，
/// 并且每条真的落到它点名的音轨（不是占位身份、也不是同一条轨）。
#[test]
fn edit_notes_per_op_mute_batch_needs_no_envelope_track() {
    let scratch = Scratch::new("t724-mute-no-envelope");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let ids: Vec<yeban_model::EntityId> = project.tracks.keys().copied().collect();
    assert!(ids.len() >= 2, "样本里必须至少两条音轨: {}", ids.len());
    let (a, b) = (ids[0], ids[1]);
    let (mute_a, mute_b) = (
        project.track(&a).expect("a").mute,
        project.track(&b).expect("b").mute,
    );

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "includeOps": true,
            "ops": [
                {"kind": "setTrackMute", "trackId": a.to_canonical_string(), "value": !mute_a},
                {"kind": "setTrackMute", "trackId": b.to_canonical_string(), "value": !mute_b}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["track_id"],
        json!(a.to_canonical_string()),
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetTrackMute"]["track_id"],
        json!(b.to_canonical_string()),
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["old_mute"],
        json!(mute_a),
        "{created}"
    );

    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T724 mute two tracks" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert_eq!(project.track(&a).expect("a").mute, !mute_a);
    assert_eq!(project.track(&b).expect("b").mute, !mute_b);
}

/// T-FIX-724 ③（回归）：需要信封音轨、且没有逐条回退的形态（音符）缺顶层
/// `trackId` 仍必须响亮拒绝并可定位到 `trackId` —— 放宽 addTrack / 开关批不得
/// 顺手放过它。
#[test]
fn edit_notes_note_op_still_refuses_a_missing_envelope_track() {
    let scratch = Scratch::new("t724-note-no-track");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            // 顶层 trackId 不给（clipId 给了，隔离出"缺信封音轨"这一条）。
            "clipId": "01J8ZQ00000000000000000CL1",
            "ops": [{
                "kind": "add",
                "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}
            }]
        }),
    );
    assert_domain_error(
        &refused,
        "INVALID_PARAMETER_RANGE",
        "音符形态缺信封音轨必须拒绝",
    );
    let message = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("trackId"),
        "错误必须点名缺失的信封字段 `trackId`: {refused}"
    );
}

/// T-FIX-709：`placement.add` 自带 `trackId` 时，顶层 `trackId` 可省略；
/// 两处不一致必须响亮冲突（点名两处身份），未知键仍是 `unknownPlacementField`。
#[test]
fn placement_add_accepts_its_own_track_id() {
    let (mut dispatcher, auth) = dispatcher();
    let scratch = Scratch::new("placement-track-id");
    let (_path, _opened) = open(&scratch, &mut dispatcher, &auth);
    let (clip, target) = {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        let clip = project
            .clip_pool
            .keys()
            .next()
            .expect("片段池非空")
            .to_canonical_string();
        (clip, "01J8ZQ00000000000000000003".to_owned())
    };

    // ---- 只给 placement.trackId，顶层不给 ----
    let placed = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "clipId": clip,
            "ops": [],
            "autoMerge": true,
            "placement": {"kind": "add", "trackId": target, "startTick": 0, "durationTicks": 3840},
        }),
    );
    assert_eq!(placed["status"], "success", "{placed}");
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let landed: Vec<(String, String, u64)> = project
        .tracks
        .values()
        .flat_map(|track| {
            track.clips.values().map(move |placement| {
                (
                    track.name.clone(),
                    placement.clip_id.to_canonical_string(),
                    placement.start_tick,
                )
            })
        })
        .collect();
    assert!(
        landed
            .iter()
            .any(|(name, id, _)| name == "Bass" && id == &clip),
        "摆放必须落在 placement.trackId 指定的轨上: clip={clip} landed={landed:?}"
    );

    // ---- 两处不一致 ⇒ 冲突，报两处身份，工程不变 ----
    let bytes_after_placement = project_bytes(&dispatcher);
    let mismatch = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": "01J8ZQ00000000000000000002",
            "clipId": clip,
            "ops": [],
            "placement": {"kind": "add", "trackId": target, "startTick": 0, "durationTicks": 1920},
        }),
    );
    assert_domain_error(&mismatch, "INVALID_PARAMETER_RANGE", "两处 trackId 不一致");
    assert_eq!(
        mismatch["error"]["data"]["reason"], "placementTrackIdMismatch",
        "{mismatch}"
    );
    assert_eq!(
        mismatch["error"]["data"]["placementTrackId"],
        json!(target),
        "{mismatch}"
    );
    assert_eq!(
        mismatch["error"]["data"]["envelopeTrackId"],
        json!("01J8ZQ00000000000000000002"),
        "{mismatch}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_after_placement,
        "冲突被拒的调用不得改工程"
    );

    // ---- 未知键仍是 unknownPlacementField（回归） ----
    let unknown = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "clipId": clip,
            "ops": [],
            "placement": {"kind": "add", "trackId": target, "garbageFraction": 1},
        }),
    );
    assert_domain_error(&unknown, "INVALID_PARAMETER_RANGE", "未知键");
    assert_eq!(
        unknown["error"]["data"]["reason"], "unknownPlacementField",
        "{unknown}"
    );
}

/// T-FIX-746：乐器设备里拼错的鼓机参数必须在 `warnings[]` 响亮可见；
/// 工厂预设的全量参数零假警告（T-FIX-705 的效果词表分流不回退）。
#[test]
fn misspelled_drum_knobs_are_reported_and_factory_kits_stay_quiet() {
    const LEAD: &str = "01J8ZQ00000000000000000002";
    let (mut dispatcher, auth) = dispatcher();
    let scratch = Scratch::new("instrument-params");
    open(&scratch, &mut dispatcher, &auth);

    let inserted = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": LEAD,
            "ops": [{
                "kind": "insertDevice",
                "trackId": LEAD,
                "device": {
                    "deviceId": "01J8ZQ00000000000000000077",
                    "kind": "InternalInstrument",
                    "name": "Probe Kit",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": [
                        {"name": "kick_note", "value": 36.0},
                        {"name": "snare_note", "value": 38.0},
                        {"name": "closed_hat_note", "value": 42.0},
                        {"name": "open_hat_note", "value": 46.0},
                        {"name": "clap_note", "value": 39.0},
                        {"name": "kick_tune_hz", "value": 45.0},
                        {"name": "kick_tun_hz", "value": 50.0}
                    ]
                }
            }]
        }),
    );
    assert_eq!(inserted["status"], "success", "{inserted}");
    let warnings = inserted["data"]["warnings"].as_array().expect("warnings");
    let instrument: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "unrecognisedInstrumentParam")
        .collect();
    assert_eq!(
        instrument.len(),
        1,
        "拼错一个名字必须恰好报一条: {warnings:?}"
    );
    assert_eq!(instrument[0]["paramName"], "kick_tun_hz", "{warnings:?}");
    assert_eq!(instrument[0]["deviceName"], "Probe Kit", "{warnings:?}");
    // T-FIX-705 (instrument devices skipped by the effect registry) is not merged on this base,
    // so this criterion does not assert zero unrecognisedEffectParam; that half belongs to 705.

    // 引擎读回同一台设备：���知的名字进 unrecognisedParams，已知的不进。
    let state = call(
        &mut dispatcher,
        &auth,
        "yeban_query_engine_state",
        json!({"trackId": LEAD}),
    );
    assert_eq!(state["status"], "success", "{state}");
    let inserts = state["data"]["track"]["inserts"]
        .as_array()
        .unwrap_or_else(|| panic!("track.inserts 必须是数组: {state}"));
    let probe = inserts
        .iter()
        .find(|insert| insert["deviceName"] == "Probe Kit")
        .expect("Probe Kit 在 inserts 里");
    assert_eq!(
        probe["unrecognisedParams"],
        json!(["kick_tun_hz"]),
        "engine_state 必须只列拼错的那个: {probe}"
    );

    // 工厂鼓组：全量参数零假警告（两种 code 都不许出现）。
    let generated = call(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({"style": "lofi", "bars": 2, "autoMerge": true}),
    );
    assert_eq!(generated["status"], "success", "{generated}");
    let factory_warnings = generated["data"]["warnings"].as_array().expect("warnings");
    assert!(
        factory_warnings
            .iter()
            .all(|warning| warning["code"] != "unrecognisedInstrumentParam"),
        "factory kit params must all be recognised (no false warnings): {factory_warnings:?}"
    );
}

/// T-FIX-741：`yeban_edit_notes` 回执带 `clip:{clipId,noteCount,endTick}`（创建与改音符都带），
/// 摆放编辑回显最终 `placement:{durationTicks,loop}`；与工程内实际值一致，不用再 query。
#[test]
fn edit_notes_receipt_reports_the_clip_extent() {
    const LEAD: &str = "01J8ZQ00000000000000000002";
    let (mut dispatcher, auth) = dispatcher();
    let scratch = Scratch::new("clip-receipt");
    open(&scratch, &mut dispatcher, &auth);
    let clip_id = "01J8ZQ00000000000000000099";

    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": LEAD,
            "create": true,
            "clipId": clip_id,
            "clipName": "Receipt",
            "ops": [
                {"kind": "add", "note": {"pitch": 60, "startTick": 0, "durationTicks": 960}},
                {"kind": "add", "note": {"pitch": 64, "startTick": 960, "durationTicks": 960}},
                {"kind": "add", "note": {"pitch": 67, "startTick": 1920, "durationTicks": 480}}
            ],
            "placement": {"kind": "add", "startTick": 0}
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let clip = &created["data"]["clip"];
    assert_eq!(clip["clipId"], clip_id, "{created}");
    assert_eq!(clip["noteCount"], 3, "{created}");
    assert_eq!(clip["endTick"], 2400, "{created}");
    let placement = &created["data"]["placement"];
    assert_eq!(placement["clipId"], clip_id, "{created}");
    assert_eq!(
        placement["durationTicks"], 2400,
        "缺省 = 片段内容长度: {created}"
    );
    assert_eq!(placement["loop"]["enabled"], false, "{created}");

    // 与工程内实际值逐项一致（回执不是自说自话）。
    {
        let project = dispatcher.domain().active_project().expect("活跃工程");
        let entry = project
            .clip_pool
            .get(&clip_id.parse().expect("ULID"))
            .expect("片段在池里");
        let yeban_model::ClipContent::Midi { notes } = &entry.content else {
            panic!("必须是 MIDI 片段");
        };
        assert_eq!(u64::try_from(notes.len()).expect("len"), 3);
        assert_eq!(
            notes
                .values()
                .map(|note| note.start_tick + note.duration_ticks)
                .max()
                .expect("max"),
            2400
        );
    }

    // 改音符（追加一个更靠后的音符）⇒ 同一个回执键立即更新。
    let edited = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": LEAD,
            "clipId": clip_id,
            "ops": [{"kind": "add", "note": {"pitch": 72, "startTick": 3840, "durationTicks": 480}}]
        }),
    );
    assert_eq!(edited["status"], "success", "{edited}");
    assert_eq!(edited["data"]["clip"]["noteCount"], 4, "{edited}");
    assert_eq!(edited["data"]["clip"]["endTick"], 4320, "{edited}");

    // 非片段级写入不发明 `clip` 键（不静默塞一份无关读数）。
    let track_only = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": LEAD,
            "ops": [{"kind": "setTrackMute", "trackId": LEAD, "value": false}]
        }),
    );
    assert_eq!(track_only["status"], "success", "{track_only}");
    assert!(
        track_only["data"].get("clip").is_none(),
        "纯音轨写入不得带 clip 回执: {track_only}"
    );
}

/// T-FIX-731：装设备前一次调用拿到效果参数全表；每条名字都被 registry 认、别名指向规范名；
/// 分组过滤可用、未知分组响亮拒绝。
#[test]
fn list_instruments_exposes_the_effect_param_table() {
    let (mut dispatcher, auth) = dispatcher();
    let result = call(
        &mut dispatcher,
        &auth,
        "yeban_list_instruments",
        json!({"includeEffectParams": true}),
    );
    assert_eq!(result["status"], "success", "{result}");
    let data = &result["data"];
    let params = data["effectParams"]
        .as_array()
        .unwrap_or_else(|| panic!("effectParams 必须是数组: {result}"));
    assert!(!params.is_empty(), "参数表不得为空: {result}");
    for param in params {
        let name = param["name"].as_str().expect("name");
        let (group, registered) = yeban_mcp::effect_params::recognise(name)
            .unwrap_or_else(|| panic!("发现面给出的 {name} 必须被同一份词表认"));
        assert_eq!(registered.name, name);
        assert_eq!(param["canonicalName"], json!(name));
        assert_eq!(param["group"], json!(group.id));
        assert_eq!(param["consumed"], json!(true));
        for alias in param["aliases"].as_array().expect("aliases 必须是数组") {
            let alias = alias.as_str().expect("alias");
            let (_, via_alias) = yeban_mcp::effect_params::recognise(alias)
                .unwrap_or_else(|| panic!("别名 {alias} 必须被认"));
            assert_eq!(via_alias.name, name, "别名 {alias} 必须指向规范名 {name}");
        }
    }
    // 代表性参数必须逐字在场（红对照的钉子：删掉词表里任何一个名字，这条就红）。
    let names: Vec<&str> = params
        .iter()
        .filter_map(|param| param["name"].as_str())
        .collect();
    for expected in [
        "input_gain_db",
        "eq_low_gain",
        "cutoff_hz",
        "reverb_wet",
        "conv_wet",
    ] {
        assert!(
            names.contains(&expected),
            "发现面必须逐字含 {expected}; 实际 {names:?}"
        );
    }
    // 别名必须指回规范名（triple: trim_db -> input_gain_db）。
    let input = params
        .iter()
        .find(|param| param["name"] == "input_gain_db")
        .expect("input_gain_db");
    assert!(
        input["aliases"]
            .as_array()
            .expect("aliases")
            .iter()
            .any(|alias| alias == "trim_db"),
        "trim_db 必须是 input_gain_db 的别名: {input}"
    );

    let groups = data["effectGroups"].as_array().expect("effectGroups");
    assert!(!groups.is_empty());

    let filtered = call(
        &mut dispatcher,
        &auth,
        "yeban_list_instruments",
        json!({"effectGroup": "reverb"}),
    );
    assert_eq!(filtered["status"], "success", "{filtered}");
    let reverb = filtered["data"]["effectParams"]
        .as_array()
        .expect("过滤后仍有数组");
    assert!(!reverb.is_empty(), "reverb 分组不得为空");
    assert!(
        reverb.iter().all(|param| param["group"] == "reverb"),
        "过滤必须只留 reverb: {reverb:?}"
    );

    let both = call(
        &mut dispatcher,
        &auth,
        "yeban_list_instruments",
        json!({"directory": std::env::temp_dir().display().to_string(), "includeEffectParams": true}),
    );
    assert_domain_error(&both, "INVALID_PARAMETER_RANGE", "目录模式不接受发现面实参");
    assert_eq!(both["error"]["data"]["reason"], "effectParamsWithDirectory");

    let unknown = call(
        &mut dispatcher,
        &auth,
        "yeban_list_instruments",
        json!({"effectGroup": "reverbz"}),
    );
    assert_domain_error(&unknown, "INVALID_PARAMETER_RANGE", "未知分组");
    assert_eq!(unknown["error"]["data"]["reason"], "unknownEffectGroup");
    assert!(
        !unknown["error"]["data"]["availableGroups"]
            .as_array()
            .expect("availableGroups")
            .is_empty(),
        "拒绝必须列出可用分组"
    );
}

/// T-FIX-828 ①：两条 `setTrackName` 各带 `trackId`、无顶层 `trackId` 时成功；
/// 旧顶层 `trackId` 写法保持兼容（顶层与逐条同时给出时以逐条值为准）。
#[test]
fn edit_notes_set_track_name_batch_needs_no_envelope_track() {
    let scratch = Scratch::new("t828-set-track-name-batch");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let ids: Vec<_> = project.tracks.keys().copied().collect();
    assert!(ids.len() >= 2, "夹具至少要有两条音轨");
    let (a, b) = (ids[0], ids[1]);

    // ① 无顶层 trackId：两条各带 trackId ⇒ 成功，两条目标各是点名那条轨。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "includeOps": true,
            "ops": [
                {"kind": "setTrackName", "trackId": a.to_canonical_string(), "name": "828-A"},
                {"kind": "setTrackName", "trackId": b.to_canonical_string(), "name": "828-B"}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"][0]["op"]["SetTrackName"]["track_id"],
        json!(a.to_canonical_string()),
        "{created}"
    );
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetTrackName"]["track_id"],
        json!(b.to_canonical_string()),
        "{created}"
    );
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T828 rename two tracks" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert_eq!(project.track(&a).expect("a").name, "828-A");
    assert_eq!(project.track(&b).expect("b").name, "828-B");

    // ② 旧写法（顶层 trackId 照旧给）⇒ 同样成功；第二条的逐条值胜过顶层值。
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "includeOps": true,
            "trackId": a.to_canonical_string(),
            "ops": [
                {"kind": "setTrackName", "trackId": a.to_canonical_string(), "name": "828-C"},
                {"kind": "setTrackName", "trackId": b.to_canonical_string(), "name": "828-D"}
            ]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(
        created["data"]["proposal"]["ops"][1]["op"]["SetTrackName"]["track_id"],
        json!(b.to_canonical_string()),
        "顶层与逐条同时给出且不一致时以逐条值为准: {created}"
    );
    let proposal_id = created["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("id")
        .to_owned();
    let merged = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "T828 rename two tracks again" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let project = dispatcher.domain().active_project().expect("工程");
    assert_eq!(project.track(&a).expect("a").name, "828-C");
    assert_eq!(project.track(&b).expect("b").name, "828-D");
}

/// T-FIX-828 ②：真正需要顶层 `trackId` 的形态缺它时，错误必须结构化指明
/// 原因（`reason: "trackIdRequired"`），并点名 `requiredByKinds` 与 op 下标 ——
/// 不再是笼统的「必须是 26 字符 ULID」。
#[test]
fn edit_notes_missing_envelope_track_error_names_kind_and_op_index() {
    let scratch = Scratch::new("t828-missing-envelope-track");
    let (mut dispatcher, auth) = dispatcher();
    open(&scratch, &mut dispatcher, &auth);

    let project = dispatcher.domain().active_project().expect("工程");
    let ids: Vec<_> = project.tracks.keys().copied().collect();
    assert!(!ids.is_empty(), "夹具至少要有一条音轨");
    let a = ids[0];
    let bytes_before = project_bytes(&dispatcher);

    // ① 一条回退形态（setParam 省了 ops[].trackId）+ 无顶层 ⇒ 结构化拒绝。
    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "setParam", "lane": "TrackVolume", "value": -3.0 }]
        }),
    );
    assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", "缺顶层音轨必须拒绝");
    assert_eq!(
        refused["error"]["data"]["reason"], "trackIdRequired",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["missing"], "trackId",
        "错误必须点名缺失的顶层字段: {refused}"
    );
    assert_eq!(
        refused["error"]["data"]["opIndex"], 0,
        "错误必须点名第一个需要顶层 trackId 的 op 下标: {refused}"
    );
    assert_eq!(
        refused["error"]["data"]["requiredByKinds"],
        json!(["setParam"]),
        "错误必须点名真正需要顶层 trackId 的 kind: {refused}"
    );
    let message = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("trackId"),
        "错误文案必须点名缺失的顶层字段 `trackId`: {refused}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒的调用不得改工程"
    );

    // ② 混合批（setTrackName 点名 + setParam 回退）⇒ op 下标是 1，不是 0。
    let refused = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "ops": [
                {"kind": "setTrackName", "trackId": a.to_canonical_string(), "name": "828-X"},
                {"kind": "setParam", "lane": "TrackVolume", "value": -3.0}
            ]
        }),
    );
    assert_domain_error(
        &refused,
        "INVALID_PARAMETER_RANGE",
        "混合批缺顶层音轨必须拒绝",
    );
    assert_eq!(
        refused["error"]["data"]["reason"], "trackIdRequired",
        "{refused}"
    );
    assert_eq!(
        refused["error"]["data"]["opIndex"], 1,
        "op 下标必须是第一个回退形态的位置: {refused}"
    );
    assert_eq!(
        refused["error"]["data"]["requiredByKinds"],
        json!(["setParam"]),
        "{refused}"
    );
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒的调用不得改工程"
    );
}

/// T-FIX-831：8 小节每小节四音和弦可用 **8 条 op** 表达（上报人实测旧路径要 32 条
/// `add`），折算 tick 在回执 `data.addedNotes` 回显，合并后工程里真的多出 32 个音符。
///
/// 注入（实测红）：`parse_one` 的 `ADD_CHORD_KIND` 臂删掉 ⇒ 本判据红（未知 kind）；
/// `expand_clip_level_op` 的批量展开删掉 ⇒ 编译产出 0 条 op，合并后音符数不变，红。
#[test]
fn edit_notes_add_chord_eight_bars_of_four_note_chords_in_eight_ops() {
    let scratch = Scratch::new("add-chord-eight-bars");
    let (mut dispatcher, auth) = dispatcher();
    let (_path, _opened) = open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();
    let notes_before = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .and_then(|entry| entry.content.notes())
        .map_or(0, |notes| notes.len());

    // 8 小节 × 四音和弦（C 大调顺阶：C E G B / D F A C … 轮换只为让每组音高不同，
    // 折算 tick 的断言只看起点与音高序列本身）。
    let mut ops = Vec::new();
    for bar in 0..8u64 {
        let start = 7680 + bar * 3840;
        let root = 60 + (bar % 4) * 2;
        ops.push(json!({
            "kind": "addChord",
            "notes": [
                {"startTick": start, "pitch": root, "durationTicks": 3840},
                {"startTick": start, "pitch": root + 4, "durationTicks": 3840},
                {"startTick": start, "pitch": root + 7, "durationTicks": 3840},
                {"startTick": start, "pitch": root + 11, "durationTicks": 3840},
            ],
        }));
    }
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": ops,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    // 回执回显 32 条折算 tick：每小节 4 条同起点，按小节升序。
    let added = created["data"]["addedNotes"]
        .as_array()
        .expect("回执必须有 addedNotes 数组");
    assert_eq!(added.len(), 32, "8 小节 × 4 音 = 32 条: {created}");
    let starts: Vec<u64> = added
        .iter()
        .map(|note| note["startTick"].as_u64().expect("startTick"))
        .collect();
    let mut expected_starts = Vec::new();
    for bar in 0..8u64 {
        for _ in 0..4 {
            expected_starts.push(7680 + bar * 3840);
        }
    }
    assert_eq!(
        starts, expected_starts,
        "折算 tick 必须按小节升序: {created}"
    );
    let pitches: Vec<u64> = added
        .iter()
        .map(|note| note["pitch"].as_u64().expect("pitch"))
        .collect();
    let mut expected_pitches = Vec::new();
    for bar in 0..8u64 {
        let root = 60 + (bar % 4) * 2;
        expected_pitches.extend([root, root + 4, root + 7, root + 11]);
    }
    assert_eq!(
        pitches, expected_pitches,
        "音高序列必须与请求一致: {created}"
    );

    merge(&mut dispatcher, &auth, &created, "addChord eight bars");
    let notes_after = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .and_then(|entry| entry.content.notes())
        .map_or(0, |notes| notes.len());
    assert_eq!(
        notes_after,
        notes_before + 32,
        "合并后该片段必须恰好多 32 个音符"
    );
}

/// T-FIX-831：45 条旋律音符可用 **1 条** `addNotes` op 表达（上报人实测旧路径要 45 条
/// `add`），合并后工程里真的多出 45 个音符。
#[test]
fn edit_notes_add_notes_forty_five_note_melody_in_one_op() {
    let scratch = Scratch::new("add-notes-melody");
    let (mut dispatcher, auth) = dispatcher();
    let (_path, _opened) = open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let clip = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();
    let notes_before = project
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .and_then(|entry| entry.content.notes())
        .map_or(0, |notes| notes.len());

    let notes: Vec<Value> = (0..45u64)
        .map(|index| {
            json!({
                "startTick": 48000 + index * 480,
                "pitch": 60 + (index % 12),
                "durationTicks": 480,
            })
        })
        .collect();
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": [{ "kind": "addNotes", "notes": notes }],
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let added = created["data"]["addedNotes"]
        .as_array()
        .expect("回执必须有 addedNotes 数组");
    assert_eq!(added.len(), 45, "45 条旋律必须一次回显 45 条: {created}");
    assert_eq!(added[0]["startTick"], 48000, "首音起点: {created}");
    assert_eq!(
        added[44]["startTick"],
        48000 + 44 * 480,
        "末音起点: {created}"
    );

    merge(&mut dispatcher, &auth, &created, "addNotes melody");
    let notes_after = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .and_then(|entry| entry.content.notes())
        .map_or(0, |notes| notes.len());
    assert_eq!(
        notes_after,
        notes_before + 45,
        "合并后该片段必须恰好多 45 个音符"
    );
}

/// T-FIX-831：同和弦起点不齐 ⇒ 响亮报错并指明**哪组**（`data.opIndex` = 1，第 2 组），
/// 且整批不改工程。
#[test]
fn edit_notes_add_chord_misaligned_starts_names_the_group() {
    let scratch = Scratch::new("add-chord-misaligned");
    let (mut dispatcher, auth) = dispatcher();
    let (_path, _opened) = open(&scratch, &mut dispatcher, &auth);
    let track = macro_track(&dispatcher);
    let clip = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();
    let bytes_before = project_bytes(&dispatcher);
    let rejected = call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": [
                {"kind": "addChord", "notes": [
                    {"startTick": 7680, "pitch": 60, "durationTicks": 480},
                    {"startTick": 7680, "pitch": 64, "durationTicks": 480},
                ]},
                {"kind": "addChord", "notes": [
                    {"startTick": 960, "pitch": 60, "durationTicks": 480},
                    {"startTick": 1440, "pitch": 64, "durationTicks": 480},
                ]},
            ],
        }),
    );
    assert_domain_error(
        &rejected,
        "INVALID_PARAMETER_RANGE",
        "同组起点不齐必须响亮拒绝",
    );
    assert_eq!(
        rejected["error"]["data"]["reason"], "chordStartTickMismatch",
        "{rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["opIndex"], 1,
        "必须指明第 2 组: {rejected}"
    );
    assert_eq!(rejected["error"]["data"]["noteIndex"], 1, "{rejected}");
    assert_eq!(
        rejected["error"]["data"]["chordStartTick"], 960,
        "{rejected}"
    );
    assert_eq!(rejected["error"]["data"]["startTick"], 1440, "{rejected}");
    assert_eq!(
        project_bytes(&dispatcher),
        bytes_before,
        "被拒绝的调用不得改工程字节"
    );
}

// ---------------------------------------------------------------------------
// 判据：T-FIX-1157 —— `seed.trackCount=0` 建仅含 Master 轨的空工程
// ---------------------------------------------------------------------------

/// T-FIX-1157：`create:true + seed.trackCount=0` 后 query 只有 Master、clip_pool
/// 为空、placements 为 0；缺省工程仍有 Track 1 + Motif；`trackCount=0 + sampler`
/// 响亮拒绝（无种子轨可绑），且被拒的创建不在磁盘上留下工程文件。
#[test]
fn seed_track_count_zero_creates_a_master_only_project() {
    let scratch = Scratch::new("seed-zero-tracks");
    let (mut dispatcher, auth) = dispatcher();

    // ① 0 轨：create 响应与 query 都只认 Master。
    let empty_path = scratch.join("empty.yeban");
    let created = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": empty_path.display().to_string(),
            "create": true,
            "seed": { "trackCount": 0 },
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert_eq!(created["data"]["created"], true, "{created}");
    assert_eq!(created["data"]["project"]["trackCount"], 0, "{created}");
    assert_eq!(
        created["data"]["project"]["nonMasterTrackCount"], 0,
        "{created}"
    );
    assert_eq!(created["data"]["seed"]["trackCount"], 0, "{created}");
    assert_eq!(created["data"]["seed"]["clipPoolCount"], 0, "{created}");
    assert_eq!(created["data"]["seed"]["placementCount"], 0, "{created}");
    assert_eq!(created["data"]["seed"]["noteCount"], 0, "{created}");
    assert_eq!(created["data"]["seed"]["renderReady"], false, "{created}");

    let queried = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"] }),
    );
    assert_eq!(queried["status"], "success", "{queried}");
    let tracks = queried["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks 必须是对象");
    assert_eq!(tracks.len(), 1, "query 只有 Master: {queried}");
    let only = tracks.values().next().expect("唯一音轨");
    assert_eq!(only["kind"], "Master", "唯一音轨必须是 Master: {queried}");
    assert!(
        queried["data"]["project"]["clip_pool"]
            .as_object()
            .expect("clip_pool 必须是对象")
            .is_empty(),
        "clip_pool 必须为空: {queried}"
    );
    let placements: usize = tracks
        .values()
        .map(|track| track["clips"].as_object().map_or(0, |clips| clips.len()))
        .sum();
    assert_eq!(placements, 0, "placements 必须为 0: {queried}");

    let closed = call(&mut dispatcher, &auth, "yeban_close_project", json!({}));
    assert_eq!(closed["data"]["closed"], true, "{closed}");

    // ② 缺省：仍有 Track 1 + Motif。
    let default_path = scratch.join("default.yeban");
    let defaulted = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": default_path.display().to_string(),
            "create": true,
        }),
    );
    assert_eq!(defaulted["status"], "success", "{defaulted}");
    assert_eq!(defaulted["data"]["seed"]["trackCount"], 1, "{defaulted}");
    assert_eq!(defaulted["data"]["seed"]["noteCount"], 4, "{defaulted}");
    let queried_default = call(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"] }),
    );
    let default_tracks = queried_default["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks 必须是对象");
    assert_eq!(default_tracks.len(), 2, "缺省仍有 Master + Track 1");
    assert!(
        default_tracks
            .values()
            .any(|track| track["kind"] == "Midi" && track["name"] == "Track 1"),
        "缺省仍有 Track 1: {queried_default}"
    );
    assert!(
        queried_default["data"]["project"]["clip_pool"]
            .as_object()
            .expect("clip_pool 必须是对象")
            .values()
            .any(|entry| entry["name"] == "Motif" && entry["noteCount"] == 4),
        "缺省仍有 4 音符 Motif: {queried_default}"
    );

    let closed = call(&mut dispatcher, &auth, "yeban_close_project", json!({}));
    assert_eq!(closed["data"]["closed"], true, "{closed}");

    // ③ 0 轨 + sampler：响亮拒绝，不落盘。
    let rejected_path = scratch.join("rejected.yeban");
    let rejected = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": rejected_path.display().to_string(),
            "create": true,
            "seed": { "trackCount": 0, "sampler": "some/library.sfz" },
        }),
    );
    assert_domain_error(
        &rejected,
        "INVALID_PARAMETER_RANGE",
        "0 轨 + sampler 必须被拒",
    );
    assert!(
        rejected["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("无种子轨可绑")),
        "拒绝文案必须点名无种子轨可绑: {rejected}"
    );
    assert!(
        !rejected_path.exists(),
        "被拒的创建不得在磁盘上留下工程文件"
    );
}
