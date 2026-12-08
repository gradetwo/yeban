//! LAT-U05：500 轨 / 10,000 音符 fixture 上三段编辑路径耗时（改动后对照版）。
//!
//! 单 `#[test]`：Slint 平台每线程只能装一次；跑时加 `--test-threads=1`。
//!
//! 三段（每段 51 次采样，输出 p50/p99，单位微秒；同机同夹具新旧两路对照）：
//! - A 总览失效：旧 = `song_overview_hash` 整工程内容哈希（失效判定过去每调一次的成本），
//!   新 = `invalidate_song_overview_on_project_change` 传 EditMark 的稳态调用；
//! - B 撤销 perform：新 = `perform(Undo)` 交替 `perform(Redo)`，旧参照 = `fingerprint()` 单次
//!   （过去 perform 前后各算一次，即两倍该成本）；
//! - C 刷新重投影读 + 投影段：旧 = `try_project()` 深拷贝 + `project_with_view_state` 全量投影
//!   `clip_pool` 全量建集（`refresh_undo_window` 的三项成本），
//!   新 = `with_project` 借用 + 同量投影 + 建集。

#![cfg(feature = "in-process-mcp")]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Instant;

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::{EditMark, EngineHost};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::song_overview::{self, invalidate_song_overview_on_project_change};
use yeban_app::undo::undo_session::wiring_fixture;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_dsp::song_overview::AnalysisOptions;
use yeban_model::YebanProjectV1;
use yeban_model::ids::EntityId;
use yeban_model::music::MidiNote;
use yeban_model::project::{
    ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, RoutingEdge, RoutingKind, TrackKind,
    TrackV3,
};
use yeban_model::samples::default_project;
use yeban_render::song_overview::{RenderSettings, song_overview_hash};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const NOW: u64 = 1_760_000_000_000;
const TRACKS: usize = 500;
const NOTES_PER_TRACK: usize = 20;
const SAMPLES: usize = 51;

/// 500 轨 / 10,000 音符 fixture：每轨一条 MIDI 片段，每片段 20 个音符。
fn big_project() -> YebanProjectV1 {
    let mut project = default_project();
    let master_id = project.master_bus_track_id;
    for t in 0..TRACKS {
        let track_id = EntityId::new();
        let edge_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut notes = BTreeMap::new();
        for n in 0..NOTES_PER_TRACK {
            let note_id = EntityId::new();
            notes.insert(
                note_id,
                MidiNote {
                    id: note_id,
                    start_tick: (n as u64) * 480,
                    duration_ticks: 480,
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
        }
        let mut clips = BTreeMap::new();
        clips.insert(
            placement_id,
            ClipPlacement {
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
            },
        );
        let track = TrackV3 {
            id: track_id,
            name: format!("Track {t}"),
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
            clips,
        };
        project.tracks.insert(track_id, track);
        project.routing_graph.nodes.push(track_id);
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("Clip {t}"),
                content: ClipContent::Midi { notes },
            },
        );
    }
    project.routing_graph.nodes.sort();
    project
}

fn percentile(mut xs: Vec<u128>, p: f64) -> u128 {
    xs.sort_unstable();
    let idx = ((p / 100.0) * (xs.len() as f64 - 1.0)).round() as usize;
    xs[idx]
}

/// 输出一行并返回 (p50, p99)，单位微秒。
fn report(name: &str, xs: &[u128]) -> (u128, u128) {
    let p50 = percentile(xs.to_vec(), 50.0);
    let p99 = percentile(xs.to_vec(), 99.0);
    let mean = xs.iter().sum::<u128>() / xs.len() as u128;
    println!(
        "LAT-U05 {name} n={} p50={p50}us p99={p99}us mean={mean}us",
        xs.len()
    );
    (p50, p99)
}

