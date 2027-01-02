//! T-FIX-2020873 / ISS-MYB07SLE-BFA2B6:
//! GUI `--open <file>`（含 `--enable-mcp-http` 挂载占位样本的启动形态）打开含已落盘
//! pending 提案的工程时，必须恢复提案并保持抽屉/查询口径一致；普通主分支编辑后保存
//! 不得删掉容器里的 `proposals.json`，重开后待审提案仍在。
//!
//! 旧缺陷：`--open` 改为占位样本建窗 + 后台换入真实工程后，`UndoPort` 的 Authority
//! 分支在 `open_project_session` 里把 `proposals.json` 传成了 `None`，真实工程落盘
//! pending 被静默丢弃，随后保存把容器中的 `proposals.json` 删除，提案永久丢失。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270102_tfix_2020873_open_restores_pending_proposals`

#![cfg(feature = "in-process-mcp")]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Value, json};
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, OpenProjectAfter, PortOpenProject};
use yeban_app::mcp_mount::{
    InProcessMcp, ProjectAuthorityHandle, SessionSource, local_project_authority,
};
use yeban_app::open::{gui_open_options, open_project_document_file, pending_proposal_count};
use yeban_app::proposals::ProposalSource;
use yeban_app::save::save_archive_file;
use yeban_app::save_action::{SaveOutcome, SaveRequest, dispatch_save};
use yeban_app::scene::DemoScene;
use yeban_app::undo::UndoPort;
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{Op, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020873-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("open_pending.yeban")
}

fn tr(data: &Value) -> Value {
    data.get("data").cloned().unwrap_or_else(|| data.clone())
}

/// 用全部支持的运行面工具拿数据（Dispatcher 与 HTTP 响应同一条 JSON 工具结果）。
fn run_tool(
    dispatcher: &mut Dispatcher,
    authorization: &str,
    tool: &str,
    arguments: Value,
) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "test",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(authorization), &line);
    assert_eq!(outcome.error_code(), None, "{tool}: {outcome:?}");
    let result = outcome
        .response
        .and_then(|response| response.result)
        .expect("tool result");
    assert_eq!(result["status"], json!("success"), "{tool}: {result}");
    tr(&result)
}

fn mcp_call(mount: &InProcessMcp, tool: &str, arguments: Value) -> Value {
    let body = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let mut stream = TcpStream::connect(mount.address()).expect("connect loopback MCP");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("set read timeout");
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        mount.address().port(),
        mount.token().expose(),
        body.len(),
        body,
    );
    stream
        .write_all(request.as_bytes())
        .expect("write HTTP request");
    stream.flush().expect("flush HTTP request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("read HTTP response");
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "MCP {tool} HTTP status must be 200: {response}"
    );
    let (_, payload) = response.split_once("\r\n\r\n").expect("HTTP body split");
    let envelope: Value = serde_json::from_str(payload).expect("HTTP JSON-RPC body");
    assert!(envelope.get("error").is_none(), "MCP {tool}: {envelope}");
    let result = &envelope["result"];
    assert_eq!(
        result["status"],
        json!("success"),
        "MCP {tool} must succeed: {result}"
    );
    tr(result)
}

fn non_master_track_id(project: &YebanProjectV1) -> String {
    project
        .tracks
        .values()
        .find(|track| track.kind != yeban_model::TrackKind::Master)
        .map(|track| track.id.to_canonical_string())
        .expect("fixture has a non-master track")
}

