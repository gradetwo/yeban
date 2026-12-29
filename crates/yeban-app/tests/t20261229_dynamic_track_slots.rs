//! T-FIX-2020360：轨道槽按工程实际轨数动态预分配，超大工程/覆盖不足时行为响亮可见。

use std::sync::Mutex;
use yeban_app::engine_host::EngineHost;
use yeban_model::project::{RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3};
use yeban_model::{EntityId, YebanProjectV1};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn project_with_tracks(count: usize) -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    let master = EntityId::new();
    project.master_bus_track_id = master;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let mut nodes = vec![master];
    for index in 0..count.saturating_sub(1) {
        let id = EntityId::new();
        project.tracks.insert(
            id,
            TrackV3 {
                id,
                name: format!("Track {index}"),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        nodes.push(id);
    }
    let mut edges = std::collections::BTreeMap::new();
    for node in nodes.iter().copied().skip(1) {
        let id = EntityId::new();
        edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: node,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.routing_graph = RoutingGraph { nodes, edges };
    project.routing_graph.sort_nodes();
    project
}

#[test]
fn reload_with_512_tracks_allocates_per_track_and_renders_quanta() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: 本测试由 ENV_LOCK 串行化，只在本进程内临时清空覆盖变量。
    unsafe { std::env::remove_var("YEBAN_TRACK_SLOTS") };
    let project = project_with_tracks(512);
    let mut host = EngineHost::new();
    host.set_quiet_diagnostics(true);
    let report = host.reload(&project, 2).expect("512-track reload succeeds");
    assert_eq!(report.tracks, 512);
    assert_eq!(
        report.track_slots,
        512 + yeban_engine::synth::TRACK_SLOT_HEADROOM
    );
    assert_eq!(
        report.track_drops, 0,
        "512 tracks must all fit preallocated slots"
    );
    assert_eq!(
        report.quanta, 2,
        "reload must actually render its pre-roll quanta"
    );
}

#[test]
fn insufficient_override_slots_reports_loud_track_drops() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: 本测试由 ENV_LOCK 串行化，只在本进程内临时设置覆盖变量。
    unsafe { std::env::set_var("YEBAN_TRACK_SLOTS", "2") };
    let project = project_with_tracks(4);
    let mut host = EngineHost::new();
    host.set_quiet_diagnostics(true);
    let report = host
        .reload(&project, 1)
        .expect("reload succeeds with drop report");
    // SAFETY: 本测试由 ENV_LOCK 串行化，只在本进程内临时清空覆盖变量。
    unsafe { std::env::remove_var("YEBAN_TRACK_SLOTS") };
    assert_eq!(report.track_slots, 2);
    assert!(
        report.track_drops >= 1,
        "4 tracks with 2 slots must report dropped tracks loudly, got {}",
        report.track_drops
    );
}

fn status_kb(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field)
            && let Some(rest) = rest.strip_prefix(':')
        {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .expect("parse status kB");
        }
    }
    panic!("status 缺字段 {field}");
}

#[test]
#[ignore = "RSS benchmark: run with --ignored --nocapture"]
fn small_project_96k_reload_rss_bounded_by_track_count() {
    use yeban_model::project::SampleRate;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let forced_fixed = std::env::var("YEBAN_FORCE_FIXED_1024").is_ok();
    if forced_fixed {
        // SAFETY: 本测试由 ENV_LOCK 串行化，只在本进程内临时设置覆盖变量。
        unsafe { std::env::set_var("YEBAN_TRACK_SLOTS", "1024") };
    } else {
        // SAFETY: 本测试由 ENV_LOCK 串行化，只在本进程内临时清空覆盖变量。
        unsafe { std::env::remove_var("YEBAN_TRACK_SLOTS") };
    }
    let mut project = project_with_tracks(2);
    project.audio_config.sample_rate = SampleRate::Hz96000;
    project
        .tracks
        .get_mut(&project.tracks.keys().copied().last().unwrap())
        .unwrap()
        .kind = TrackKind::Audio;
    let rss_before = status_kb("VmRSS");
    let mut host = EngineHost::new();
    host.set_quiet_diagnostics(true);
    let report = host
        .reload(&project, 1)
        .expect("reload 2-track 96k project");
    let rss_after = status_kb("VmRSS");
    let hwm_after = status_kb("VmHWM");
    let delta_mb = (rss_after as f64 - rss_before as f64) / 1024.0;
    println!(
        "[small-project-rss] tracks={} track_slots={} track_drops={} rss_before_kb={} rss_after_kb={} hwm_after_kb={} delta_mb={:.1}",
        report.tracks,
        report.track_slots,
        report.track_drops,
        rss_before,
        rss_after,
        hwm_after,
        delta_mb
    );
    assert_eq!(report.tracks, 2);
    assert_eq!(report.track_drops, 0);
    if forced_fixed {
        assert_eq!(
            report.track_slots, 1024,
            "baseline must force old fixed 1024 slots"
        );
        // SAFETY: 本测试由 ENV_LOCK 串行化，只在本进程内临时清空覆盖变量。
        unsafe { std::env::remove_var("YEBAN_TRACK_SLOTS") };
    } else {
        assert_eq!(
            report.track_slots,
            2 + yeban_engine::synth::TRACK_SLOT_HEADROOM
        );
        assert!(
            delta_mb < 800.0,
            "2-track 96k reload must not allocate the old 1024-slot pool: delta={delta_mb:.1} MB"
        );
    }
}
