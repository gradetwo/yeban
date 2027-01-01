//! T-FIX-2020716 / ISS-MYAEC609-6B1024 + ISS-MYAEC53Y-F81259:
//! AI Proposals 抽屉首次 Ctrl+Alt+A 打开必须读取当前 pending 真值（不是事件循环
//! 尚未处理修订时的陈旧 0），且 Musical PR 抽屉条目副标题 / 底部指导语在 en-US
//! 下走九语词表、无中文残留，pending 计数单复数正确。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_tfix_2020716_ai_proposals_first_open`

#![cfg(feature = "in-process-mcp")]

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::rc::Rc;

use slint::Model as _;
use slint::platform::Key;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::proposals::ProposalSource;
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

fn scratch_path() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020716-ai-proposals-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("ai_proposals_first_open.yeban")
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3400}'..='\u{4DBF}'
                | '\u{4E00}'..='\u{9FFF}'
                | '\u{F900}'..='\u{FAFF}'
        )
    })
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
    assert!(
        !response.contains("\"isError\":true")
            && !response.contains("\"code\":\"INVALID_PARAMETER"),
        "MCP {tool} must succeed: {response}"
    );
    response
}

fn ctrl_alt_a(port: &LivePort<yeban_app::ui::MainWindow>) {
    let command = if cfg!(target_os = "macos") {
        Key::Meta
    } else {
        Key::Control
    };
    port.window().key_press(command);
    port.window().key_press(Key::Alt);
    port.window().type_char('a');
    port.window().key_release(Key::Alt);
    port.window().key_release(command);
    port.window().request_redraw();
}

fn click_id(port: &mut LivePort<yeban_app::ui::MainWindow>, id: &str) {
    let tree = port.refresh_tree(None).expect("control tree");
    let node = tree
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("{id} missing in control tree"));
    let bounds = node.bounds.unwrap_or_else(|| panic!("{id} missing bounds"));
    let x = f64::from(bounds.x) + f64::from(bounds.width) / 2.0;
    let y = f64::from(bounds.y) + f64::from(bounds.height) / 2.0;
    port.dispatch_pointer_down(
        id,
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .unwrap_or_else(|e| panic!("pointer down on {id}: {e:?}"));
    port.window().pointer_up(
        slint::LogicalPosition::new(x as f32, y as f32),
        slint::platform::PointerEventButton::Left,
    );
    port.window().request_redraw();
}

fn maybe_screenshot(port: &LivePort<yeban_app::ui::MainWindow>, name: &str) {
    let Ok(dir) = std::env::var("YEBAN_T2020716_SHOT_DIR") else {
        return;
    };
    let png = port.capture_png().expect("capture UI screenshot");
    std::fs::write(PathBuf::from(dir).join(name), png).expect("write UI screenshot");
}

