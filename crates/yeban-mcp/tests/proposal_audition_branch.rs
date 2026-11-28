//! **盲听提案分支读口**（T-FIX-259，`[ARCH-RT-005]` 的领域一半）：
//! `domain::proposal_project_after` 的干跑形态判据。
//!
//! ## 这一格钉什么
//!
//! 宿主的盲听键（`[` / `]`）把"合并这条提案**之后**的工程"当第二分支喂给引擎
//! （经 `ProposalSource::audition_branch` → `ProjectAuthorityHandle::proposal_project_after`）。
//! 领域这一半的承诺有三条，本文件逐条见证：
//!
//! | # | 承诺 | 用例 |
//! | :--- | :--- | :--- |
//! | 1 | **只读**：调用前后工程摘要 / 提交数 / 头 / 施加修订号 / 未合并清单**一位不动** | [`the_dryrun_read_leaves_every_reading_untouched`] |
//! | 2 | **与真合并同一套施加机制**：干跑返回的工程与 `yeban_merge_proposal` 真落后的工程**摘要相同**（同一段提案、同一条施加链） | [`the_dryrun_digest_matches_a_real_merge`] |
//! | 3 | **拒绝与工具面逐字同码**：非法身份 / 不存在的提案，`Fault` 的契约码与 `yeban_merge_proposal` 对同一输入报的码相同 | [`the_dryrun_refuses_the_ids_the_tool_refuses`] |
//!
//! ⚠ 判据 2 是"同一套机制"的**最强读数**：它不需要两个实现各自的单元对照 ——
//! 干跑与真合并跑**同一条** `Plan::project_after` / `simulate_merge` 路径
//! （源码层由 `crates/yeban-app/tests/audition_wiring.rs` 的契约⑤钉住只有一个构造点），
//! 因此"听到的分支"与"将来采纳的分支"不可能漂移。
//!
//! `Ok(None)` 口径（提案不含工程改动 ⇒ 盲听没有可对比的第二分支）在现有工具面
//! 造不出来（`yeban_propose_section` 至少落一个段落），如实不强测 —— 恢复口与
//! 文档见 `domain::proposal_project_after` 的注释。

use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_mcp::Dispatcher;
use yeban_mcp::domain::proposal_project_after;
use yeban_mcp::domain::store;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

/// 一个只含确定性命名字段的临时目录（真开工程要落盘路径）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-audition-branch-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn path(&self) -> String {
        self.dir.join("song.yeban").display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fresh_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

/// 走真实 `tools/call` 管线，返回成功调用的 `data`。
fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "audition-branch",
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
    let full = response.result.expect("必须有 result");
    assert_eq!(full["status"], "success", "{name} 工具层失败: {full}");
    full["data"].clone()
}

/// 带内领域失败的错误码原文（与契约 enum 同一字符串）。
fn tool_error_code(
    dispatcher: &mut Dispatcher,
    auth: &str,
    name: &str,
    arguments: Value,
) -> String {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "audition-branch",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    let full = response.result.expect("带内失败也有 result");
    assert_eq!(full["status"], "error", "{name} 应当带内失败: {full}");
    full["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{name} 缺错误码: {full}"))
        .to_owned()
}

/// 从 `yeban_propose_section` 造一条真提案（走工具面，与产品同一条路）。
fn propose(dispatcher: &mut Dispatcher, auth: &str, name: &str) -> String {
    let data = call(
        dispatcher,
        auth,
        "yeban_propose_section",
        json!({
            "sectionName": name,
            "stylePreset": "pop",
            "materialSource": "theory",
            "bars": 2,
        }),
    );
    data["proposal"]["proposalId"]
        .as_str()
        .expect("提案必须带 proposalId")
        .to_owned()
}

/// 领域的**全量**可变读数（判据用它证明"一位都没动"）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Readings {
    digest: Option<String>,
    commits: usize,
    head: Option<String>,
    revision: u64,
    open: Vec<String>,
}

fn read(dispatcher: &Dispatcher) -> Readings {
    let domain = dispatcher.domain();
    Readings {
        digest: domain.project_digest(),
        commits: domain.commit_count(),
        head: domain.active_head().map(|id| id.to_canonical_string()),
        revision: domain.apply_revision(),
        open: domain
            .open_proposals()
            .iter()
            .map(|record| record.id.to_canonical_string())
            .collect(),
    }
}

