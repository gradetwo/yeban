//! T-FIX-2020641（ISS-MYA608SH-1FEED0）：导出关闭确认弹层必须真模态，
//! 弹层打开期间底层导出对话框控件（取消/运行/格式/时长/路径/关闭）不可交互；
//! 后台导出状态复位（取消/完成）时弹层同步消失，不得继续显示“仍在后台进行”；
//! 弹层两路（取消导出并关闭 / 继续后台，关闭设置）仍可用。

use std::cell::Cell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::{LivePort, Size};

type Port = LivePort<MainWindow>;

fn build_port() -> Port {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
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

fn click(port: &Port, x: f32, y: f32) {
    let pos = LogicalPosition::new(x, y);
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
}

fn has_node(port: &mut Port, id: &str) -> bool {
    port.window().request_redraw();
    port.refresh_tree(None)
        .expect("tree")
        .iter()
        .any(|node| node.id == id)
}

fn click_id(port: &mut Port, id: &str) {
    let (x, y) = center(port, id);
    click(port, x, y);
}

#[test]
fn close_prompt_blocks_underlying_controls_and_clears_on_export_reset() {
    let mut port = build_port();
    let cancelled = Rc::new(Cell::new(0_u32));
    let closed = Rc::new(Cell::new(0_u32));
    let ran = Rc::new(Cell::new(0_u32));
    {
        let cancelled = Rc::clone(&cancelled);
        port.ui()
            .on_cancel_export_wav(move || cancelled.set(cancelled.get() + 1));
        let closed = Rc::clone(&closed);
        port.ui()
            .on_close_export_wav(move || closed.set(closed.get() + 1));
        let ran = Rc::clone(&ran);
        port.ui().on_export_wav(move || ran.set(ran.get() + 1));
    }
    port.ui().set_export_wav_open(true);
    port.ui().set_export_wav_exporting(true);
    port.ui().set_export_wav_progress(40);
    port.ui().set_export_wav_seconds("3601".into());

    // 点右上角 X：导出中应弹出关闭确认弹层。
    click_id(&mut port, "export-wav-close-button");
    assert!(
        has_node(&mut port, "export-wav-close-prompt"),
        "exporting click on close must open close-prompt"
    );

    // 弹层打开期间点底层取消/运行/格式/时长/关闭：全部不可达（遮罩拦截）。
    click_id(&mut port, "export-wav-cancel-button");
    assert_eq!(
        cancelled.get(),
        0,
        "underlying cancel button must not fire while close-prompt is open"
    );
    assert!(
        port.ui().get_export_wav_exporting(),
        "export must still be in flight"
    );

    click_id(&mut port, "export-wav-run-button");
    assert_eq!(
        ran.get(),
        0,
        "underlying run button must not fire under close-prompt"
    );
    click_id(&mut port, "export-wav-format-flac");
    assert_eq!(
        port.ui().get_export_wav_format(),
        "wav",
        "underlying format button must not react under close-prompt"
    );
    click_id(&mut port, "export-wav-seconds-input");
    assert_ne!(
        port.ui().get_export_wav_focused_field(),
        3,
        "underlying seconds input must not gain focus under close-prompt"
    );
    click_id(&mut port, "export-wav-close-button");
    assert!(
        has_node(&mut port, "export-wav-close-prompt"),
        "underlying close button must not dismiss close-prompt"
    );

    // 弹层第一路：取消导出并关闭 —— 既有回调仍生效，弹层关闭。
    click_id(&mut port, "export-wav-cancel-and-close-button");
    assert_eq!(
        cancelled.get(),
        1,
        "cancel-and-close must invoke cancel once"
    );
    assert_eq!(closed.get(), 1, "cancel-and-close must invoke close once");
    assert!(
        !has_node(&mut port, "export-wav-close-prompt"),
        "cancel-and-close must hide close-prompt"
    );

    // 弹层第二路：继续后台，关闭设置 —— 不取消，弹层关闭。
    click_id(&mut port, "export-wav-close-button");
    assert!(has_node(&mut port, "export-wav-close-prompt"));
    click_id(&mut port, "export-wav-continue-background-button");
    assert_eq!(
        cancelled.get(),
        1,
        "continue-background must not cancel export"
    );
    assert_eq!(
        closed.get(),
        2,
        "continue-background must invoke close once"
    );
    assert!(
        !has_node(&mut port, "export-wav-close-prompt"),
        "continue-background must hide close-prompt"
    );

    // 弹层打开后后台导出复位（取消/完成）：弹层必须同步消失，不能继续称“仍在后台进行”。
    click_id(&mut port, "export-wav-close-button");
    assert!(has_node(&mut port, "export-wav-close-prompt"));
    port.ui().set_export_wav_exporting(false);
    assert!(
        !port.ui().get_export_wav_exporting(),
        "export flag must reset"
    );
    assert!(
        !has_node(&mut port, "export-wav-close-prompt"),
        "close-prompt must auto-dismiss when exporting resets to false"
    );
}
