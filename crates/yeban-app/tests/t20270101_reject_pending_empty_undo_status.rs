//! T-FIX-2021184: rejecting a saved pending proposal makes the project dirty;
//! an empty-stack undo/redo must not flip the status bar back to Saved.

#![cfg(feature = "in-process-mcp")]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::reproject::AuthorityMirror;
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn scratch_path() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021184-reject-undo-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("reject_undo.yeban")
}

fn pump_for(duration: Duration) {
    let started = Instant::now();
    while started.elapsed() < duration {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn wait_for_status(ui: &MainWindow, done: impl Fn(&str) -> bool, timeout_ms: u64) -> String {
    let started = Instant::now();
    loop {
        let status = ui.get_save_status().to_string();
        if done(&status) {
            return status;
        }
        if started.elapsed() >= Duration::from_millis(timeout_ms) {
            return status;
        }
        std::thread::sleep(Duration::from_millis(10));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn mcp_call(mount: &InProcessMcp, tool: &str, arguments: serde_json::Value) -> String {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let mut stream = TcpStream::connect(mount.address()).expect("connect loopback MCP");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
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
    assert!(
        !response.contains("\"isError\":true"),
        "MCP {tool} must succeed: {response}"
    );
    response
}

#[test]
fn reject_saved_pending_then_empty_undo_keeps_dirty_status() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let path = scratch_path();
    let project = filled_project();
    save_archive_file(
        &ProjectArchive {
            project: project.clone(),
            history_dag: Vec::new(),
            proposals: None,
            assets: filled_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        },
        &path,
    )
    .expect("write fixture project");
    let track_id = project
        .tracks
        .values()
        .find(|track| track.kind != yeban_model::TrackKind::Master)
        .map(|track| track.id.to_canonical_string())
        .expect("fixture has a non-master track");

    let mount = InProcessMcp::start_for_project(
        true,
        project.clone(),
        SessionSource::WritableFile(path.clone()),
        filled_project_assets(),
    )
    .expect("start embedded MCP")
    .expect("MCP requested");
    let authority = mount.project_authority();
    let undo = Rc::new(UndoPort::from_authority(authority.clone()));
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    yeban_app::autosave::set_current_target(Some(path.clone()));
    host::wire_quit_guard(ui, &undo);
    host::wire_undo(ui, &undo);
    host::apply_opened_project_save_status(ui, Some(&path));
    let _mirror = AuthorityMirror::install(ui, &mount).expect("install mirror");

    // Create a pending proposal, then save so the proposal is part of the
    // saved state.
    mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": false,
            "ops": [{ "kind": "setTrackColor", "trackId": track_id, "color": "#00ff00" }],
        }),
    );
    let pending = wait_for_status(ui, |s| s.contains("待审提案 1 条"), 2000);
    assert!(pending.contains("有未保存改动"), "pending: {pending}");
    mcp_call(
        &mount,
        "yeban_save_project",
        serde_json::json!({ "force": true }),
    );
    let saved = wait_for_status(ui, |s| s.contains("已保存"), 2000);
    assert!(saved.contains("已保存"), "saved with pending: {saved}");
    assert!(!authority.is_dirty(), "clean after save");

    // Reject the saved pending proposal: project becomes dirty.
    let proposal_id = authority
        .open_proposal_rows()
        .first()
        .map(|row| row.id.clone())
        .expect("pending proposal row");
    host::wire_proposal_drawer(
        ui,
        yeban_app::proposals::ProposalSource::from_authority(&authority),
    );
    ui.set_musical_pr_selected_id(proposal_id.into());
    ui.invoke_reject_ai_proposal();
    pump_for(Duration::from_millis(300));
    assert!(authority.is_dirty(), "dirty after rejecting saved proposal");
    let after_reject = ui.get_save_status().to_string();
    eprintln!("after reject status: {after_reject}");
    assert!(
        after_reject.contains("有未保存改动"),
        "rejecting a saved proposal must disclose dirty at once, got: {after_reject}"
    );

    // Empty-stack undo must not flip the bar to Saved while dirty.
    ui.invoke_undo_step();
    pump_for(Duration::from_millis(300));
    assert!(authority.is_dirty(), "still dirty after empty undo");
    let after_undo = ui.get_save_status().to_string();
    eprintln!("after empty undo status: {after_undo}");
    assert!(
        after_undo.contains("有未保存改动"),
        "empty undo must keep dirty disclosure, got: {after_undo}"
    );
    assert!(
        !ui.get_save_succeeded(),
        "save cell must not be green while dirty"
    );

    // Empty-stack redo likewise.
    ui.invoke_redo_step();
    pump_for(Duration::from_millis(300));
    assert!(authority.is_dirty(), "still dirty after empty redo");
    let after_redo = ui.get_save_status().to_string();
    eprintln!("after empty redo status: {after_redo}");
    assert!(
        after_redo.contains("有未保存改动"),
        "empty redo must keep dirty disclosure, got: {after_redo}"
    );

    let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
}
