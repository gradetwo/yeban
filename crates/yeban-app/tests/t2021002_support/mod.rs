//! T-FIX-2021002 回归判据共享夹具：真实容器写入（带/不带 `proposals.json`）、
//! 自动保存 tick、恢复打开与保存请求构造。每个判据文件单独进程运行，
//! 因为 LivePort 的 Tier-1 测试平台是进程级单例。

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_app::autosave;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::dirty_guard;
use yeban_app::host::{self, OpenProjectAfter, PortOpenProject};
use yeban_app::open::{gui_open_options, open_project_document_file, pending_proposal_count};
use yeban_app::save::save_archive_file;
use yeban_app::save_action::SaveRequest;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{Op, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

pub fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021002-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn tr(data: &Value) -> Value {
    data.get("data").cloned().unwrap_or_else(|| data.clone())
}

fn non_master_track_id(project: &YebanProjectV1) -> String {
    project
        .tracks
        .values()
        .find(|track| track.kind != yeban_model::TrackKind::Master)
        .map(|track| track.id.to_canonical_string())
        .expect("fixture has a non-master track")
}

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

/// 落一个真实 `.yeban`：主分支标题可指定，可选带 `proposals` 条 open 提案。
pub fn write_fixture(
    path: &Path,
    title: &str,
    proposals: usize,
) -> (YebanProjectV1, Option<Vec<u8>>, Vec<String>) {
    let mut project = filled_project();
    project.title = title.to_owned();
    let track_id = non_master_track_id(&project);
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets_and_proposals(
            path.to_path_buf(),
            project.clone(),
            false,
            filled_project_assets(),
            None,
        )
        .expect("inject fixture project");
    let mut proposal_ids = Vec::new();
    for index in 0..proposals {
        let data = run_tool(
            &mut dispatcher,
            &authorization,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "autoMerge": false,
                "ops": [{
                    "kind": "setTrackName",
                    "trackId": track_id,
                    "name": format!("Pending{index}")
                }],
            }),
        );
        proposal_ids.push(
            data["proposal"]["proposalId"]
                .as_str()
                .unwrap_or_else(|| panic!("proposalId missing: {data}"))
                .to_owned(),
        );
    }
    let main = dispatcher
        .domain()
        .active_project()
        .expect("active project")
        .clone();
    let segment = if proposals == 0 {
        None
    } else {
        let rows = dispatcher.domain().open_proposal_rows();
        assert_eq!(rows.len(), proposals, "fixture open proposal count");
        dispatcher
            .domain()
            .proposals_segment()
            .expect("encode proposals")
    };
    save_archive_file(
        &ProjectArchive {
            project: main.clone(),
            history_dag: Vec::new(),
            proposals: segment.clone(),
            assets: filled_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        },
        path,
    )
    .expect("write fixture container");
    assert_eq!(
        pending_proposal_count(segment.as_deref()),
        proposals,
        "fixture must persist expected open proposals"
    );
    (main, segment, proposal_ids)
}

pub fn edit_title(port: &UndoPort, old_title: &str, new_title: &str) {
    port.commit_ops(
        yeban_model::project::now_unix_ms(),
        "edit title",
        vec![Op::SetTitle {
            old_title: old_title.to_owned(),
            new_title: new_title.to_owned(),
        }],
    )
    .expect("commit main-branch edit");
}

pub fn pump_for(duration: Duration) {
    let start = Instant::now();
    while start.elapsed() < duration {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        let _ = yeban_ui_test_port::render::pump_event_loop();
    }
}

pub fn pump_until(timeout: Duration, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        yeban_app::ui_scheduler::pump();
        let _ = yeban_ui_test_port::render::pump_event_loop();
    }
    assert!(ready(), "timed out after {timeout:?}");
}

pub struct WindowHarness {
    pub port: LivePort<yeban_app::ui::MainWindow>,
    pub undo: Rc<UndoPort>,
}

pub fn harness_for(project: &YebanProjectV1, proposals: Option<Vec<u8>>) -> WindowHarness {
    yeban_ui_test_port::enable_event_loop_proxy();
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    assert!(host::apply_language(port.ui(), Language::ZhCn));
    let session = UndoSession::open("t2021002-autosave", "ui-test", project.clone(), 1)
        .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(filled_project_assets());
    undo.replace_proposals(proposals);
    let saved = Rc::new(dirty_guard::SavedHead::new());
    saved.mark_saved(undo.display().head);
    saved.mark_saved_proposals_digest(Some(undo.proposals_digest()));
    dirty_guard::install(saved);
    WindowHarness { port, undo }
}

pub fn autosave_once(h: &WindowHarness) -> PathBuf {
    let draft_path = autosave::current_draft_path().expect("current draft path");
    let last_written = Rc::new(RefCell::new(None));
    let last_generation = Rc::new(Cell::new(autosave::save_generation()));
    let tick = host::autosave_draft_tick(h.port.ui(), &h.undo, &last_written, &last_generation);
    assert_eq!(tick, host::DraftTick::Queued, "autosave tick must queue");
    pump_until(Duration::from_secs(10), || {
        host::poll_autosave_events(h.port.ui(), &last_written);
        last_written.borrow().is_some()
    });
    assert!(
        draft_path.is_file(),
        "autosave draft must be written at {}",
        draft_path.display()
    );
    draft_path
}

pub fn open_draft_into_session(h: &WindowHarness, draft_path: &Path) -> ProjectArchive {
    let after: OpenProjectAfter =
        Rc::new(|_: &yeban_app::ui::MainWindow, _: &Path, _: &ViewState| Ok(()));
    let runtime = PortOpenProject {
        port: Rc::clone(&h.undo),
        production: None,
        quanta: 0,
        after,
    };
    let archive = open_project_document_file(draft_path, &gui_open_options())
        .expect("load draft")
        .archive;
    let archive_for_return = archive.clone();
    runtime
        .open_archive_runtime(
            h.port.ui(),
            &draft_path.display().to_string(),
            archive,
            draft_path.parent(),
            Some(draft_path),
        )
        .expect("open draft into session");
    archive_for_return
}

pub fn save_request_for(h: &WindowHarness, target: &Path) -> SaveRequest {
    SaveRequest::with_history_dag_and_assets(
        target.to_path_buf(),
        h.undo
            .with_project(|project| project.clone())
            .expect("session project"),
        Vec::new(),
        h.undo.assets_for_save(),
    )
    .with_proposals(h.undo.proposals())
    .with_recovery_missing_proposals_guard_flag(Some(
        h.undo.recovery_missing_proposals_guard_flag(),
    ))
}

pub fn assert_saved_proposals(path: &Path, expected_title: &str, proposal_ids: &[String]) {
    let archive = open_project_document_file(path, &gui_open_options())
        .expect("reopen saved container")
        .archive;
    assert_eq!(
        pending_proposal_count(archive.proposals.as_deref()),
        proposal_ids.len(),
        "saved container must preserve all open proposals"
    );
    let segment = std::str::from_utf8(
        archive
            .proposals
            .as_deref()
            .expect("proposals segment present"),
    )
    .expect("utf8 proposals");
    for id in proposal_ids {
        assert!(
            segment.contains(id),
            "saved proposals.json must keep proposal {id}: {segment}"
        );
    }
    assert_eq!(archive.project.title, expected_title);
}
