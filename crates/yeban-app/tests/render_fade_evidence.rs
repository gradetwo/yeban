//! T-FIX-2008095 渲染证据：真实生产窗口的片段 fade 范围着色。
//!
//! 走 `yeban-ui-test-port` 的 Tier-1 软件光栅化，不是静态图。输出
//! `target/ui-test-port/fade-1x.png`；3x 放大裁切由交付包内脚本从**同一帧**
//! 按运行时控件树里的音频片段矩形派生（最近邻放大，不另造像素）。

use std::time::{Duration, Instant};

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::ClipContent;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_ui_test_port::UiTestPort;
use yeban_ui_test_port::image::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, write_artifact};

const WINDOW: Size = Size::new(1920, 1080);

#[test]
fn fade_range_shading_is_rendered_from_solid_bridge_color() {
    let mut project = filled_project();
    let assets = filled_project_assets();
    for (hash, bytes) in &assets {
        yeban_app::waveform_cache::spawn_batch(vec![(hash.to_string(), bytes.clone())]);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !yeban_app::waveform_cache::is_idle() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(yeban_app::waveform_cache::is_idle(), "波形分析批次必须结束");
    assert!(
        assets
            .iter()
            .all(|(hash, _)| yeban_app::waveform_cache::is_cached(&hash.to_string())),
        "夹具音频必须完成包络分析"
    );
    let _ = yeban_app::waveform_cache::take_finished();

    // 给第一条音频摆放写入可辨识的淡入/淡出，并保证两者之和不超过时值。
    let mut audio_seen = 0usize;
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            let is_audio = project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }));
            if is_audio {
                // 拉长到 2 秒（64 px @30 tpp），让两侧 fade 范围与波形同屏可辨。
                placement.duration_ticks = placement.duration_ticks.max(1920);
                placement.fade_in_ticks = Some(480);
                placement.fade_out_ticks = Some(320);
                audio_seen += 1;
            }
        }
    }
    assert!(audio_seen > 0, "filled_project 必须有音频摆放");

    let view = ViewState::from_project(&project).expect("夹具必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    let _: &MainWindow = port.ui();

    // 等首帧绘制；Tier-1 的 capture 会按需重绘。
    let image = port.window().capture().expect("真实窗口截图");
    let path = write_artifact("fade-1x", &image).expect("PNG 落盘");
    eprintln!(
        "[fade-evidence] image={:?} path={}",
        image.size(),
        path.display()
    );

    // 找出**音频**片段 header 的真实布局矩形，供 3x 裁切脚本使用。
    let audio_id = view
        .clips
        .iter()
        .find(|clip| clip.content == "audio")
        .map(|clip| format!("clip-{}-header", clip.placement_id))
        .expect("视图中必须有音频片段");
    let header = port
        .tree()
        .iter()
        .find(|node| node.id == audio_id)
        .and_then(|node| node.bounds)
        .expect("音频片段 header 必须在运行时控件树中且有布局矩形");
    eprintln!("[fade-evidence] audio_id={audio_id} header_bounds={header:?}");

    // 着色不是只"传了字段"：在真实 framebuffer 的片段内容行上，必须出现
    // Rust 侧 `clip_fade_color` 算出的那个**实色**像素（不是 alpha 叠层）。
    let blocks = port.ui().get_timeline_blocks();
    let block = (0..blocks.row_count())
        .filter_map(|i| blocks.row_data(i))
        .find(|block| {
            audio_id
                .strip_prefix("clip-")
                .and_then(|id| id.strip_suffix("-header"))
                == Some(block.clip_ulid.as_str())
        })
        .expect("音频片段必须进 timeline-blocks");
    let expected = [
        block.fade_color.red(),
        block.fade_color.green(),
        block.fade_color.blue(),
    ];
    eprintln!(
        "[fade-evidence] block base={:?} fade={:?}",
        block.base_color, block.fade_color
    );
    let row = u32::try_from(header.y + 30).expect("行坐标非负");
    let x0 = u32::try_from((header.x - 12).max(0)).expect("左界非负");
    let x1 = u32::try_from(header.x).expect("左界非负") + header.width + 12;
    let mut matched = 0usize;
    for x in x0..x1 {
        if image.pixel(x, row) == Some(expected) {
            matched += 1;
        }
    }
    assert!(
        matched > 0,
        "片段内容区必须出现实色 fade 着色 rgb=({},{},{}), row={row}",
        expected[0],
        expected[1],
        expected[2]
    );
    eprintln!(
        "[fade-evidence] fade_color_rgb=({},{},{}) matched_px={matched}",
        expected[0], expected[1], expected[2]
    );
    let header_path = yeban_ui_test_port::render::artifact_dir().join("fade-header.txt");
    std::fs::write(
        &header_path,
        format!(
            "{},{},{},{}\n",
            header.x, header.y, header.width, header.height
        ),
    )
    .expect("写裁切矩形");
    eprintln!("[fade-evidence] header_path={}", header_path.display());
}
