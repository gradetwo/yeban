//! T-FIX-1439 判据：**app 离线导出真的读 `tempo_map`**，且实时侧的限制响亮可见。
//!
//! ## 前提（ISS-MX0H66YU-6FB2F1）
//!
//! 修前 `render_core.rs` 的离线快照走 `EngineSnapshot::from_project`（恒定 BPM），
//! 而 MCP `render_master` 走 `from_project_with_tempo`（读变速表）。同一份工程
//! 两条路给出两个落点。本判据把 app 离线落点钉到变速排程上。
//!
//! ## 判定量
//!
//! | 臂 | 证的事 |
//! | :--- | :--- |
//! | ① | 128 BPM / `{960: 240}` / tick 1920 的音符：app 离线首声在 **34500 + 器件延迟** 附近；恒定 BPM 的 45008 落点会让本臂红 |
//! | ② | 空 `tempo_map` 的同一工程首声仍在 45000 + 延迟附近（旧行为逐位不回归） |
//! | ③ | 实时侧仍未接变速（`from_project` 两处保留），但 `tempo_map_realtime_notice` 对非空变速表给出可见限制文案（**显式钉 zh-CN**） |
//! | ④ | 源码守卫：离线入口已切 `from_project_with_tempo`，不再有旧的 `from_project(snapshot_source, …)` |
//!
//! 夹具栅格：48 kHz / 960 PPQ / 128 BPM ⇒ 变速点前 23.4375 帧每 tick，
//! tick 960 = 22500 帧；240 BPM 段 12.5 帧每 tick ⇒ tick 1920 = 34500 帧
//! （恒定 128 BPM 则是 45000）。器件延迟 8 帧。
//!
//! ## 平台 / 语言
//!
//! 纯离线渲染 + 纯函数，无 GUI 平台。臂 ③ 把 `Language::ZhCn` **显式传入**
//! 才断言中文文案，不走进程当前语言。

#![allow(unused)]

use std::str::FromStr;

use yeban_app::cli::Language;
use yeban_app::engine_host::tempo_map_realtime_notice;
use yeban_app::export_wav::WavExportOptions;
use yeban_app::render_core::render_project_f32;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};

const RENDER_CORE: &str = include_str!("../src/render_core.rs");
const ENGINE_HOST: &str = include_str!("../src/engine_host.rs");

fn ulid(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID 必须合法")
}

/// 128 BPM 工程，MIDI 轨上 tick 1920 一颗 480 tick 的音符。
fn note_project() -> YebanProjectV1 {
    let master = ulid("M0");
    let track = ulid("T0");
    let clip = ulid("C0");
    let placement = ulid("P0");
    let note = ulid("N0");

    let mut project = YebanProjectV1 {
        id: ulid("Z0"),
        bpm: 128.0,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(master);
    let mut midi_track = TrackV3 {
        id: track,
        name: "Tempo".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    midi_track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 2880,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.insert(track, midi_track);
    project.routing_graph.nodes.push(track);
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "tempo-clip".to_owned(),
            content: ClipContent::Midi {
                notes: [(note, MidiNote::new(note, 1920, 64, 480))]
                    .into_iter()
                    .collect(),
            },
        },
    );
    let edge = ulid("E0");
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: track,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
}

/// 走**公开离线入口**（与 CLI/GUI `--export-wav` 同一条 `render_project_f32`）。
fn first_sound_frame(project: &YebanProjectV1) -> usize {
    let options = WavExportOptions {
        frames: 50_000,
        sample_rate: 48_000,
        use_engine_source: true,
        ..WavExportOptions::default()
    };
    let (samples, frames, _, _) =
        render_project_f32(project, options, None).expect("离线渲染必须成功");
    assert_eq!(frames, 50_000, "输出帧数必须等于请求帧数");
    samples
        .as_chunks::<2>()
        .0
        .iter()
        .position(|channel| channel.iter().any(|sample| *sample != 0.0))
        .expect("工程必须真的出声（否则判据没有牙齿）")
}

#[test]
fn offline_export_consumes_the_tempo_map() {
    let mut project = note_project();
    project.tempo_map.insert(960, 240.0);
    let first = first_sound_frame(&project);
    assert!(
        (34_500..=34_500 + 64).contains(&first),
        "变速排程的 tick 1920 首声应在 34500 + 器件延迟附近，实得帧 {first}"
    );
}

#[test]
fn an_empty_tempo_map_keeps_the_constant_bpm_onset() {
    let project = note_project();
    let first = first_sound_frame(&project);
    assert!(
        (45_000..=45_000 + 64).contains(&first),
        "空表必须逐位保持恒定 128 BPM 的落点，实得帧 {first}"
    );
}

#[test]
fn realtime_tempo_limitation_is_registered_loudly() {
    let mut project = note_project();
    assert!(
        tempo_map_realtime_notice(&project, Language::ZhCn).is_none(),
        "空表 ⇒ 实时与离线一致，无需提示"
    );
    project.tempo_map.insert(960, 240.0);
    let notice =
        tempo_map_realtime_notice(&project, Language::ZhCn).expect("非空变速表必须有可见限制提示");
    assert!(
        notice.contains("恒定 BPM") && notice.contains("离线"),
        "zh-CN 提示必须说清实时限制与当前生效面，实得 `{notice}`"
    );
}

#[test]
fn source_wiring_keeps_offline_mapped_and_realtime_loud() {
    assert!(
        RENDER_CORE.contains("EngineSnapshot::from_project_with_tempo("),
        "离线快照必须走 from_project_with_tempo"
    );
    assert!(
        !RENDER_CORE.contains("EngineSnapshot::from_project(snapshot_source"),
        "离线入口不许再走恒定 BPM 的 from_project"
    );
    assert_eq!(
        ENGINE_HOST
            .matches("EngineSnapshot::from_project(project, revision)?")
            .count(),
        2,
        "实时两处发布点仍走恒定 BPM（契约要求与走带一致），限制由提示登记"
    );
    assert!(
        ENGINE_HOST.contains("pub fn tempo_map_realtime_notice("),
        "实时限制必须有产品侧的响亮登记函数"
    );
}
