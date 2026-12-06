//! T-FIX-2006460 live UI 判据：走带栏必须同时显示整数 BPM 读数与两位小数读数。
//!
//! 整数读数读宿主投影的 `bpm-val`（`apply_view` 用 `bpm_millis` 四舍五入）；
//! 两位小数仍读 `transport-tempo-value` 的 `bpm-display`，两者互不改写。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::UiTestPort as _;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, artifact_dir};

fn build_rig(view: &ViewState) -> LivePort<MainWindow> {
    let scene = DemoScene::from_view(view);
    let view_for_window = view.clone();
    LivePort::new(
        Size::new(1366, 768),
        Permission::Interactive,
        None,
        move || host::build_main_window(&view_for_window, &scene),
    )
    .expect("LivePort 必须成功装配 MainWindow")
}

fn label(port: &mut LivePort<MainWindow>, id: &str) -> String {
    let tree = port.refresh_tree(None).expect("必须能抓走带栏控件树");
    tree.find_by_id(id)
        .unwrap_or_else(|| panic!("走带栏必须声明 {id}"))
        .label
        .clone()
}

#[test]
fn integer_bpm_readout_is_visible_and_tracks_tempo() {
    let mut view = ViewState::demo();
    view.bpm = 132.5;
    view.bpm_display = "132.50".into();
    view.bpm_millis = 132_500;

    let mut port = build_rig(&view);
    assert_eq!(
        label(&mut port, "transport-bpm-integer"),
        "133",
        "132.5 BPM 的整数读数必须按四舍五入显示 133"
    );
    assert_eq!(
        label(&mut port, "transport-tempo-value"),
        "132.50",
        "整数读数不得改写两位小数读数"
    );

    let tree = port.refresh_tree(None).expect("control tree");
    let integer = tree
        .find_by_id("transport-bpm-integer")
        .and_then(|node| node.bounds)
        .expect("整数读数必须有可见几何");
    assert!(integer.width > 0, "整数读数必须实际绘制：{integer:?}");

    let dir = artifact_dir();
    std::fs::create_dir_all(&dir).expect("artifact directory");
    let png = dir.join("t2006460-bpm-integer-1366.png");
    let tree_json = tree.dump_json();
    let png_bytes = port.capture_png().expect("render live window");
    std::fs::write(&png, png_bytes).expect("write screenshot");
    std::fs::write(png.with_extension("json"), tree_json).expect("write control tree");
    println!("T2006460_SCREENSHOT={}", png.display());

    for bpm in [124, 128, 140] {
        port.ui().set_bpm_val(bpm);
        assert_eq!(
            label(&mut port, "transport-bpm-integer"),
            bpm.to_string(),
            "整数读数必须随 bpm-val 切换同步"
        );
        assert_eq!(
            label(&mut port, "transport-tempo-value"),
            "132.50",
            "切换整数速度不得改写两位小数读数"
        );
    }
}
