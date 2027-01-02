//! T-FIX-2020293 (ISS-MY88YIFS-D7F8CA): GUI WAV export gains arbitrary
//! start/end (seconds or ticks) and chapter-section ranges, reusing the shared
//! `render_master` range semantics; out-of-range/inverted ranges are rejected
//! loudly and tail overruns are disclosed as warnings.
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20261230_tfix_2020293`

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_model::{EntityId, SectionV3};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<MainWindow>;

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-gui-tfix-2020293-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn three_chapter_project() -> yeban_model::YebanProjectV1 {
    let mut project = demo_project();
    project.sections.clear();
    for (name, start, end) in [
        ("Ch1", 0u64, 3200u64),
        ("Ch2", 3200, 6400),
        ("Ch3", 6400, 9600),
    ] {
        let id = EntityId::new();
        project.sections.insert(
            id,
            SectionV3 {
                id,
                name: name.to_owned(),
                start_tick: start,
                end_tick: end,
                color: None,
            },
        );
    }
    // Strip devices/automation so section slices are comparable to the full
    // render without effect-tail differences (content itself stays intact).
    for track in project.tracks.values_mut() {
        track.devices.clear();
        track.automation_lanes.clear();
    }
    project
}

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session =
        UndoSession::open("t20261230_tfix_2020293", "ui-test", project.clone(), 1).expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    Harness {
        port,
        undo,
        _midi: midi,
    }
}

fn open_dialog(harness: &mut Harness) {
    let ui = harness.port.ui();
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.set_export_wav_path_auto(false);
    ui.set_export_wav_format("wav".into());
    ui.set_export_wav_bit_depth("24".into());
    ui.set_export_wav_channels("2".into());
    ui.set_export_wav_limiter(false);
    let _ = harness
        .port
        .refresh_tree(None)
        .expect("initial export control tree");
}

fn wait_for_wav(path: &Path, expected_frames: usize) -> (Vec<f32>, usize, u32) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if path.is_file()
            && !yeban_app::host::wav_export_in_flight()
            && let Ok((samples, channels, sample_rate, _desc)) =
                yeban_render::wav::read_plain_wav_f32(path)
        {
            let frames = samples.len() / usize::from(channels.max(1));
            if frames == expected_frames {
                return (samples, usize::from(channels), sample_rate);
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {} with {} frames",
                path.display(),
                expected_frames
            );
        }
        std::thread::sleep(Duration::from_millis(20));
        yeban_app::ui_scheduler::pump();
    }
}

fn export_to(harness: &mut Harness, path: &Path, expected_frames: usize) -> (Vec<f32>, usize, u32) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let ui = harness.port.ui();
    ui.set_export_wav_path(path.to_string_lossy().into_owned().into());
    ui.set_export_wav_path_auto(false);
    ui.invoke_export_wav();
    wait_for_wav(path, expected_frames)
}

#[test]
fn export_dialog_exposes_custom_and_section_range_controls() {
    let project = three_chapter_project();
    let mut harness = boot(&project);
    open_dialog(&mut harness);
    let tree = harness.port.refresh_tree(None).expect("control tree");
    for id in [
        "export-wav-range-custom",
        "export-wav-range-section",
        "export-wav-custom-start-input",
        "export-wav-custom-end-input",
        "export-wav-section-button",
    ] {
        assert!(
            tree.find_by_id(id).is_some(),
            "export dialog must expose range control `{id}`"
        );
    }
    let readout = harness.port.ui().get_export_wav_range_readout();
    assert!(
        readout.contains("全曲") && readout.contains("5.000"),
        "fresh dialog readout should describe the whole song: {readout}"
    );
    let _ = harness.undo;
}

#[test]
fn section_and_custom_ranges_resolve_readouts_errors_and_warnings() {
    let project = three_chapter_project();
    let mut harness = boot(&project);
    open_dialog(&mut harness);

    let ui = harness.port.ui();
    ui.invoke_select_export_range("section".into());
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("章节区段") && readout.contains("Ch1") && readout.contains("1.666667"),
        "first chapter readout: {readout}"
    );
    assert_eq!(ui.get_export_wav_section_index(), 0);

    ui.invoke_export_wav_section_step(1);
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("Ch2")
            && readout.contains("1.666667–3.333333")
            && readout.contains("1.666667"),
        "second chapter readout: {readout}"
    );
    assert_eq!(ui.get_export_wav_section_index(), 1);

    // Custom range in seconds: 0s..4.0s = 192000 frames.
    ui.set_export_wav_custom_start("0s".into());
    ui.set_export_wav_custom_end("4.0s".into());
    ui.invoke_select_export_range("custom".into());
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("自定义起止")
            && readout.contains("0.000–4")
            && readout.contains("4.000 秒"),
        "custom seconds readout: {readout}"
    );

    // Custom range in ticks must follow the same tick→frame mapping.
    ui.set_export_wav_custom_start("3200t".into());
    ui.set_export_wav_custom_end("6400tick".into());
    ui.invoke_export_wav_custom_range_edited();
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("1.666667–3.333333")
            && readout.contains("1.666667 秒")
            && !readout.contains("警告"),
        "custom tick range readout: {readout}"
    );

    // Inverted range must be rejected loudly, not silently clamped/full.
    ui.set_export_wav_custom_start("10s".into());
    ui.set_export_wav_custom_end("7.000s".into());
    ui.invoke_export_wav_custom_range_edited();
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("自定义起止") && readout.contains("必须小于") && readout.contains("拒绝"),
        "inverted range must be loudly rejected: {readout}"
    );
    let preflight = ui.get_export_wav_preflight();
    assert!(
        preflight.contains("预检未完成") || preflight.contains("预检 ·"),
        "preflight must not report a valid range: {preflight}"
    );

    // Tail overrun clamps to content end and discloses a warning.
    ui.set_export_wav_custom_start("0s".into());
    ui.set_export_wav_custom_end("99s".into());
    ui.invoke_export_wav_custom_range_edited();
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("0.000–5") && readout.contains("警告") && readout.contains("钳位"),
        "tail overrun must clamp with visible warning: {readout}"
    );
    let _ = harness.undo;
}

#[test]
fn three_chapter_exports_and_custom_tick_export_match_full_slice() {
    let project = three_chapter_project();
    let dir = scratch_dir("chapters");
    let mut harness = boot(&project);
    open_dialog(&mut harness);

    // Full render: 5s content (no implicit 2s export tail after ISS-MYA06CUE-D69B04) = 240000 frames @ 48k.
    let full_path = dir.join("full.wav");
    harness.port.ui().invoke_select_export_range("full".into());
    let (full_samples, full_channels, _rate) = export_to(&mut harness, &full_path, 240_000);

    let mut section_samples = Vec::new();
    let mut section_paths = Vec::new();
    for index in 0..3usize {
        let ui = harness.port.ui();
        if index == 0 {
            ui.set_export_wav_section_index(0);
            ui.invoke_select_export_range("section".into());
        } else {
            ui.invoke_export_wav_section_step(1);
            assert_eq!(ui.get_export_wav_section_index(), index as i32);
        }
        let readout = ui.get_export_wav_range_readout();
        let name = format!("Ch{}", index + 1);
        assert!(
            readout.contains(&name),
            "section readout must mention {name}: {readout}"
        );
        let path = dir.join(format!("section-{index}.wav"));
        let frames = 80_000usize;
        let (samples, channels, rate) = export_to(&mut harness, &path, frames);
        assert_eq!(channels, full_channels);
        assert_eq!(rate, 48_000);
        assert!(
            samples.iter().any(|sample| sample.abs() > 1e-4),
            "section {index} must contain audible content"
        );
        section_samples.push(samples);
        section_paths.push(path);
    }

    // Each chapter's audio must match the same frame slice of the whole-song
    // render (skip the final 5ms tail fade at the chapter end).
    let frames_per_chapter = 80_000usize;
    let channels = full_channels;
    let compare_frames = frames_per_chapter - 240;
    for (index, samples) in section_samples.iter().enumerate() {
        let base = index * frames_per_chapter * channels;
        let mut peak_diff = 0.0f32;
        for offset in 0..compare_frames * channels {
            let diff = (samples[offset] - full_samples[base + offset]).abs();
            if diff > peak_diff {
                peak_diff = diff;
            }
        }
        assert!(
            peak_diff < 5e-4,
            "chapter {} slice mismatch vs full render: peak diff {peak_diff}",
            index + 1
        );
    }

    // Custom tick range 3200t..6400t must be byte-identical to Ch2 (same
    // shared range resolution + deterministic dither phase).
    {
        let ui = harness.port.ui();
        ui.set_export_wav_custom_start("3200t".into());
        ui.set_export_wav_custom_end("6400t".into());
        ui.invoke_select_export_range("custom".into());
    }
    let custom_path = dir.join("custom-3200t-6400t.wav");
    let _ = export_to(&mut harness, &custom_path, 80_000);
    assert_eq!(
        std::fs::read(&custom_path).expect("custom wav"),
        std::fs::read(&section_paths[1]).expect("ch2 wav"),
        "custom tick range 3200t..6400t must produce the same bytes as chapter Ch2"
    );

    // Custom seconds range 0s..4.0s = 192000 frames.
    {
        let ui = harness.port.ui();
        ui.set_export_wav_custom_start("0s".into());
        ui.set_export_wav_custom_end("4.0s".into());
        ui.invoke_select_export_range("custom".into());
    }
    let seconds_path = dir.join("custom-0s-4s.wav");
    let (seconds_samples, channels, _rate) = export_to(&mut harness, &seconds_path, 192_000);
    assert_eq!(channels, full_channels);
    assert!(seconds_samples.iter().any(|sample| sample.abs() > 1e-4));
    let _ = harness.undo;
    let _ = std::fs::remove_dir_all(&dir);
}
