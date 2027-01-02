//! T-FIX-2021013 / ISS-MYBMOICH-FF2C5A:
//! GUI stem export with open proposals must disclose count/IDs + main-branch-only
//! in the window receipt, toast and `stems-manifest.json`, and must not warn
//! when no proposal is pending.

#![cfg(feature = "in-process-mcp")]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Value, json};
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::YebanProjectV1;
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<MainWindow>;

struct SharedFolderPicker {
    dir: Rc<RefCell<PathBuf>>,
}

impl FilePicker for SharedFolderPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
    fn choose_folder(&self, _request: &PickerRequest) -> Option<PathBuf> {
        Some(self.dir.borrow().clone())
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021013-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn tool_call(dispatcher: &mut Dispatcher, auth: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc":"2.0","id":"t","method":"tools/call",
        "params":{"name":tool,"arguments":arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    assert_eq!(outcome.error_code(), None, "{tool}: {outcome:?}");
    let result = outcome
        .response
        .and_then(|response| response.result)
        .expect("tool result");
    assert_eq!(result["status"], json!("success"), "{tool}: {result}");
    result.get("data").cloned().unwrap_or(result)
}

/// 用真实 MCP domain 生成 3 条 open 提案（含 SetTrackMute=true）并编码提案段。
fn three_open_proposals(project: &YebanProjectV1, tag: &str) -> (Vec<String>, Vec<u8>) {
    let path = scratch_dir(tag).join("pending.yeban");
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets_and_proposals(
            path,
            project.clone(),
            false,
            demo_project_assets(),
            None,
        )
        .expect("open fixture domain");
    let tracks: Vec<String> = project
        .tracks
        .values()
        .filter(|track| track.kind != yeban_model::TrackKind::Master)
        .take(3)
        .map(|track| track.id.to_canonical_string())
        .collect();
    assert_eq!(tracks.len(), 3, "demo project needs 3 non-master tracks");
    let mut ids = Vec::new();
    for track in &tracks {
        let data = tool_call(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": track,
                "autoMerge": false,
                "ops": [{ "kind": "setTrackMute", "trackId": track, "value": true }],
            }),
        );
        ids.push(
            data["proposal"]["proposalId"]
                .as_str()
                .unwrap_or_else(|| panic!("proposalId missing: {data}"))
                .to_owned(),
        );
    }
    let rows = dispatcher.domain().open_proposal_rows();
    assert_eq!(rows.len(), 3, "3 open proposals in fixture");
    let segment = dispatcher
        .domain()
        .proposals_segment()
        .expect("encode proposals")
        .expect("proposals segment present");
    (ids, segment)
}

fn receipt_quoted_field(receipt: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = receipt.find(&needle)? + needle.len();
    let tail = &receipt[start..];
    let end = tail.find('"')?;
    Some(tail[..end].to_owned())
}

fn read_manifest(dir: &Path) -> Value {
    let text = std::fs::read_to_string(dir.join("stems-manifest.json")).expect("read manifest");
    serde_json::from_str(&text).expect("parse manifest")
}

fn boot_with_proposals(
    project: &YebanProjectV1,
    out: Rc<RefCell<PathBuf>>,
    proposals: Option<Vec<u8>>,
) -> (Port, Rc<UndoPort>) {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open("t20270102_tfix_2021013", "ui-test", project.clone(), 1)
        .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    undo.replace_proposals(proposals);
    let picker = Rc::new(SharedFolderPicker { dir: out });
    let _midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::clone(&picker) as Rc<dyn FilePicker>,
    );
    let engine = Rc::new(RefCell::new(yeban_app::engine_host::EngineHost::new()));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(project).expect("live view"),
    ));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        picker as Rc<dyn FilePicker>,
    );
    (port, undo)
}