/// 装配：真开工程 + 一条真提案（判据 1/2/3 共用）。
fn session_with_proposal(tag: &str) -> (Dispatcher, String, Scratch, String) {
    let scratch = Scratch::new(tag);
    let (mut dispatcher, auth) = fresh_dispatcher();
    call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": scratch.path(),
            "create": true,
            "title": "盲听分支判据工程",
        }),
    );
    let id = propose(&mut dispatcher, &auth, "Verse");
    (dispatcher, auth, scratch, id)
}

/// **判据 1**：干跑读口是**纯只读**——所有可变读数一位不动。
#[test]
fn the_dryrun_read_leaves_every_reading_untouched() {
    let (dispatcher, _auth, _scratch, id) = session_with_proposal("dryrun-readonly");
    let before = read(&dispatcher);
    let dry = proposal_project_after(dispatcher.domain(), &id)
        .expect("真提案的干跑必须成功")
        .expect("含工程改动的提案必须有干跑产物");
    let after = read(&dispatcher);
    assert_eq!(
        before, after,
        "干跑读口不得推进任何可变读数（工程 / 提交 / 头 / 修订号 / 提案清单）"
    );
    // 干跑产物**有内容**：与主线工程摘要不同（这条提案真的改了工程）。
    let main_digest = dispatcher.domain().project_digest().expect("有活跃工程");
    let dry_bytes = store::serialize_project(&dry).expect("干跑产物的序列化不该失败");
    assert_ne!(
        main_digest,
        store::digest_of(dry_bytes.as_bytes()),
        "干跑产物必须与主线不同（否则盲听没有可对比的第二分支）"
    );
}

/// **判据 2**：干跑产物与**真合并**落在同一摘要（同一套施加机制的最强读数）。
#[test]
fn the_dryrun_digest_matches_a_real_merge() {
    let (mut dispatcher, auth, _scratch, id) = session_with_proposal("dryrun-eq-real");
    let dry = proposal_project_after(dispatcher.domain(), &id)
        .expect("真提案的干跑必须成功")
        .expect("含工程改动的提案必须有干跑产物");
    let dry_digest = store::digest_of(
        store::serialize_project(&dry)
            .expect("干跑产物的序列化不该失败")
            .as_bytes(),
    );
    // 真合并：走工具面（与用户「采纳」同一条链）。
    call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": id, "commitMessage": "adopt"}),
    );
    let merged_digest = dispatcher
        .domain()
        .project_digest()
        .expect("合并之后必须有活跃工程");
    assert_eq!(
        dry_digest, merged_digest,
        "盲听听到的分支（干跑）必须与将来采纳的分支（真合并）摘要相同 —— \
         两者跑的是同一条 Plan::project_after / simulate_merge 路径"
    );
}

/// **判据 3**：非法 / 不存在的身份，干跑的 `Fault` 码与工具面**逐字同码**。
#[test]
fn the_dryrun_refuses_the_ids_the_tool_refuses() {
    let (mut dispatcher, auth, _scratch, _id) = session_with_proposal("dryrun-refusals");
    let cases: [(&str, String); 2] = [
        ("非法身份", "not-a-ulid".to_owned()),
        (
            "不存在的提案",
            // 现场造一个**合法但从未注册**的身份（真实工具路径对"不存在"的拒绝口径）。
            EntityId::new().to_canonical_string(),
        ),
    ];
    for (label, bad_id) in cases {
        let dry =
            proposal_project_after(dispatcher.domain(), &bad_id).expect_err("{label} 必须被拒");
        let dry_code = match dry {
            yeban_mcp::domain::error::Fault::Domain { code, .. } => code.as_str().to_owned(),
            other => panic!("{label} 必须是领域拒绝（带契约码），实际 {other:?}"),
        };
        let tool_code = tool_error_code(
            &mut dispatcher,
            &auth,
            "yeban_merge_proposal",
            json!({"proposalId": bad_id, "commitMessage": "adopt"}),
        );
        assert_eq!(
            dry_code, tool_code,
            "{label}：干跑读口的拒绝码必须与工具面逐字相同（同一张嘴）"
        );
    }
}