#[test]
fn first_open_reads_live_pending_count_and_localized_drawer_copy() {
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
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    {
        let ui = port.ui();
        assert!(host::apply_language(ui, Language::ZhCn));
        let context = Rc::new(RefCell::new(InputContext::new()));
        host::wire_view_callbacks(ui);
        host::wire_proposal_drawer(ui, ProposalSource::from_authority(&authority));
        host::wire_keys(ui, Rc::clone(&context), None, None, None);
        host::wire_input(ui, Rc::clone(&context));
        host::apply_opened_project_save_status(ui, Some(&path));
        ui.invoke_focus_shortcut_layer();
    }
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    assert_eq!(port.ui().get_musical_pr_proposal_count(), 0);
    assert!(!port.ui().get_ai_drawer_open());

    // 1) MCP 建 pending 提案后，界面修订回调尚未被事件循环处理（不 pump）。
    //    此时首次 Ctrl+Alt+A 打开 AI Proposals 抽屉必须现读权威 pending 真值。
    let response = mcp_call(
        &mount,
        "yeban_propose_section",
        serde_json::json!({
            "sectionName": "Verse",
            "stylePreset": "pop",
            "bars": 1,
            "materialSource": "theory"
        }),
    );
    assert!(
        response.contains("proposalId"),
        "propose_section must return proposal receipt: {response}"
    );
    assert_eq!(
        port.ui().get_musical_pr_proposal_count(),
        0,
        "sanity: without pumping the revision sink the projected count is still stale"
    );
    ctrl_alt_a(&port);
    {
        let ui = port.ui();
        assert!(
            ui.get_ai_drawer_open(),
            "first Ctrl+Alt+A must open AI Proposals drawer"
        );
        assert_eq!(
            ui.get_musical_pr_proposal_count(),
            1,
            "first open must read the live pending count instead of showing a fake 0"
        );
        let status_zh = ui.get_save_status().to_string();
        assert!(
            status_zh.contains("待审提案 1 条"),
            "zh pending count disclosure: {status_zh}"
        );
        let titles = ui.get_musical_pr_proposal_titles();
        assert_eq!(
            titles.row_count(),
            1,
            "drawer must carry the one pending proposal"
        );
        assert_eq!(
            titles.row_data(0).expect("row 0").as_str(),
            "章节骨架: Verse (pop, 1 小节)",
            "zh title keeps the source wording"
        );
    }
    maybe_screenshot(&port, "ai-drawer-first-open-zh.png");

    // 2) 点「打开提案审核」进入 Musical PR 抽屉，zh 条目与底部指导语就位。
    click_id(&mut port, "ai-drawer-open-proposals-button");
    let ui = port.ui();
    assert!(ui.get_musical_pr_open(), "Musical PR drawer must open");
    assert_eq!(ui.get_musical_pr_proposal_count(), 1);
    let resolve_zh = ui.get_musical_pr_resolve_reason().to_string();
    assert!(
        resolve_zh.contains("先点选一行提案"),
        "zh guidance must be shown before selection: {resolve_zh}"
    );
    let empty_zh = ui.get_musical_pr_empty_reason().to_string();
    assert!(
        empty_zh.contains("控制面此刻没有未合并"),
        "zh empty reason source wording: {empty_zh}"
    );

    // 3) 切到 en-US（抽屉保持打开）：条目副标题与指导语走词表，无中文残留；
    //    计数为 1 时用单数，不再是 "1 pending proposals"。
    assert!(host::apply_language(ui, Language::EnUs));
    let status_en = ui.get_save_status().to_string();
    assert!(
        status_en.contains("1 pending proposal") && !status_en.contains("1 pending proposals"),
        "en singular pending count must be grammatical: {status_en}"
    );
    let titles_en = ui.get_musical_pr_proposal_titles();
    let title_en = titles_en.row_data(0).expect("row 0").to_string();
    assert_eq!(title_en, "Section skeleton: Verse (pop, 1 bar)");
    assert!(
        !has_han(&title_en),
        "en title has Chinese residue: {title_en}"
    );
    let resolve_en = ui.get_musical_pr_resolve_reason().to_string();
    assert!(
        !has_han(&resolve_en) && resolve_en.contains("Select a proposal row"),
        "en guidance must be localized without Chinese residue: {resolve_en}"
    );
    let empty_en = ui.get_musical_pr_empty_reason().to_string();
    assert!(
        !has_han(&empty_en) && empty_en.contains("no unmerged AI proposals"),
        "en empty reason must be localized without Chinese residue: {empty_en}"
    );
    maybe_screenshot(&port, "musical-pr-drawer-en.png");

    // 4) 再建一条 pending 提案，计数为 2 时回到复数；zh/en 各自正确。
    mcp_call(
        &mount,
        "yeban_edit_notes",
        serde_json::json!({
            "autoMerge": false,
            "ops": [{ "kind": "setTrackColor", "trackId": track_id, "color": "#00ff00" }],
        }),
    );
    ui.set_musical_pr_open(false);
    ctrl_alt_a(&port);
    assert!(ui.get_ai_drawer_open());
    assert_eq!(ui.get_musical_pr_proposal_count(), 2);
    let status_en_two = ui.get_save_status().to_string();
    assert!(
        status_en_two.contains("2 pending proposals"),
        "en plural pending count: {status_en_two}"
    );
    assert!(host::apply_language(ui, Language::ZhCn));
    let status_zh_two = ui.get_save_status().to_string();
    assert!(
        status_zh_two.contains("待审提案 2 条"),
        "zh plural pending count: {status_zh_two}"
    );

    let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
}
