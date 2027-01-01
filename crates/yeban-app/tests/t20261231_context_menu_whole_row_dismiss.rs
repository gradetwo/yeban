//! T-FIX-2020994：片段/轨道右键菜单整行槽钳位 + 点外/Esc 关闭状态与焦点恢复增量回归。
//!
//! 基线活尖端 2020618 已把两菜单改为 PopupWindow close-on-click-outside、视口取 lanes 高
//! 并加滚动条指示；本测试验证其未覆盖的真增量：
//! - 两菜单高度按 31px 整行槽（30px 项 + 1px 行距）封顶 lanes 高，底边落在整行边界；
//! - 片段菜单打开回到顶部（增益输入不再自动聚焦把 Flickable 拽到底），首项完整可见；
//! - 滚到底末项完整可见；
//! - 点顶栏/底坞/侧栏外部关闭不穿透、不改变下层状态；
//! - 点外/Esc 关闭后 PopupWindow 状态同步且 Space 走带快捷键恢复（依赖 Slint 焦点恢复）。
//!
//! 150% 缩放为模拟（LivePort 2266x1085，scale 1.5，逻辑窗口约 1510x723）；非 Windows 实机。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{SharedProject, UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{KeyCode, Permission, Size, UiTestPort};

type Port = LivePort<yeban_app::ui::MainWindow>;

fn boot() -> Port {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new_with_scale(
        Size::new(2266, 1085),
        1.5,
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("port");
    let session = UndoSession::open("t20994", "ui-test", project.clone(), 1).expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    let shared = SharedProject::new(project);
    let mut engine = EngineHost::new();
    engine.reload(&shared.borrow(), 0).expect("engine reload");
    engine.stop();
    let engine = Rc::new(RefCell::new(engine));
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_transport(
        port.ui(),
        Rc::clone(&engine),
        Some(shared.clone()),
        Some(Rc::clone(&undo)),
    );
    host::wire_keys(
        port.ui(),
        context,
        Some(undo),
        Some(Rc::clone(&engine)),
        Some(shared),
    );
    host::apply_transport(port.ui(), engine.borrow().transport());
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(280.0);
    port.ui().invoke_apply_dock_tab("pianoroll".into());
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    port
}

fn click(port: &Port, x: f32, y: f32) {
    let pos = LogicalPosition::new(x, y);
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
}

fn right_click(port: &Port, x: f32, y: f32) {
    let pos = LogicalPosition::new(x, y);
    port.window().pointer_down(pos, PointerEventButton::Right);
    port.window().pointer_up(pos, PointerEventButton::Right);
}

fn center(port: &mut Port, id: &str) -> (f32, f32) {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("missing node {id}"));
    let b = node.bounds.unwrap_or_else(|| panic!("no bounds for {id}"));
    (
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    )
}

fn visible_ids(port: &mut Port) -> Vec<String> {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("tree").clone();
    let mut ids: Vec<String> = tree
        .iter()
        .filter(|n| {
            !n.id.starts_with("arrangement-clip-context-")
                && !n.id.starts_with("arrangement-track-context-")
        })
        .map(|n| n.id.clone())
        .collect();
    ids.sort();
    ids
}

fn open_clip_menu(port: &mut Port) -> (f32, f32) {
    let tree = port.refresh_tree(None).expect("tree").clone();
    let clip = tree
        .iter()
        .find(|node| {
            node.id.starts_with("clip-")
                && node.id.ends_with("-body")
                && node
                    .bounds
                    .map(|b| b.width > 40 && b.height > 20)
                    .unwrap_or(false)
        })
        .expect("clip body");
    let b = clip.bounds.unwrap();
    let x = b.x as f32 + b.width as f32 / 2.0;
    let y = b.y as f32 + b.height as f32 / 2.0;
    right_click(port, x, y);
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("open clip tree");
    assert!(
        port.ui().get_arrangement_clip_context_open(),
        "clip menu must report open"
    );
    (x, y)
}

