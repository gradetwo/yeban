//! T-FIX-2021319 / ISS-MYCBV653-07FD5C: MCP 保存的 freeze/unfreeze
//! pending 提案在普通 GUI 打开（未请求 MCP HTTP 监听）时必须可见且
//! 可采纳/放弃。本地权威（不监听、不发布令牌）接管提案抽屉来源后，
//! 落盘提案段里的 freeze 提案应出现在抽屉行里，采纳后轨道冻结、
//! 放弃后轨道不变，且两条路径都清空 pending。
//!
//! Run with:
//! `cargo test -p yeban-app --test t20270102_tfix_2021319_local_authority_pending_freeze`

#![cfg(feature = "in-process-mcp")]

use std::path::PathBuf;

use yeban_app::mcp_mount::{SessionSource, local_project_authority};
use yeban_app::proposals::{ProposalDecision, ProposalSource};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::YebanProjectV1;
use yeban_model::samples::{filled_project, filled_project_assets};

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021319-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("pending_freeze.yeban")
}

fn non_master_track_id(project: &YebanProjectV1) -> String {
    project
        .tracks
        .values()
        .find(|track| track.kind != yeban_model::TrackKind::Master)
        .map(|track| track.id.to_canonical_string())
        .expect("fixture has a non-master track")
}

/// 用 MCP 工具面在工程上建一条 `autoMerge:false` 的 freeze pending 提案，
/// 返回 (主分支工程, 落盘提案段字节, proposalId, trackId)。
fn persisted_freeze_pending(tag: &str) -> (YebanProjectV1, Vec<u8>, String, String) {
    let project = filled_project();
    let track_id = non_master_track_id(&project);
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets_and_proposals(
            scratch_path(tag),
            project,
            false,
            filled_project_assets(),
            None,
        )
        .expect("inject fixture project");
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "yeban_freeze_track",
            "arguments": { "trackId": track_id, "autoMerge": false, "includeOps": true },
        },
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(authorization.as_str()), &line);
    assert_eq!(outcome.error_code(), None, "freeze call: {outcome:?}");
    let result = outcome
        .response
        .and_then(|response| response.result)
        .expect("freeze result");
    assert_eq!(
        result["status"],
        serde_json::json!("success"),
        "freeze pending must succeed: {result}"
    );
    let domain = dispatcher.domain();
    let rows = domain.open_proposal_rows();
    assert_eq!(rows.len(), 1, "one pending freeze proposal");
    assert_eq!(rows[0].kind, "freeze");
    let proposal_id = rows[0].id.clone();
    let main = domain.active_project().expect("active project").clone();
    assert!(
        !main
            .tracks
            .values()
            .find(|track| track.id.to_canonical_string() == track_id)
            .expect("track")
            .is_frozen(),
        "pending freeze must not change main branch"
    );
    let segment = domain
        .proposals_segment()
        .expect("segment encode")
        .expect("persisted segment present");
    (main, segment, proposal_id, track_id)
}

fn local_source(
    tag: &str,
    project: &YebanProjectV1,
    segment: &[u8],
) -> (yeban_app::mcp_mount::ProjectAuthorityHandle, ProposalSource) {
    let authority = local_project_authority(
        project,
        &SessionSource::WritableFile(scratch_path(tag)),
        filled_project_assets(),
        Some(segment),
    )
    .expect("local authority from persisted segment");
    let source = ProposalSource::from_authority(&authority);
    (authority, source)
}

#[test]
fn persisted_freeze_pending_is_visible_and_mergeable_without_http_mount() {
    let (project, segment, proposal_id, track_id) = persisted_freeze_pending("merge");
    let (authority, source) = local_source("merge", &project, &segment);

    assert!(source.has_source(), "local authority is a proposal source");
    let rows = source.rows();
    assert_eq!(
        rows.len(),
        1,
        "drawer must show the persisted pending freeze"
    );
    assert_eq!(rows[0].id, proposal_id);
    assert_eq!(rows[0].kind, "freeze");
    assert!(rows[0].op_count > 0);

    source
        .resolve(&ProposalDecision::Merge { id: proposal_id })
        .expect("accept persisted freeze proposal");
    assert!(source.rows().is_empty(), "pending cleared after accept");
    let merged = authority.project().expect("authority project");
    assert!(
        merged
            .tracks
            .values()
            .find(|track| track.id.to_canonical_string() == track_id)
            .expect("track")
            .is_frozen(),
        "accepting the freeze proposal freezes the track"
    );
    assert!(
        authority
            .proposals_segment()
            .expect("segment encode")
            .is_none(),
        "no open proposals remain to persist"
    );
}

#[test]
fn persisted_freeze_pending_is_rejectable_without_http_mount() {
    let (project, segment, proposal_id, track_id) = persisted_freeze_pending("reject");
    let (authority, source) = local_source("reject", &project, &segment);

    assert_eq!(source.rows().len(), 1);
    source
        .resolve(&ProposalDecision::Reject { id: proposal_id })
        .expect("reject persisted freeze proposal");
    assert!(source.rows().is_empty(), "pending cleared after reject");
    let after = authority.project().expect("authority project");
    assert!(
        !after
            .tracks
            .values()
            .find(|track| track.id.to_canonical_string() == track_id)
            .expect("track")
            .is_frozen(),
        "rejecting the freeze proposal leaves the track unfrozen"
    );
}