#[test]
fn gui_stems_export_pending_disclosure_and_clean_control() {
    let out1 = scratch_dir("with-pending");
    let out2 = scratch_dir("no-pending");
    let project = demo_project();
    let (proposal_ids, segment) = three_open_proposals(&project, "proposal-fixture");
    let out = Rc::new(RefCell::new(out1.clone()));
    let (port, undo) = boot_with_proposals(&project, Rc::clone(&out), Some(segment));
    let ui = port.ui();

    ui.invoke_command_execute("export-stems".into());
    let inflight_status = ui.get_module_status_text().to_string();
    assert!(
        inflight_status.contains("3 条未合并提案"),
        "preflight status: {inflight_status}"
    );
    assert!(
        inflight_status.contains("仅导出主分支"),
        "preflight status: {inflight_status}"
    );
    assert!(host::wait_for_pending_export(), "join pending stems worker");
    assert!(host::apply_stems_export_outcome(ui), "drain stems outcome");

    let receipt = ui.get_module_status().to_string();
    assert!(
        receipt.contains("pending_proposals=3"),
        "receipt count: {receipt}"
    );
    for id in &proposal_ids {
        assert!(
            receipt.contains(id),
            "receipt must name pending proposal {id}: {receipt}"
        );
    }
    let receipt_warning =
        receipt_quoted_field(&receipt, "pending_warning").expect("receipt pending_warning");
    assert!(
        receipt_warning.contains("3 条未合并提案"),
        "{receipt_warning}"
    );
    assert!(
        receipt_warning.contains("仅导出主分支"),
        "{receipt_warning}"
    );

    let status_text = ui.get_module_status_text().to_string();
    assert!(
        status_text.contains("3 条未合并提案"),
        "status: {status_text}"
    );
    assert!(
        status_text.contains("仅导出主分支"),
        "status: {status_text}"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(toast.contains("3 条未合并提案"), "toast: {toast}");
    assert!(toast.contains("仅导出主分支"), "toast: {toast}");

    let manifest = read_manifest(&out1);
    assert_eq!(
        manifest["partial"],
        json!(false),
        "export success not partial"
    );
    assert_eq!(
        manifest["pendingProposals"]["count"],
        json!(3),
        "{manifest}"
    );
    let manifest_ids: Vec<String> = manifest["pendingProposals"]["proposalIds"]
        .as_array()
        .expect("manifest pending ids")
        .iter()
        .map(|value| value.as_str().expect("id string").to_owned())
        .collect();
    assert_eq!(manifest_ids, proposal_ids, "IDs must match shared segment");
    let warnings = manifest["warnings"].as_array().expect("manifest warnings");
    let pending_warning = warnings
        .iter()
        .find(|warning| warning["kind"] == json!("pendingProposals"))
        .expect("pending warning in manifest");
    assert_eq!(pending_warning["code"], json!("pendingProposals"));
    assert_eq!(pending_warning["count"], json!(3));
    assert_eq!(pending_warning["blocking"], json!(false));
    assert_eq!(
        pending_warning["message"],
        json!(receipt_warning),
        "manifest warning message must equal window receipt disclosure"
    );
    assert!(
        manifest["stems"]
            .as_array()
            .is_some_and(|stems| !stems.is_empty()),
        "main branch stems still exported"
    );

    // Phase 2: no pending proposals -> no false positive anywhere.
    undo.replace_proposals(None);
    *out.borrow_mut() = out2.clone();
    ui.invoke_command_execute("export-stems".into());
    assert!(host::wait_for_pending_export(), "join clean worker");
    assert!(host::apply_stems_export_outcome(ui), "drain clean outcome");
    let clean_receipt = ui.get_module_status().to_string();
    assert!(
        !clean_receipt.contains("pending_proposals="),
        "{clean_receipt}"
    );
    assert!(clean_receipt.contains("outcome=ok"), "{clean_receipt}");
    let clean_status = ui.get_module_status_text().to_string();
    assert!(!clean_status.contains("未合并提案"), "{clean_status}");
    let clean_toast = ui.get_toast_message().to_string();
    assert!(!clean_toast.contains("未合并提案"), "{clean_toast}");
    let clean_manifest = read_manifest(&out2);
    assert!(
        clean_manifest.get("pendingProposals").is_none(),
        "{clean_manifest}"
    );
    assert!(
        !clean_manifest
            .get("warnings")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|warning| {
                warning["kind"] == json!("pendingProposals")
                    || warning["code"] == json!("pendingProposals")
            })),
        "clean manifest must not carry pending warning: {clean_manifest}"
    );
}
