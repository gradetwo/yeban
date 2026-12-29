//! T-FIX-2020294: sound library manager guards.
//! Six-pack fixture: per-key filter stays within frame budget; a 0-file entry is
//! disabled with visible reason and refuses Download; no fake audition button.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::{SoundCatalogHook, SoundInstalledScanHook, SoundInstalledSnapshot};
use yeban_app::scene::DemoScene;
use yeban_app::sound_library::Catalog;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const SIX_PACK_IDS: [&str; 6] = [
    "karoryfer-big-rusty-drums",
    "body-percussion",
    "salamander-grand",
    "freepats-electric-bass-yr",
    "vsco2ce",
    "salamander-grand-piano",
];

fn six_pack_catalog() -> Catalog {
    let sounds = yeban_app::builtin_sounds::load_builtin_sounds().expect("builtin manifest");
    let packs = SIX_PACK_IDS
        .iter()
        .map(|wanted| {
            let sound = sounds
                .iter()
                .find(|sound| sound.id == *wanted)
                .unwrap_or_else(|| panic!("missing builtin sound {wanted}"));
            yeban_app::builtin_sounds::catalog_pack(sound)
        })
        .collect();
    Catalog { packs }
}

fn open_soundlib(port: &mut LivePort<MainWindow>) {
    port.ui().invoke_open_sound_library();
    port.window().request_redraw();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        std::thread::sleep(Duration::from_millis(5));
        port.ui().invoke_sound_library_drain_requested();
        let _ = port.refresh_tree(None).expect("tree");
        if port.ui().get_sound_catalog_state() == 1 && !port.ui().get_sound_library_scanning() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sound library timeout state={} scanning={}",
            port.ui().get_sound_catalog_state(),
            port.ui().get_sound_library_scanning()
        );
    }
}

fn setup() -> LivePort<MainWindow> {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let view_rc = Rc::new(RefCell::new(view.clone()));
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("window");
    let session = UndoSession::open("soundlib-guards", "ui-test", project, 1).expect("session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_sidebar_contents(port.ui(), view_rc);
    host::wire_asset_pool_placement(port.ui(), Rc::clone(&undo));
    let catalog = six_pack_catalog();
    let catalog_hook: SoundCatalogHook = std::sync::Arc::new(move || {
        Ok::<_, yeban_app::sound_library::CatalogError>(catalog.clone())
    });
    let scan_hook: SoundInstalledScanHook =
        std::sync::Arc::new(|_, _, _| Ok(Some(SoundInstalledSnapshot::default())));
    host::wire_sound_library_dialog_with_installed_scan(
        port.ui(),
        Some(undo),
        scan_hook,
        catalog_hook,
    );
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("init tree");
    port
}

#[test]
fn six_pack_filter_stays_within_frame_budget() {
    let mut port = setup();
    open_soundlib(&mut port);
    assert_eq!(
        port.ui().get_sound_pack_ids().row_count(),
        SIX_PACK_IDS.len()
    );
    let mut samples = Vec::new();
    for query in [
        "p", "pi", "pia", "pian", "piano", "pian", "pia", "pi", "p", "",
    ] {
        port.ui().set_sound_library_search(query.into());
        let started = Instant::now();
        port.ui().invoke_sound_library_filter_changed(query.into());
        samples.push((
            query,
            started.elapsed(),
            port.ui().get_sound_pack_ids().row_count(),
        ));
    }
    let mut times: Vec<Duration> = samples.iter().map(|(_, elapsed, _)| *elapsed).collect();
    times.sort();
    let median = times[times.len() / 2];
    let max = *times.last().expect("times");
    println!(
        "six_pack_filter median_us={} max_us={} samples={:?}",
        median.as_micros(),
        max.as_micros(),
        samples
            .iter()
            .map(|(q, d, rows)| (*q, d.as_micros(), *rows))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        port.ui().get_sound_pack_ids().row_count(),
        SIX_PACK_IDS.len()
    );
    assert_eq!(times.len(), 10);
    assert!(
        median < Duration::from_millis(32) && max < Duration::from_millis(32),
        "6 条目录逐键过滤超过 32ms 帧预算：median={median:?} max={max:?}"
    );
}

#[test]
fn zero_file_pack_is_disabled_with_reason_and_refuses_download() {
    let mut port = setup();
    open_soundlib(&mut port);
    port.ui().set_sound_library_search("piano".into());
    port.ui()
        .invoke_sound_library_filter_changed("piano".into());
    port.window().request_redraw();
    let ids: Vec<String> = port
        .ui()
        .get_sound_pack_ids()
        .iter()
        .map(|s| s.to_string())
        .collect();
    let blocked_index = ids
        .iter()
        .position(|id| id == "salamander-grand-piano")
        .unwrap_or_else(|| panic!("piano filter missing V3 pack: {ids:?}"));
    let good_index = ids
        .iter()
        .position(|id| id == "salamander-grand")
        .expect("piano filter missing regular pack");
    let blocked: Vec<bool> = port.ui().get_sound_pack_blocked().iter().collect();
    assert!(blocked[blocked_index], "0 文件条目必须标记为不可下载");
    assert!(!blocked[good_index], "完整条目不得被误禁用");
    let reasons: Vec<String> = port
        .ui()
        .get_sound_pack_block_reasons()
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(
        reasons[blocked_index].contains("0 个文件") && reasons[blocked_index].contains("不可下载"),
        "禁用原因必须可见且说明 0 文件：{:?}",
        reasons[blocked_index]
    );

    let tree = port.refresh_tree(None).expect("dialog tree");
    let blocked_id = format!("sound-library-blocked-{blocked_index}");
    let blocked_node = tree
        .iter()
        .find(|node| node.id == blocked_id)
        .unwrap_or_else(|| panic!("缺少不可下载占位 {blocked_id}"));
    assert!(blocked_node.label.contains("不可下载"));
    assert!(
        tree.iter()
            .all(|node| node.id != format!("sound-library-download-button-{blocked_index}")),
        "0 文件条目不得保留可点击 Download 按钮"
    );
    assert!(
        tree.iter()
            .any(|node| node.id == format!("sound-library-download-button-{good_index}")),
        "完整条目必须保留 Download 按钮"
    );
    assert!(
        tree.iter()
            .any(|node| node.id == "sound-library-audition-note"
                && (node.label.contains("试听") || node.label.contains("Preview"))),
        "必须可见说明无音频预览通道，且不留假试听按钮"
    );
    assert!(
        tree.iter().all(
            |node| !node.id.to_ascii_lowercase().contains("audition-button")
                && !node.label.contains("试听按钮")
        ),
        "不得放置不可用的假试听按钮"
    );

    // 即便绕过按钮直接调回调，也必须响亮拒绝且不进入下载态。
    port.ui()
        .invoke_sound_library_download("salamander-grand-piano".into());
    assert!(
        port.ui().get_sound_library_status_is_error(),
        "不可下载条目必须返回错误态状态"
    );
    let status = port.ui().get_sound_library_status();
    assert!(
        status.contains("未下载") && status.contains("0 个文件"),
        "拒绝状态必须说明原因，实际 {status:?}"
    );
    assert_eq!(port.ui().get_sound_downloading_id().as_str(), "");
}