/// 落一个含 pending `setTrackName` 提案的真实 `.yeban` 文件，返回 (proposalId, trackId)。
fn write_project_with_pending(path: &Path) -> (String, String) {
    let project = filled_project();
    let track_id = non_master_track_id(&project);
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets_and_proposals(
            path.to_path_buf(),
            project,
            false,
            filled_project_assets(),
            None,
        )
        .expect("inject fixture project");
    let data = run_tool(
        &mut dispatcher,
        &authorization,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": false,
            "ops": [{ "kind": "setTrackName", "trackId": track_id, "name": "SavedPending2" }],
        }),
    );
    let proposal_id = data["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {data}"))
        .to_owned();
    let domain = dispatcher.domain();
    let rows = domain.open_proposal_rows();
    assert_eq!(rows.len(), 1, "one pending proposal in fixture");
    let main = domain.active_project().expect("active project").clone();
    let segment = domain
        .proposals_segment()
        .expect("encode proposals")
        .expect("proposals segment present");
    save_archive_file(
        &ProjectArchive {
            project: main,
            history_dag: Vec::new(),
            proposals: Some(segment),
            assets: filled_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        },
        path,
    )
    .expect("write fixture container");
    // 前提核对：独立读盘/独立 MCP 口径能读到这条 pending。
    let archive = open_project_document_file(path, &gui_open_options())
        .expect("reopen fixture independently")
        .archive;
    assert_eq!(
        pending_proposal_count(archive.proposals.as_deref()),
        1,
        "fixture must persist one pending proposal on disk"
    );
    (proposal_id, track_id)
}

fn edit_title(port: &UndoPort, new_title: &str) {
    let old_title = port
        .with_project(|project| project.title.clone())
        .expect("active project");
    port.commit_ops(
        yeban_model::project::now_unix_ms(),
        "edit title",
        vec![Op::SetTitle {
            old_title,
            new_title: new_title.to_owned(),
        }],
    )
    .expect("commit main-branch edit");
}

fn assert_saved_with_proposals(path: &Path, proposal_id: &str, expected_title: &str) {
    let raw = std::fs::read(path).expect("read saved container bytes");
    assert!(
        raw.windows(b"proposals.json".len())
            .any(|window| window == b"proposals.json"),
        "saving after a main-branch edit must keep proposals.json in the container"
    );
    let archive = open_project_document_file(path, &gui_open_options())
        .expect("reopen saved container")
        .archive;
    assert_eq!(
        pending_proposal_count(archive.proposals.as_deref()),
        1,
        "saved container must still carry the pending proposal"
    );
    let segment = archive.proposals.as_deref().expect("proposals segment");
    assert!(
        std::str::from_utf8(segment)
            .expect("utf8 proposals")
            .contains(proposal_id),
        "saved proposals.json must keep proposal {proposal_id}: {}",
        String::from_utf8_lossy(segment)
    );
    assert_eq!(
        archive.project.title, expected_title,
        "the main-branch edit must be saved as well"
    );
}

