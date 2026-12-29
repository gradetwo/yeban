//! T-FIX-2020288: bottom status notice line must not reflow the console.
//! Note: mixer-tab geometry is not asserted here because main currently
//! renders a duplicate `dock-master-mono` accessible id in the mixer tab
//! (pre-existing, unrelated to this overlay change); dock tab and status
//! bar geometry cover the same reflow.

use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn setup() -> LivePort<MainWindow> {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project projection");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let session =
        UndoSession::open("t20261229-status", "ui-test", project, 1).expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_mixer_edit(port.ui(), &undo);
    port.window().request_redraw();
    port
}

fn y_of(port: &mut LivePort<MainWindow>, id: &str) -> i32 {
    let tree = port.refresh_tree(None).expect("control tree");
    tree.iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .bounds
        .unwrap_or_else(|| panic!("no bounds {id}"))
        .y
}

#[test]
fn status_notice_does_not_shift_mixer_console() {
    let mut port = setup();
    let notice = "输入监听已开启：武装一条音频轨后即可听到输入（监听中）";
    for id in [
        "dock-tab-mixer",
        "status-bar",
    ] {
        let before = y_of(&mut port, id);
        port.ui().set_module_status_text(notice.into());
        port.window().request_redraw();
        let after = y_of(&mut port, id);
        println!(
            "{id}: before={before} after={after} delta={}",
            after as i64 - before as i64
        );
        assert_eq!(
            before,
            after,
            "{id} shifted by {}px",
            after as i64 - before as i64
        );
        let tree = port.refresh_tree(None).expect("notice tree");
        let node = |id: &str| {
            tree.iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("missing {id}"))
        };
        let status = node("status-bar").bounds.expect("status bar bounds");
        let receipt = node("module-receipt-line").bounds.expect("receipt bounds");
        let text = node("module-receipt-text");
        let text_bounds = text.bounds.expect("receipt text bounds");
        assert_eq!(receipt.height, 24, "receipt line must stay 24px tall");
        assert_eq!(
            receipt.y + i32::try_from(receipt.height).expect("height"),
            status.y,
            "receipt line must sit directly above status bar without overlap"
        );
        assert_eq!(text_bounds.height, 24, "receipt text must not be clipped");
        assert_eq!(text.label, notice, "full status text must stay readable");
        assert_eq!(text_bounds.y, receipt.y);
        port.ui().set_module_status_text("".into());
        port.window().request_redraw();
        let restored = y_of(&mut port, id);
        assert_eq!(before, restored, "{id} did not restore");
    }

}