#[test]
fn lat_u05_edit_path_latency() {
    install_testing_backend_with_event_loop();
    let project = big_project();
    assert_eq!(project.tracks.len(), TRACKS + 1, "500 轨 + 主总线");
    let notes: usize = project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(|map| map.len())
        .sum();
    assert_eq!(notes, TRACKS * NOTES_PER_TRACK, "10,000 音符");

    let view = ViewState::from_project(&project).expect("500 轨工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");
    let live_view = Rc::new(RefCell::new(view));
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<lat-u05>", "yeban-app", project, NOW).expect("打开会话"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    let state = song_overview::wire_song_overview(
        &ui,
        engine,
        Rc::clone(&live_view),
        Some(Rc::clone(&undo)),
    );

    // ---- A：总览失效 ----
    // 旧路参照：失效判定过去每调一次的整工程内容哈希。
    let unchanged = undo.project();
    let settings = RenderSettings::new(unchanged.audio_config.sample_rate.hz(), 0);
    let mut xs = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        std::hint::black_box(song_overview_hash(
            &unchanged,
            &settings,
            &AnalysisOptions::default(),
        ));
        xs.push(start.elapsed().as_micros());
    }
    let (a_old_p50, a_old_p99) = report("A content-hash old", &xs);
    // 新路：EditMark 稳态调用（与已分析标记一致 ⇒ 返回 false，不做 UI 写）。
    let mark = EditMark::from_display(&undo.display());
    for _ in 0..5 {
        let _ = invalidate_song_overview_on_project_change(&ui, &unchanged, mark, &state);
    }
    let mut xs = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let changed = invalidate_song_overview_on_project_change(&ui, &unchanged, mark, &state);
        xs.push(start.elapsed().as_micros());
        assert!(!changed, "未改工程时失效检查必须返回 false");
    }
    let (a_new_p50, a_new_p99) = report("A invalidate-mark new", &xs);
    assert!(
        a_new_p50 < a_old_p50,
        "A 段新路 p50 ({a_new_p50}us) 必须低于旧内容哈希 p50 ({a_old_p50}us)"
    );
    println!(
        "LAT-U05 A speedup p50={:.1}x p99={:.1}x",
        a_old_p50 as f64 / a_new_p50.max(1) as f64,
        a_old_p99 as f64 / a_new_p99.max(1) as f64
    );

    // ---- B：撤销 perform ----
    // 旧路参照：fingerprint() 单次（过去 perform 前后各算一次）。
    let mut xs = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let _ = undo.fingerprint().expect("指纹");
        xs.push(start.elapsed().as_micros());
    }
    let (b_fp_p50, _) = report("B fingerprint-once old-ref", &xs);
    // 新路：Undo/Redo 交替 perform（不再算指纹）。
    let op = wiring_fixture(&undo.project()).expect("夹具").op();
    undo.commit_ops(NOW + 1, "lat-u05 夹具", vec![op])
        .expect("提交夹具");
    let mut xs = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let outcome = undo.perform(UiAction::Undo);
        xs.push(start.elapsed().as_micros());
        assert!(outcome.changed(), "Undo 必须真的改工程");
        let outcome = undo.perform(UiAction::Redo);
        assert!(outcome.changed(), "Redo 必须真的改工程");
    }
    let (b_new_p50, _) = report("B perform-undo new", &xs);
    assert!(
        b_new_p50 < b_fp_p50,
        "B 段 perform p50 ({b_new_p50}us) 必须低于单次指纹 p50 ({b_fp_p50}us)"
    );

    // ---- C：刷新重投影读 + 投影段 ----
    // 旧路：try_project 深拷贝 + 全量投影 + clip_pool 建集。
    for _ in 0..3 {
        let project = undo.try_project().expect("工程");
        let _ = host::project_with_view_state(&project, &ui).expect("投影");
    }
    let mut xs = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let project = undo.try_project().expect("工程");
        let _ = host::project_with_view_state(&project, &ui).expect("投影");
        let alive: BTreeSet<String> = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(|notes| notes.keys())
            .map(|id| id.to_canonical_string())
            .collect();
        std::hint::black_box(alive.len());
        xs.push(start.elapsed().as_micros());
    }
    let (c_old_p50, c_old_p99) = report("C refresh-read-project old", &xs);
    // 新路：with_project 借用 + 同量投影 + 建集（refresh_undo_window 的新实现）。
    for _ in 0..3 {
        let _ = undo.with_project(|project| {
            host::project_with_view_state(project, &ui).expect("投影");
        });
    }
    let mut xs = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let _ = undo.with_project(|project| {
            let _ = host::project_with_view_state(project, &ui).expect("投影");
            let alive: BTreeSet<String> = project
                .clip_pool
                .values()
                .filter_map(|entry| entry.content.notes())
                .flat_map(|notes| notes.keys())
                .map(|id| id.to_canonical_string())
                .collect();
            std::hint::black_box(alive.len());
        });
        xs.push(start.elapsed().as_micros());
    }
    let (c_new_p50, c_new_p99) = report("C refresh-borrow new", &xs);
    assert!(
        c_new_p50 < c_old_p50,
        "C 段新路 p50 ({c_new_p50}us) 必须低于旧深拷贝路 p50 ({c_old_p50}us)"
    );
    println!(
        "LAT-U05 C speedup p50={:.1}x p99={:.1}x",
        c_old_p50 as f64 / c_new_p50.max(1) as f64,
        c_old_p99 as f64 / c_new_p99.max(1) as f64
    );
    println!(
        "LAT-U05 done tracks={} notes={}",
        TRACKS,
        TRACKS * NOTES_PER_TRACK
    );
}