#[test]
fn open_with_http_mount_restores_persisted_pending_and_save_keeps_proposals_json() {
    let path = scratch_path("http");
    let (proposal_id, _track_id) = write_project_with_pending(&path);
    let title_after_edit = "DropSaveTitle";

    // 还原 `yeban-app --enable-mcp-http --open <file>` 启动：先以占位样本挂载进程内
    // MCP（此时 loaded 是占位，proposals=None），后台装载完成后再换入真实工程。
    let placeholder = filled_project();
    let mount = InProcessMcp::start_for_project(
        true,
        placeholder.clone(),
        SessionSource::InMemory(PathBuf::from("sample:default")),
        filled_project_assets(),
    )
    .expect("start embedded MCP")
    .expect("MCP requested");
    let authority = mount.project_authority();
    let port = Rc::new(UndoPort::from_authority(authority.clone()));

    let view = ViewState::from_project(&placeholder).expect("placeholder view");
    let scene = DemoScene::from_view(&view);
    let window = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let after: OpenProjectAfter = Rc::new(|_, _, _| Ok(()));
    let runtime = PortOpenProject {
        port: Rc::clone(&port),
        production: None,
        quanta: 0,
        after,
    };
    let archive = open_project_document_file(&path, &gui_open_options())
        .expect("load --open document")
        .archive;
    assert_eq!(pending_proposal_count(archive.proposals.as_deref()), 1);
    runtime
        .open_archive_runtime(
            window.ui(),
            &path.display().to_string(),
            archive,
            path.parent(),
            Some(&path),
        )
        .expect("startup open archive switch");

    // 1) GUI 进程内 MCP 口径：pending 计数/落盘/ID 与单独读盘一致，list openCount=1。
    let query = mcp_call(
        &mount,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    assert_eq!(
        query["pendingProposals"]["count"],
        json!(1),
        "GUI --open must not drop persisted pending: {query}"
    );
    assert_eq!(query["pendingProposals"]["persisted"], json!(true));
    assert!(
        query["pendingProposals"]["proposalIds"]
            .as_array()
            .expect("proposalIds")
            .iter()
            .any(|id| id == &json!(proposal_id)),
        "pending proposal id must be disclosed: {query}"
    );
    let listed = mcp_call(&mount, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(1), "{listed}");
    let rows = ProposalSource::from_authority(&authority).rows();
    assert_eq!(
        rows.len(),
        1,
        "proposal drawer must show the restored pending"
    );
    assert_eq!(rows[0].id, proposal_id);

    // 2) 主分支编辑后按 GUI 保存入口（权威会话保存）落盘：提案段必须仍在盘上。
    edit_title(&port, title_after_edit);
    let request = SaveRequest::new(
        path.clone(),
        port.with_project(|project| project.clone())
            .expect("active project"),
    );
    let outcome = dispatch_save(&request, Some(&authority), None);
    match &outcome {
        SaveOutcome::Saved { by_authority, .. } => {
            assert!(*by_authority, "authority save expected: {outcome:?}");
        }
        other => panic!("save must succeed for opened project: {other:?}"),
    }
    assert_saved_with_proposals(&path, &proposal_id, title_after_edit);

    // 3) 独立 yeban-mcp 口径重开：pending 仍为 1。
    let reopened = open_project_document_file(&path, &gui_open_options())
        .expect("reopen after save")
        .archive;
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut independent = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    independent
        .domain_mut()
        .open_in_memory_with_assets_and_proposals(
            path.clone(),
            reopened.project,
            false,
            reopened.assets,
            reopened.proposals.as_deref(),
        )
        .expect("independent reopen");
    let query = run_tool(
        &mut independent,
        &authorization,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    assert_eq!(query["pendingProposals"]["count"], json!(1), "{query}");
    let listed = run_tool(
        &mut independent,
        &authorization,
        "yeban_list_proposals",
        json!({}),
    );
    assert_eq!(listed["openCount"], json!(1), "{listed}");

    let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
}

#[test]
fn open_without_http_mount_restores_persisted_pending_and_save_keeps_proposals_json() {
    let path = scratch_path("local");
    let (proposal_id, _track_id) = write_project_with_pending(&path);
    let title_after_edit = "DropSaveTitleLocal";

    // 还原未请求 MCP HTTP 时的 `--open` 启动：占位本地权威 + 后台换入真实工程。
    let placeholder = filled_project();
    let authority: ProjectAuthorityHandle = local_project_authority(
        &placeholder,
        &SessionSource::InMemory(PathBuf::from("sample:default")),
        filled_project_assets(),
        None,
    )
    .expect("local placeholder authority");
    let port = Rc::new(UndoPort::from_authority(authority.clone()));
    let archive = open_project_document_file(&path, &gui_open_options())
        .expect("load --open document")
        .archive;
    assert_eq!(pending_proposal_count(archive.proposals.as_deref()), 1);
    port.open_project_session(
        path.display().to_string(),
        Some(&path),
        archive.project,
        archive.assets,
        &archive.history_dag,
        archive.proposals.as_deref(),
        yeban_model::project::now_unix_ms(),
    )
    .expect("switch placeholder session to opened archive");
    port.replace_proposals(archive.proposals);

    let rows = ProposalSource::from_authority(&authority).rows();
    assert_eq!(
        rows.len(),
        1,
        "proposal drawer must show the restored pending"
    );
    assert_eq!(rows[0].id, proposal_id);
    let segment = authority
        .proposals_segment()
        .expect("encode proposals")
        .expect("authority proposals segment present");
    assert_eq!(pending_proposal_count(Some(&segment)), 1);

    edit_title(&port, title_after_edit);
    let request = SaveRequest::new(
        path.clone(),
        port.with_project(|project| project.clone())
            .expect("active project"),
    );
    let outcome = dispatch_save(&request, Some(&authority), None);
    assert!(
        matches!(
            outcome,
            SaveOutcome::Saved {
                by_authority: true,
                ..
            }
        ),
        "authority save expected: {outcome:?}"
    );
    assert_saved_with_proposals(&path, &proposal_id, title_after_edit);

    let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
}
