//! T-FIX-2021023 (ISS-MYBOSR09-60C3A7): GUI MusicXML import completion receipt
//! must disclose the same loss summary as MCP (`lossTotal`, ignored/unsupported
//! counts) and offer an expandable detail entry instead of a bare "完成".

use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn node_value(port: &mut LivePort<MainWindow>, id: &str) -> String {
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

#[test]
fn musicxml_gui_receipt_discloses_loss_total_and_expandable_details() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session =
        UndoSession::open("t20270102_tfix_2021023", "ui-test", project.clone(), 1).expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let mut port = port;
    let fixture_path = fixture("t20270102_musicxml_loss.musicxml");
    let _midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths {
            import_musicxml: fixture_path.clone(),
            ..ModulePaths::default()
        },
        Rc::new(NoPicker),
    );
    port.ui().invoke_import_musicxml();
    let status = port.ui().get_module_status_text().to_string();
    let detail = port.ui().get_module_import_losses().to_string();
    assert!(
        status.contains("导入 MusicXML 完成") && status.contains("项未导入"),
        "GUI completion receipt must disclose loss count: {status}"
    );
    assert!(
        status.contains("忽略") && status.contains("未支持"),
        "GUI receipt must name ignored/unsupported counts: {status}"
    );
    assert!(
        detail.contains("lossTotal=") && detail.contains("ignoredDetail="),
        "expanded detail must carry lossTotal and ignored detail: {detail}"
    );
    assert!(
        detail.contains("unsupportedDetail=") && detail.contains("clef"),
        "expanded detail must carry unsupported clef detail: {detail}"
    );
    let receipt = node_value(&mut port, "module-receipt-text");
    assert_eq!(receipt, status);
    let tree = port.refresh_tree(None).expect("tree");
    assert!(
        tree.find_by_id("module-import-losses-toggle").is_some(),
        "loss disclosure needs a visible expand/view entry"
    );
    port.ui().set_module_import_losses_open(true);
    let expanded = node_value(&mut port, "module-receipt-text");
    assert_eq!(
        expanded, detail,
        "expanded receipt must show full loss detail"
    );
    let _ = fixture_path;
}
