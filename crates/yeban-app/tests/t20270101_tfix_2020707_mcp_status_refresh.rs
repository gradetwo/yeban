//! T-FIX-2020707 端到端判据：HTTP MCP 编辑 / pending 提案 / 保存后，GUI 状态栏
//! 必须刷新 dirty / pending 披露与保存回执，而不是停在「已打开」。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_tfix_2020707_mcp_status_refresh`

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
        "yeban-t2020707-mcp-status-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("mcp_status_refresh.yeban")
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
        !response.contains("\"isError\":true")
            && !response.contains("\"code\":\"INVALID_PARAMETER"),
        "MCP {tool} must succeed: {response}"
    );
    response
}

#[test]
fn mcp_edit_pending_save_refresh_gui_status_bar() {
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
    host::apply_opened_project_save_status(ui, Some(&path));
    let _mirror = AuthorityMirror::install(ui, &mount).expect("install mirror");

    let initial = ui.get_save_status().to_string();
    assert!(initial.contains("已打开："), "initial status: {initial}");

    // 1) Host MCP 批量改色（autoMerge:true）→ 状态栏必须切到未保存披露。
    mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackColor", "trackId": track_id, "color": "#ff0000" }],
        }),
    );
    let dirty_zh = wait_for_status(ui, |status| status.contains("有未保存改动"), 2000);
    assert!(
        dirty_zh.contains("有未保存改动（尚未写盘）"),
        "after MCP edit status must disclose dirty in zh: {dirty_zh}"
    );

    // 语言切换后同一事实按 en 重渲染。
    assert!(host::apply_language(ui, Language::EnUs));
    let dirty_en = wait_for_status(ui, |status| status.contains("Unsaved changes"), 500);
    assert!(
        dirty_en.contains("Unsaved changes (not written to disk yet)"),
        "after MCP edit status must disclose dirty in en: {dirty_en}"
    );
    assert!(host::apply_language(ui, Language::ZhCn));

    // 2) Host MCP 保存 → 状态栏必须切到「已保存 N 字节 → path」控制面回执。
    mcp_call(
        &mount,
        "yeban_save_project",
        serde_json::json!({ "force": true }),
    );
    let saved_zh = wait_for_status(ui, |status| status.contains("已保存"), 2000);
    assert!(
        saved_zh.contains("已保存 ")
            && saved_zh.contains("字节 →")
            && saved_zh.contains("经控制面"),
        "after MCP save status must show saved receipt in zh: {saved_zh}"
    );
    assert!(
        saved_zh.contains(&path.display().to_string()),
        "saved receipt must include path: {saved_zh}"
    );
    assert!(ui.get_save_succeeded(), "saved status must be green");
    assert!(host::apply_language(ui, Language::EnUs));
    let saved_en = wait_for_status(ui, |status| status.contains("Saved"), 500);
    assert!(
        saved_en.contains("Saved ")
            && saved_en.contains("bytes →")
            && saved_en.contains("control-plane"),
        "after MCP save status must show saved receipt in en: {saved_en}"
    );
    assert!(
        std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 0),
        "sanity: MCP save wrote the project file"
    );
    assert!(host::apply_language(ui, Language::ZhCn));

    // 3) Host MCP 建 pending 提案（autoMerge:false）→ 状态栏披露未保存 + pending 计数。
    mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": false,
            "ops": [{ "kind": "setTrackColor", "trackId": track_id, "color": "#00ff00" }],
        }),
    );
    let pending_zh = wait_for_status(ui, |status| status.contains("待审提案 1 条"), 2000);
    assert!(
        pending_zh.contains("有未保存改动") && pending_zh.contains("待审提案 1 条"),
        "pending proposal must be disclosed on status bar in zh: {pending_zh}"
    );
    assert_eq!(ui.get_musical_pr_proposal_count(), 1);
    assert!(host::apply_language(ui, Language::EnUs));
    let pending_en = wait_for_status(ui, |status| status.contains("pending proposal"), 500);
    assert!(
        pending_en.contains("Unsaved changes") && pending_en.contains("1 pending proposal"),
        "pending proposal must be disclosed on status bar in en: {pending_en}"
    );
    assert!(
        !pending_en.contains("1 pending proposals"),
        "singular pending proposal count must not use plural wording: {pending_en}"
    );
    assert!(host::apply_language(ui, Language::ZhCn));

    // 4) 合并 pending 提案 → pending 计数复位为 0；工程变脏需保存。
    let proposal_id = authority
        .open_proposal_rows()
        .first()
        .map(|row| row.id.clone())
        .expect("pending proposal row");
    mcp_call(
        &mount,
        "yeban_merge_proposal",
        serde_json::json!({ "proposalId": proposal_id }),
    );
    let merged_zh = wait_for_status(
        ui,
        |status| !status.contains("待审提案") && status.contains("有未保存改动"),
        2000,
    );
    assert!(
        !merged_zh.contains("待审提案"),
        "after merge pending count must reset: {merged_zh}"
    );
    assert_eq!(ui.get_musical_pr_proposal_count(), 0);

    // 5) 再次 Host MCP 保存 → 复位为已保存回执（无 pending 后缀）。
    mcp_call(
        &mount,
        "yeban_save_project",
        serde_json::json!({ "force": true }),
    );
    let saved_again = wait_for_status(ui, |status| status.contains("已保存"), 2000);
    assert!(
        saved_again.contains("已保存 ") && saved_again.contains("字节 →"),
        "second MCP save must show saved receipt: {saved_again}"
    );
    assert!(
        !saved_again.contains("待审提案"),
        "saved status must not retain reset pending count: {saved_again}"
    );

    pump_for(Duration::from_millis(60));
    let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
}