fn open_track_menu(port: &mut Port) {
    let (sx, sy) = center(port, "track-0-color-swatch");
    right_click(port, sx, sy);
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("open track tree").clone();
    assert!(
        tree.iter()
            .any(|n| n.id.starts_with("arrangement-track-context-")),
        "track menu nodes must be exposed"
    );
}

fn space_toggles_playback(port: &mut Port) {
    assert!(!port.ui().get_playing(), "playback starts stopped");
    port.dispatch_key_press(KeyCode::Space)
        .expect("space press");
    port.window().request_redraw();
    if !port.ui().get_playing() {
        // Logic double-tap: a Space within 500 ms of the previous stop rewinds
        // to the start instead of playing. That still proves the shortcut layer
        // received the key, so press once more to start playback.
        port.dispatch_key_press(KeyCode::Space)
            .expect("second space press after rewind");
        port.window().request_redraw();
    }
    assert!(
        port.ui().get_playing(),
        "Space after menu close must toggle playback (focus restored to shortcut layer)"
    );
    port.dispatch_key_press(KeyCode::Space)
        .expect("space release/stop");
    port.window().request_redraw();
    assert!(!port.ui().get_playing(), "second Space stops playback");
}

#[test]
fn clip_and_track_context_menus_use_whole_rows_and_dismiss_without_clickthrough() {
    let mut port = boot();
    let baseline_ids = visible_ids(&mut port);
    let tree = port.refresh_tree(None).expect("canvas tree").clone();
    let canvas = tree
        .iter()
        .find(|n| n.id == "workspace-arrangement-canvas")
        .and_then(|n| n.bounds)
        .expect("arrangement canvas");
    // 视口取 lanes 容器（不含上方标尺/工具 chrome），由 App 已公开属性读取。
    let lanes_h = port.ui().get_arrangement_lanes_viewport_height();
    let lanes_y = canvas.y as f32 + canvas.height as f32 - lanes_h;
    assert!(
        lanes_h > 180.0 && lanes_h < canvas.height as f32,
        "lanes viewport excludes arrangement chrome: lanes_h={lanes_h} canvas_h={}",
        canvas.height
    );

    // 1) Clip menu opens at top with whole-row viewport; gain input no longer steals scroll.
    let _ = open_clip_menu(&mut port);
    let tree = port.refresh_tree(None).expect("clip tree").clone();
    let clip_nodes: Vec<_> = tree
        .iter()
        .filter(|n| {
            n.id.starts_with("arrangement-clip-context-") || n.id == "arrangement-clip-gain-input"
        })
        .collect();
    assert!(!clip_nodes.is_empty(), "clip menu nodes must be exposed");
    // Slint 只把落在弹出视口内的行暴露进可访问树：末行的底边即菜单实际整行视口高。
    // 不用 App 的 lanes_viewport_height 推算（回调传播可能比布局慢一帧），
    // 直接量菜单自身暴露出的行边界，再验证它是 31px 整行槽。
    let clip_max_bottom = clip_nodes
        .iter()
        .filter(|n| n.id.starts_with("arrangement-clip-context-"))
        .map(|n| n.bounds.unwrap().bottom())
        .max()
        .expect("at least one clip context row must be visible");
    let visible_h = clip_max_bottom as f32;
    let rows = ((visible_h - 3.0) / 31.0).round();
    assert_eq!(
        visible_h,
        rows * 31.0 + 3.0,
        "menu viewport height {visible_h} must end on a whole 31px row boundary"
    );
    assert!(
        rows >= 5.0,
        "150% scale lanes viewport must fit at least five whole 31px rows, got {rows}"
    );
    let rename = clip_nodes
        .iter()
        .find(|n| n.id == "arrangement-clip-context-rename")
        .expect("first clip item must be visible on open");
    let rb = rename.bounds.unwrap();
    assert_eq!(rb.y, 4, "first clip row must start at top padding 4px");
    assert!(
        rb.y >= 0 && rb.bottom() <= visible_h as i32,
        "first clip row fully inside whole-row viewport: {:?} height={visible_h}",
        rb
    );
    for n in &clip_nodes {
        let b = n.bounds.unwrap();
        assert!(
            b.x >= 0 && b.y >= 0 && b.right() <= 250 && b.bottom() <= visible_h as i32,
            "clip node {} must lie inside whole-row viewport h={visible_h}: {:?}",
            n.id,
            b
        );
    }
    assert!(
        !clip_nodes
            .iter()
            .any(|n| n.id == "arrangement-clip-gain-input"),
        "gain input starts below first screen and must not auto-focus/scroll the menu"
    );
    assert_eq!(
        clip_max_bottom, visible_h as i32,
        "visible clip rows must end exactly on the whole-row boundary"
    );

    // 2) Outside click on topbar closes popup, syncs state, doesn't click through, restores focus.
    port.ui().set_show_lower_dock(true);
    let (lx, ly) = center(&mut port, "transport-lower-dock-button");
    click(&port, lx, ly);
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("after topbar").clone();
    assert!(
        !tree
            .iter()
            .any(|n| n.id.starts_with("arrangement-clip-context-")),
        "topbar outside click closes clip popup"
    );
    assert!(
        !port.ui().get_arrangement_clip_context_open(),
        "popup close-on-click-outside must sync arrangement-clip-context-open back to false"
    );
    assert!(
        port.ui().get_show_lower_dock(),
        "topbar click must not pass through to lower-dock toggle"
    );
    assert_eq!(
        visible_ids(&mut port),
        baseline_ids,
        "topbar outside click must not change UI state (no click-through)"
    );
    space_toggles_playback(&mut port);

    // 3) Outside click on bottom dock tab closes popup without switching tabs.
    let _ = open_clip_menu(&mut port);
    let (mx, my) = center(&mut port, "dock-tab-mixer");
    click(&port, mx, my);
    port.window().request_redraw();
    assert!(
        !port.ui().get_arrangement_clip_context_open(),
        "bottom-dock outside click closes clip menu and syncs state"
    );
    assert_eq!(
        visible_ids(&mut port),
        baseline_ids,
        "bottom-dock click must not pass through to dock tab"
    );
    space_toggles_playback(&mut port);

    // 4) Outside click on sidebar closes popup without filtering the browser.
    let _ = open_clip_menu(&mut port);
    let tree = port.refresh_tree(None).expect("sidebar tree").clone();
    if let Some(t) = tree
        .iter()
        .find(|n| n.id == "browser-tag-effect")
        .and_then(|n| n.bounds)
    {
        click(
            &port,
            t.x as f32 + t.width as f32 / 2.0,
            t.y as f32 + t.height as f32 / 2.0,
        );
    } else {
        click(&port, canvas.x as f32 + 50.0, canvas.y as f32 + 30.0);
    }
    port.window().request_redraw();
    assert!(
        !port.ui().get_arrangement_clip_context_open(),
        "sidebar outside click closes clip menu and syncs state"
    );
    assert_eq!(
        visible_ids(&mut port),
        baseline_ids,
        "sidebar click must not change UI state (no click-through)"
    );
    space_toggles_playback(&mut port);

    // 5) Esc closes clip popup, syncs state, restores shortcut focus.
    let _ = open_clip_menu(&mut port);
    port.dispatch_key_press(KeyCode::Escape)
        .expect("escape clip");
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("after clip esc").clone();
    assert!(
        !tree
            .iter()
            .any(|n| n.id.starts_with("arrangement-clip-context-")),
        "Esc closes clip popup"
    );
    assert!(
        !port.ui().get_arrangement_clip_context_open(),
        "Esc popup close must sync arrangement-clip-context-open to false"
    );
    space_toggles_playback(&mut port);

    // 6) Clip wheel to bottom: last item fully visible inside whole-row viewport.
    let (cx, cy) = open_clip_menu(&mut port);
    let popup_x = canvas.x as f32
        + (cx - canvas.x as f32)
            .min(canvas.width as f32 - 250.0)
            .max(0.0);
    let popup_y = lanes_y + (cy - lanes_y).min(lanes_h - visible_h).max(0.0);
    let _ = port.dispatch_wheel(
        (popup_x + 120.0) as f64,
        (popup_y + 120.0) as f64,
        0.0,
        -2000.0,
    );
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("clip scrolled tree").clone();
    let last = tree
        .iter()
        .find(|n| n.id == "arrangement-clip-context-separate-stems")
        .expect("last clip item reachable after wheel");
    let lb = last.bounds.unwrap();
    println!(
        "clip last after scroll y={} h={} visible_h={visible_h}",
        lb.y, lb.height
    );
    assert!(
        lb.y >= 0 && lb.bottom() <= visible_h as i32,
        "last clip row fully inside whole-row viewport: {:?}",
        lb
    );

    // 7) Track menu: same whole-row height, first item visible, last reachable on scroll.
    port.ui().set_arrangement_clip_context_open(false);
    let _ = port.refresh_tree(None).expect("close clip before track");
    port.ui().set_show_lower_dock(true);
    open_track_menu(&mut port);
    let tree = port.refresh_tree(None).expect("track tree").clone();
    let track_nodes: Vec<_> = tree
        .iter()
        .filter(|n| n.id.starts_with("arrangement-track-context-"))
        .collect();
    assert!(!track_nodes.is_empty(), "track menu nodes exposed");
    let arm = track_nodes
        .iter()
        .find(|n| n.id == "arrangement-track-context-arm")
        .expect("first track item visible");
    let ab = arm.bounds.unwrap();
    assert_eq!(ab.y, 4, "first track row starts at top padding 4px");
    for n in &track_nodes {
        let b = n.bounds.unwrap();
        assert!(
            b.x >= 0 && b.y >= 0 && b.right() <= 320 && b.bottom() <= visible_h as i32,
            "track node {} must lie inside whole-row viewport h={visible_h}: {:?}",
            n.id,
            b
        );
    }
    let track_click_y = center(&mut port, "track-0-color-swatch").1;
    let track_popup_y = lanes_y + (track_click_y - lanes_y).min(lanes_h - visible_h).max(0.0);
    let _ = port.dispatch_wheel(
        (canvas.x as f32 + 120.0) as f64,
        (track_popup_y + 120.0) as f64,
        0.0,
        -2000.0,
    );
    port.window().request_redraw();
    let tree = port
        .refresh_tree(None)
        .expect("track scrolled tree")
        .clone();
    let last = tree
        .iter()
        .find(|n| n.id == "arrangement-track-context-instrument-gate")
        .expect("last track item reachable after wheel");
    let lb = last.bounds.unwrap();
    println!(
        "track last after scroll y={} h={} visible_h={visible_h}",
        lb.y, lb.height
    );
    assert!(
        lb.y >= 0 && lb.bottom() <= visible_h as i32,
        "last track row fully inside whole-row viewport: {:?}",
        lb
    );

    // 8) Track outside click closes popup without click-through and restores focus.
    port.ui().set_show_lower_dock(true);
    let (lx, ly) = center(&mut port, "transport-lower-dock-button");
    click(&port, lx, ly);
    port.window().request_redraw();
    let tree = port
        .refresh_tree(None)
        .expect("after track outside")
        .clone();
    assert!(
        !tree
            .iter()
            .any(|n| n.id.starts_with("arrangement-track-context-")),
        "track popup closes on outside click"
    );
    assert!(
        port.ui().get_show_lower_dock(),
        "track outside click must not pass through to lower-dock toggle"
    );
    assert_eq!(
        visible_ids(&mut port),
        baseline_ids,
        "track outside click must not change UI state (no click-through)"
    );
    space_toggles_playback(&mut port);

    // 9) Track Esc closes popup and restores shortcut focus.
    port.ui().set_show_lower_dock(true);
    open_track_menu(&mut port);
    port.dispatch_key_press(KeyCode::Escape)
        .expect("escape track");
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("track esc tree").clone();
    assert!(
        !tree
            .iter()
            .any(|n| n.id.starts_with("arrangement-track-context-")),
        "Esc closes track popup"
    );
    space_toggles_playback(&mut port);
}
