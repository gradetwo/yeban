//! T-FIX-2020794: accepting a pending setParam proposal must immediately
//! reproject device-rack parameter controls and save status from the merged
//! document (same result as after undo/redo), without requiring manual undo/redo.
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_accept_setparam_proposal_projection`

#![cfg(feature = "in-process-mcp")]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::proposals::ProposalSource;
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
        "yeban-t2020794-setparam-projection-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("setparam_projection.yeban")
}

fn pump_for(duration: Duration) {
    let started = Instant::now();
    while started.elapsed() < duration {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn wait_until(label: &str, done: impl Fn() -> bool, timeout_ms: u64) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_millis(timeout_ms),
            "condition {label} not met within {timeout_ms} ms"
        );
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
        !response.contains("\"isError\":true")
            && !response.contains("\"code\":\"INVALID_PARAMETER"),
        "MCP {tool} must succeed: {response}"
    );
    response
}

fn device_param_snapshot(ui: &MainWindow) -> (f32, String) {
    let row = ui
        .get_device_params()
        .row_data(0)
        .expect("device rack must project the edited device");
    (row.value, row.value_text.to_string())
}

fn accepted_value(project: &yeban_model::YebanProjectV1, track_id: &str, device_id: &str) -> f32 {
    let track = project
        .tracks
        .values()
        .find(|track| track.id.to_canonical_string() == track_id)
        .expect("target track");
    let device = track
        .devices
        .iter()
        .find(|device| device.id.to_canonical_string() == device_id)
        .expect("target device");
    device
        .params
        .iter()
        .find(|param| param.name == "input_gain_db")
        .map(|param| param.value)
        .expect("input_gain_db param")
}

#[test]
fn accepting_setparam_proposal_reprojects_device_rack_and_status_immediately() {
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
    let target_track = project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id && track.devices.is_empty())
        .expect("fixture has a non-master track without devices")
        .id
        .to_canonical_string();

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
    ui.set_selected_track_id(target_track.clone().into());
    yeban_app::autosave::set_current_target(Some(path.clone()));
    host::wire_quit_guard(ui, &undo);
    host::wire_undo(ui, &undo);
    host::wire_proposal_drawer(ui, ProposalSource::from_authority(&authority));
    host::apply_opened_project_save_status(ui, Some(&path));
    let _mirror = AuthorityMirror::install(ui, &mount).expect("install mirror");

    // Add the target device on the displayed track and refresh to the saved baseline.
    mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": target_track,
                "device": {
                    "name": "Strip",
                    "kind": "InternalEffect",
                    "params": [{ "name": "input_gain_db", "value": 0.0 }]
                }
            }],
        }),
    );
    wait_until(
        "device rack projected",
        || ui.get_device_params().row_count() == 1 && device_param_snapshot(ui).0 == 0.0,
        3000,
    );
    let device_id = authority
        .project()
        .expect("active project")
        .tracks
        .values()
        .find(|track| track.id.to_canonical_string() == target_track)
        .and_then(|track| track.devices.first())
        .map(|device| device.id.to_canonical_string())
        .expect("inserted device id");
    let before = device_param_snapshot(ui);

    // Build a pending setParam proposal and save it so accepting it must flip dirty.
    mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": false,
            "ops": [{
                "kind": "setParam",
                "lane": "DeviceParam",
                "trackId": target_track,
                "deviceId": device_id,
                "paramName": "input_gain_db",
                "value": 6.0
            }],
        }),
    );
    wait_until(
        "pending proposal row",
        || authority.open_proposal_rows().len() == 1,
        3000,
    );
    let proposal_id = authority.open_proposal_rows()[0].id.clone();
    mcp_call(
        &mount,
        "yeban_save_project",
        serde_json::json!({ "force": true }),
    );
    wait_until("saved clean", || !authority.is_dirty(), 3000);
    pump_for(Duration::from_millis(80));
    assert_eq!(device_param_snapshot(ui).0, before.0);
    assert!(
        ui.get_save_status().contains("已保存"),
        "saved-with-pending baseline: {}",
        ui.get_save_status()
    );

    // Click "采纳提案": merged value must repaint the knob and status immediately.
    ui.set_musical_pr_selected_id(proposal_id.into());
    ui.invoke_accept_ai_proposal();
    pump_for(Duration::from_millis(200));

    let merged = authority.project().expect("merged project");
    assert_eq!(accepted_value(&merged, &target_track, &device_id), 6.0);
    assert!(
        authority.is_dirty(),
        "accepting saved pending proposal makes project dirty"
    );
    let after_accept = device_param_snapshot(ui);
    assert!(
        (after_accept.0 - 6.0).abs() < f32::EPSILON && after_accept.1 != before.1,
        "after accepting setParam proposal, device rack knob must reproject to 6.0 \
         (authority=6.0, before={before:?}, got={after_accept:?}, status={})",
        ui.get_save_status()
    );
    let status_after_accept = ui.get_save_status().to_string();
    assert!(
        status_after_accept.contains("有未保存改动"),
        "after accepting setParam proposal status bar must show dirty at once: {status_after_accept}"
    );
    assert!(
        !status_after_accept.contains("已保存") && !status_after_accept.contains("已打开"),
        "status bar must not stay stale Saved/Opened: {status_after_accept}"
    );

    // Undo/redo must produce the same projected value, so accept matches history refresh.
    ui.invoke_undo_step();
    pump_for(Duration::from_millis(200));
    let after_undo = device_param_snapshot(ui);
    assert!(
        (after_undo.0 - before.0).abs() < f32::EPSILON,
        "undo after accept must restore knob: before={before:?} after_undo={after_undo:?}"
    );
    ui.invoke_redo_step();
    pump_for(Duration::from_millis(200));
    let after_redo = device_param_snapshot(ui);
    assert_eq!(
        after_redo, after_accept,
        "redo projection must match immediate accept projection"
    );

    let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
}
