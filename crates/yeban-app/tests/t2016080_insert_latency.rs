//! T-FIX-2016080 诊断：真实 MainWindow + 设备架接线下的插入耗时。
//! 运行：cargo test -p yeban-app --features ui-test-port --test t2016080_insert_latency -- --nocapture

use slint::Model as _;
use std::rc::Rc;
use std::time::Instant;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

#[test]
fn measure_insert_eq_and_reverb() {
    let mut project = demo_project();
    use std::str::FromStr as _;
    // 放大工程：给一条 MIDI 片段塞 3 万音符，模拟真实工程的投影规模。
    let midi_clip = project
        .clip_pool
        .values_mut()
        .find_map(|entry| match &mut entry.content {
            yeban_model::project::ClipContent::Midi { notes } => Some(notes),
            _ => None,
        })
        .expect("演示工程有 MIDI 片段");
    for i in 0..30_000u32 {
        let id = yeban_model::EntityId::from_str(&format!("01J8ZQ{i:020}")).expect("note id");
        midi_clip.insert(
            id,
            yeban_model::music::MidiNote {
                id,
                start_tick: u64::from(i) * 20,
                duration_ticks: 10,
                pitch: 60,
                velocity: 100,
                channel: None,
                probability: None,
                ratchet: None,
                micro_timing_ticks: None,
                slide: None,
                pitch_bend_curve: Vec::new(),
                syllable: None,
                phonemes: Vec::new(),
                detune_cents: None,
            },
        );
    }
    let track = project
        .tracks
        .values()
        .find(|track| track.name == "鼓")
        .expect("演示工程有鼓轨");
    let track_id = track.id.to_canonical_string();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 主窗口");
    {
        let ui = port.ui();
        host::apply_view(ui, &view, 1600.0, 0.0);
        ui.set_selected_track_id(track_id.as_str().into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t2016080", "test", project.clone(), 1).expect("undo session"),
    ));
    host::wire_device_rack(port.ui(), &undo);
    for (name, call) in [("eq", 0u8), ("reverb", 1u8)] {
        let ui = port.ui();
        let start = Instant::now();
        if call == 0 {
            ui.invoke_device_insert_eq();
        } else {
            ui.invoke_device_insert_reverb();
        }
        let elapsed = start.elapsed();
        let count = undo
            .with_project(|p| p.tracks.get(&track.id).map_or(0, |t| t.devices.len()))
            .unwrap_or(0);
        let card = ui.get_device_names().row_count();
        let frame_start = Instant::now();
        let _ = port.capture_png();
        let frame_elapsed = frame_start.elapsed();
        eprintln!(
            "INSERT {name}: elapsed={elapsed:?} frame={frame_elapsed:?} model_devices={count} ui_rows={card}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(25),
            "插入 {name} 核心路径必须 <25ms，实际 {elapsed:?}"
        );
        assert_eq!(card, count, "设备架行数必须与模型一致");
    }
}

#[test]
fn param_commit_updates_model_and_missing_target_is_loud() {
    let project = demo_project();
    let track = project
        .tracks
        .values()
        .find(|track| track.name == "鼓")
        .expect("演示工程有鼓轨");
    let track_id = track.id.to_canonical_string();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 主窗口");
    {
        let ui = port.ui();
        host::apply_view(ui, &view, 1600.0, 0.0);
        ui.set_selected_track_id(track_id.as_str().into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t2016080", "test", project.clone(), 1).expect("undo session"),
    ));
    host::wire_device_rack(port.ui(), &undo);
    port.ui().invoke_device_insert_reverb();
    let (device_id, param_name, old_value) = {
        let project = undo.project();
        let rack = project
            .tracks
            .get(&track.id)
            .expect("鼓轨仍在")
            .devices
            .last()
            .expect("刚插入 Reverb");
        let device_id = rack.id.to_canonical_string();
        eprintln!(
            "REVERB params: {:?}",
            rack.params
                .iter()
                .map(|p| (&p.name, p.value))
                .collect::<Vec<_>>()
        );
        let param = rack
            .params
            .iter()
            .find(|p| p.name.to_ascii_lowercase().contains("decay"))
            .expect("Reverb decay");
        (device_id, param.name.clone(), param.value)
    };
    port.ui().set_playing(true);
    assert!(
        host::commit_device_param(port.ui(), &undo, &device_id, &param_name, 0.77),
        "参数提交应成功"
    );
    let after = undo
        .with_project(|project| {
            project
                .tracks
                .get(&track.id)
                .and_then(|t| t.devices.last())
                .and_then(|d| d.params.iter().find(|p| p.name == param_name))
                .map(|p| p.value)
        })
        .flatten();
    assert!(
        (after.unwrap_or(old_value) - 0.77).abs() < f32::EPSILON,
        "模型参数必须变成 0.77"
    );
    assert!(
        !host::commit_device_param(port.ui(), &undo, "no-such-device", "no-such-param", 0.1),
        "不存在的目标必须返回 false"
    );
    assert!(
        port.ui().get_toast_is_error(),
        "参数未找到时必须显示错误提示"
    );
    assert!(
        port.ui().get_toast_message().contains("参数未找到"),
        "提示必须说明参数未找到"
    );
}
