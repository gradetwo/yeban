//! T-FIX-2020963 (ISS-MYBCU2Q4-9DC8B4): 进程内 MCP `setPlacementCue` 更新 cue
//! 编号/名称后，编曲区标尺 cue 标签（GUI marker-list）必须随模型编辑立即重投影，
//! 保存后仍保持一致，不得停在旧标签直到重开工程。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port,in-process-mcp --test t20270102_tfix_2020963_cue_label_refresh`

#![cfg(feature = "in-process-mcp")]

mod common;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::DecliningPicker;
use slint::{Model as _, ModelRc, VecModel};
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, SaveStatus};
use yeban_app::input::InputContext;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::reproject::AuthorityMirror;
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{MainWindow, MarkerListItem};
use yeban_app::undo::{SharedProject, UndoPort};
use yeban_model::container::{ContainerLimits, ProjectArchive, read_project_container};
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{EntityId, PlacementCue};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

fn scratch_path() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020963-cue-label-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("cue_label_refresh.yeban")
}

fn pump_once() {
    std::thread::sleep(Duration::from_millis(5));
    yeban_app::ui_scheduler::pump();
    yeban_ui_test_port::pump_event_loop();
}

fn cue_list_id(placement_id: EntityId) -> String {
    format!("cue:{}", placement_id.to_canonical_string())
}

fn cue_rows(ui: &MainWindow, placement_id: EntityId) -> Vec<MarkerListItem> {
    let want = cue_list_id(placement_id);
    let model = ui.get_marker_list();
    (0..model.row_count())
        .filter_map(|index| model.row_data(index))
        .filter(|row| row.id.as_str() == want.as_str())
        .collect()
}

fn wait_for_cue_label(
    ui: &MainWindow,
    placement_id: EntityId,
    expected: &str,
    timeout: Duration,
) -> Vec<MarkerListItem> {
    let started = Instant::now();
    loop {
        let rows = cue_rows(ui, placement_id);
        if rows.len() == 1 && rows[0].label.as_str() == expected {
            return rows;
        }
        if started.elapsed() >= timeout {
            let all: Vec<(String, String)> = {
                let model = ui.get_marker_list();
                (0..model.row_count())
                    .filter_map(|index| model.row_data(index))
                    .map(|row| (row.id.to_string(), row.label.to_string()))
                    .collect()
            };
            panic!(
                "expected cue {} label {expected:?} within {timeout:?}; actual cue rows={rows:?}; all marker rows={all:?}",
                placement_id.to_canonical_string()
            );
        }
        pump_once();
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

fn maybe_capture(port: &LivePort<MainWindow>, name: &str) {
    let Ok(dir) = std::env::var("YEBAN_T2020963_SCREENSHOT_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    std::fs::create_dir_all(&dir).expect("screenshot dir");
    let png = port.capture_png().expect("capture UI screenshot");
    let path = std::path::Path::new(&dir).join(name);
    std::fs::write(&path, png).expect("write screenshot");
    println!("screenshot={}", path.display());
}

#[test]
fn mcp_cue_rename_refreshes_arrangement_label_immediately_and_after_save() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let path = scratch_path();
    let mut project = filled_project();
    let (track_id, placement_id, start_tick) = project
        .tracks
        .values()
        .find_map(|track| {
            track
                .clips
                .iter()
                .find(|(_, placement)| placement.start_tick == 0)
                .or_else(|| track.clips.iter().next())
                .map(|(pid, placement)| (track.id, *pid, placement.start_tick))
        })
        .expect("filled_project has a placement");
    project.placement_cues.insert(
        placement_id,
        PlacementCue {
            name: "Opening".to_owned(),
            number: "C-02".to_owned(),
            notes: String::new(),
            standby: false,
        },
    );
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
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(ui, Rc::clone(&context), Some(Rc::clone(&undo)), None, None);
    host::wire_save(
        ui,
        SaveStatus {
            target: Some(path.clone()),
            project: SharedProject::new(project.clone()),
        },
        None,
        Rc::new(DecliningPicker),
        Some(authority.clone()),
    );
    let _mirror = AuthorityMirror::install(ui, &mount).expect("install mirror");

    // 修复前的打开路径由 undo 全量刷新填充 marker-list；若当前窗口未带出标尺标签，
    // 模拟“已打开工程正显示 C-02”的初始界面，以便单独钉住 MCP 编辑后的陈旧标签。
    if ui.get_marker_list().row_count() == 0 {
        ui.set_marker_list(ModelRc::new(VecModel::from(vec![MarkerListItem {
            id: cue_list_id(placement_id).into(),
            label: "C-02".into(),
            tick: i32::try_from(start_tick).unwrap_or(i32::MAX),
            display: format!("Cue C-02 Opening · {}", placement_id.to_canonical_string()).into(),
            is_cue: true,
            stack_index: 0,
            stack_rows: 1,
        }])));
    }
    let initial = wait_for_cue_label(ui, placement_id, "C-02", Duration::from_millis(300));
    assert_eq!(initial[0].label.as_str(), "C-02");
    maybe_capture(&port, "t2020963-cue-label-before-C-02.png");

    // 1) MCP setPlacementCue: number C-02 -> C-88；模型更新后 GUI 标尺标签必须立即重投影。
    let edit_response = mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "number": "C-88",
                "overwrite": true
            }],
        }),
    );
    assert!(
        edit_response.contains("C-88"),
        "MCP edit response must acknowledge the updated cue number: {edit_response}"
    );
    let updated = wait_for_cue_label(ui, placement_id, "C-88", Duration::from_secs(2));
    assert_eq!(updated.len(), 1, "cue row must stay unique: {updated:?}");
    assert!(
        updated[0].is_cue,
        "cue row must remain flagged as cue: {:?}",
        updated[0]
    );
    assert!(
        updated[0].display.as_str().contains("C-88"),
        "cue row display must carry the new label, got {:?}",
        updated[0].display
    );
    assert!(
        !updated[0].display.as_str().contains("C-02"),
        "cue row display must drop the stale C-02 label, got {:?}",
        updated[0].display
    );
    maybe_capture(&port, "t2020963-cue-label-after-edit-C-88.png");

    // 2) Ctrl+S 保存后标签必须仍是 C-88，模型落盘值也一致。
    let handled = ui.invoke_key_action(
        "s".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    assert!(handled, "Ctrl+S must be handled by the shortcut layer");
    let save_started = Instant::now();
    loop {
        let status = ui.get_save_status().to_string();
        if status.contains("已保存 ") && !status.contains("保存中") {
            break;
        }
        if save_started.elapsed() >= Duration::from_secs(10) {
            panic!(
                "Ctrl+S did not finish saving: dirty={} status={status}",
                authority.is_dirty()
            );
        }
        pump_once();
    }
    let after_save = wait_for_cue_label(ui, placement_id, "C-88", Duration::from_secs(2));
    assert_eq!(after_save.len(), 1);
    assert!(
        !after_save[0].display.as_str().contains("C-02"),
        "after save cue display must not regress to C-02: {:?}",
        after_save[0].display
    );
    maybe_capture(&port, "t2020963-cue-label-after-save-C-88.png");

    let bytes = std::fs::read(&path).expect("read saved archive");
    let archive = read_project_container(&bytes, &ContainerLimits::default())
        .expect("saved archive must be valid");
    let saved_cue = archive
        .project
        .placement_cues
        .get(&placement_id)
        .expect("saved archive keeps the placement cue");
    assert_eq!(saved_cue.number.trim(), "C-88");
    assert_eq!(saved_cue.name.trim(), "Opening");

    pump_once();
    let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
}