// ---------------------------------------------------------------------------
// 源码判据（红对照）：三处热路径不得回到全量序列化 / 深拷贝。
// ---------------------------------------------------------------------------

const HOST_SRC: &str = include_str!("../src/host.rs");
const UNDO_SRC: &str = include_str!("../src/undo.rs");
const OVERVIEW_SRC: &str = include_str!("../src/song_overview.rs");

/// 从 `start_marker` 之后截到 `end_marker` 之前（不含标记本身）。
fn src_after_until<'a>(src: &'a str, start_marker: &str, end_marker: &str) -> &'a str {
    let tail = src
        .split(start_marker)
        .nth(1)
        .unwrap_or_else(|| panic!("找不到 {start_marker}"));
    tail.split(end_marker)
        .next()
        .unwrap_or_else(|| panic!("{start_marker} 后找不到结束标记"))
}

/// ① `refresh_undo_window` 必须走 `with_project` 借用读，不得再调 `try_project()`。
#[test]
fn guard_refresh_undo_window_borrows_instead_of_cloning() {
    let body = src_after_until(HOST_SRC, "fn refresh_undo_window(", "\nfn ");
    assert!(
        body.contains("with_project"),
        "refresh_undo_window 必须用 UndoPort::with_project 借用读（T-FIX-2014084）"
    );
    assert!(
        !body.contains("try_project()"),
        "refresh_undo_window 不得再调 try_project()（那会深拷贝整份工程）"
    );
}

/// ② `UndoPort::perform` 前后不得再算指纹（全量序列化）。
#[test]
fn guard_undo_perform_does_not_compute_fingerprints() {
    let body = src_after_until(
        UNDO_SRC,
        "pub fn perform(&self, action: UiAction)",
        "\n    fn undo_steps(",
    );
    assert!(
        !body.contains(".fingerprint()"),
        "perform 不得再调 fingerprint()（整工程容器写出 + SHA-256，T-FIX-2014084）"
    );
    assert!(
        !body.contains("fingerprint_before"),
        "perform 不得再留指纹字段（改提交 id + 修订号判定）"
    );
}

/// ③ 总览失效判定必须用 `EditMark`，不得再算整工程内容哈希。
#[test]
fn guard_overview_invalidation_uses_edit_mark_not_content_hash() {
    let body = src_after_until(
        OVERVIEW_SRC,
        "pub fn invalidate_song_overview_on_project_change(",
        "\npub type SongOverviewAnalysisHook",
    );
    assert!(
        body.contains("analyzed_edit_mark"),
        "失效判定必须比对 analyzed_edit_mark（T-FIX-2014084）"
    );
    assert!(
        !body.contains("project_content_hash"),
        "失效判定不得再算 project_content_hash（整工程序列化 + SHA-256）"
    );
    assert!(
        !body.contains("song_overview_hash"),
        "失效判定不得再调 song_overview_hash"
    );
}
