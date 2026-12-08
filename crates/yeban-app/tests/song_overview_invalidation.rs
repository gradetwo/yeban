//! T-FIX-2004995 回归判据：Songmap 在工程内容变化时失效旧分析，未分析完显示中性等待态，
//! 不再沿用「工程为空：暂无可渲染内容」；真空工程仍显示空状态；触发刷新后可完成新分析。
//!
//! ⚠ 单 `#[test]`：Slint 平台每线程只能装一次。

#![cfg(feature = "in-process-mcp")]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::{EditMark, EngineHost};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::song_overview::{
    self, EMPTY_PROJECT_STATUS, STALE_WAITING_STATUS, invalidate_song_overview_on_project_change,
};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_model::music::MidiNote;
use yeban_model::ops::Op;
use yeban_model::project::{
    ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, RoutingEdge, RoutingKind, TrackKind,
    TrackV3,
};
use yeban_model::samples::default_project;
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const NOW: u64 = 1_760_000_000_000;

fn drain_event_loop() {
    slint::quit_event_loop().expect("无头平台必须提供事件循环 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

fn wait_until_idle(state: &Rc<RefCell<song_overview::SongOverviewLive>>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        drain_event_loop();
        let in_flight = {
            let core = Arc::clone(&state.borrow().core);
            let core = core
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            core.in_flight
        };
        if !in_flight {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "等待总览后台分析完成超时（in_flight 仍为 true）"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn empty_project_shows_empty_state_and_adding_notes_invalidates_to_waiting_then_refreshes() {
    install_testing_backend_with_event_loop();

    let project = default_project();
    let master_id = project.master_bus_track_id;
    let view = ViewState::from_project(&project).expect("空工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");
    let live_view = Rc::new(RefCell::new(view));
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<t-fix-2004995>", "yeban-app", project, NOW).expect("打开会话"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    let state = song_overview::wire_song_overview(
        &ui,
        engine,
        Rc::clone(&live_view),
        Some(Rc::clone(&undo)),
    );

    // ① 真空工程必须显示中性空状态文案，不进回退态。
    assert_eq!(
        ui.get_song_overview_analysis_status().as_str(),
        EMPTY_PROJECT_STATUS,
        "空工程首帧必须显示中性空状态"
    );
    assert!(!ui.get_song_overview_score_only(), "空状态不是纯谱面回退态");

    // 未改工程内容时再调失效检查 ⇒ 幂等返回 false，仍保持空状态。
    let unchanged = undo.project();
    assert!(
        !invalidate_song_overview_on_project_change(
            &ui,
            &unchanged,
            EditMark::from_display(&undo.display()),
            &state
        ),
        "内容未变化时不得重复失效"
    );
    assert_eq!(
        ui.get_song_overview_analysis_status().as_str(),
        EMPTY_PROJECT_STATUS
    );

    // ② 建轨、建路由、放 MIDI 片段并写入音符（模拟新人新建空工程后建轨写音符）。
    let track_id = EntityId::new();
    let edge_id = EntityId::new();
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    let note_id = EntityId::new();

    let mut notes = BTreeMap::new();
    notes.insert(
        note_id,
        MidiNote {
            id: note_id,
            start_tick: 0,
            duration_ticks: 960,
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
        },
    );
    let track = TrackV3 {
        id: track_id,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        volume_db: 0.0,
        pan: 0.0,
        mute: false,
        solo: false,
        solo_safe: false,
        delay_samples: None,
        invert_polarity: None,
        tune_offset_cents: None,
        armed: None,
        frozen: None,
        folder_id: None,
        folder_collapsed: None,
        color: None,
        sampler: None,
        preset: None,
        devices: Vec::new(),
        lane_chains: Vec::new(),
        macros: Vec::new(),
        automation_lanes: BTreeMap::new(),
        clips: BTreeMap::new(),
    };
    let edge = RoutingEdge {
        id: edge_id,
        source_node: track_id,
        destination_node: master_id,
        kind: RoutingKind::TrackToBus,
        gain_db: None,
        source_lane: None,
        dest_lane: None,
    };
    let entry = ClipPoolEntry {
        id: clip_id,
        name: "Clip 1".to_owned(),
        content: ClipContent::Midi { notes },
    };
    let placement = ClipPlacement {
        id: placement_id,
        clip_id,
        start_tick: 0,
        duration_ticks: 3840,
        loop_config: LoopConfig {
            enabled: false,
            start_tick: 0,
            end_tick: 3840,
        },
        muted: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    undo.commit_ops(
        NOW + 1,
        "add track and note",
        vec![
            Op::AddTrack { track, index: None },
            Op::AddRoutingNode { node: track_id },
            Op::ConnectRouting { edge },
            Op::AddClip { clip: entry },
            Op::AddClipPlacement {
                track_id,
                placement,
            },
        ],
    )
    .expect("提交建轨写音符操作");

    let updated = undo.project();
    let fresh_view = ViewState::from_project(&updated).expect("新工程投影");
    *live_view.borrow_mut() = fresh_view;

    // 工程内容变化 ⇒ 旧分析失效，状态转中性等待态，不再沿用「工程为空」。
    assert!(
        invalidate_song_overview_on_project_change(
            &ui,
            &updated,
            EditMark::from_display(&undo.display()),
            &state
        ),
        "加入轨与音符后必须触发旧分析失效"
    );
    let waiting = ui.get_song_overview_analysis_status().to_string();
    assert_eq!(
        waiting, STALE_WAITING_STATUS,
        "新分析未完成时必须显示中性等待分析文案: {waiting}"
    );
    assert!(
        !waiting.contains("工程为空"),
        "加入音符后不得继续报工程为空: {waiting}"
    );
    {
        let core = Arc::clone(&state.borrow().core);
        let core = core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(core.stale, "失效后 core.stale 必须为 true");
    }

    // ③ 点击刷新入口（song-overview-refresh）⇒ 进入分析中，后台完成后清空等待态并产出新小节数。
    ui.invoke_song_overview_refresh();
    assert_eq!(
        ui.get_song_overview_analysis_status().as_str(),
        "分析中…",
        "触发刷新后应立即显示分析中"
    );
    wait_until_idle(&state);

    let after_refresh = ui.get_song_overview_analysis_status().to_string();
    assert!(
        !after_refresh.contains("工程为空"),
        "刷新后不得再显示工程为空: {after_refresh}"
    );
    assert!(
        !after_refresh.contains("等待分析"),
        "刷新完成后必须退出等待分析态: {after_refresh}"
    );
    assert!(
        ui.get_song_overview_total_bars() > 0,
        "刷新后总览小节数应 > 0"
    );
    {
        let core = Arc::clone(&state.borrow().core);
        let core = core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!core.stale, "刷新完成后 core.stale 必须清零");
    }

    // ④ 删除全部片段回到真空工程 ⇒ 失效后恢复中性空状态。
    undo.commit_ops(
        NOW + 2,
        "remove placement",
        vec![Op::RemoveClipPlacement {
            track_id,
            placement_id,
            previous_placement: placement,
        }],
    )
    .expect("删除片段");
    let emptied = undo.project();
    assert!(
        invalidate_song_overview_on_project_change(
            &ui,
            &emptied,
            EditMark::from_display(&undo.display()),
            &state
        ),
        "删空片段后必须触发失效"
    );
    assert_eq!(
        ui.get_song_overview_analysis_status().as_str(),
        EMPTY_PROJECT_STATUS,
        "回到真空工程后必须恢复中性空状态文案"
    );
}
