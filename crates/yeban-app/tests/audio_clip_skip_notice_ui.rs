//! `T-FIX-268` 的 GUI 级判据：**音频片段注入失败必须进界面**，不许只写 stderr。
//!
//! 本文件只有一个 `#[test]`：`slint::platform::set_platform` 是线程局部的，
//! `Tier1Window::install` 每线程只能成功一次（与 `tests/open_project_ui.rs` 同一条约束）。
//! 一个测试里跑三条腿：
//! 1. 故意损坏的音频字节 ⇒ 注入报告有 `skipped` ⇒ 提示条包含**片段名**与逐字原因；
//! 2. 纯函数对照：同一报告再追加"会话资产池缺字节"⇒ 两类文案同时出现；
//! 3. 正常 WAV ⇒ 报告没有 `skipped` ⇒ `announce` 返回 `false`，不产生噪声提示。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use yeban_app::audio_inject::{AudioAssetSource, AudioClipSkip};
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, RoutingEdge,
    RoutingGraph, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

const RATE: u32 = 48_000;
const BPM: f64 = 120.0;
const CLIP_TICKS: u64 = 1_920;
const WINDOW: Size = Size::new(1440, 900);

/// 写一份真 WAV 并读回字节。
fn wav_bytes(tag: &str, frames: usize) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!(
        "yeban-268-{tag}-{}-{}.wav",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    let samples = vec![8_192_i16; frames];
    write_plain_wav(
        &path,
        &PcmFormat::integer(1, RATE, 16),
        &PcmBuffer::Int16(samples),
    )
    .expect("写夹具 WAV");
    let bytes = std::fs::read(&path).expect("读夹具 WAV");
    std::fs::remove_file(&path).expect("删夹具 WAV");
    bytes
}

/// 一个最小可播放工程：master ＋ 一条 MIDI 轨 ＋ 一个音频片段摆放。
fn project_with_audio(asset: &AssetHash, clip_name: &str) -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let clip = EntityId::new();

    let mut tracks = BTreeMap::new();
    tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Audio".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        },
    );
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );

    let mut clip_pool = BTreeMap::new();
    clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: clip_name.to_owned(),
            content: ClipContent::Audio {
                asset: asset.clone(),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );

    let mut graph = RoutingGraph {
        nodes: vec![track, master],
        ..RoutingGraph::default()
    };
    let edge = EntityId::new();
    graph.edges.insert(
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

    let mut project = YebanProjectV1 {
        bpm: BPM,
        master_bus_track_id: master,
        tracks,
        routing_graph: graph,
        clip_pool,
        ..YebanProjectV1::default()
    };
    let placement = EntityId::new();
    project
        .tracks
        .get_mut(&track)
        .expect("轨在表里")
        .clips
        .insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: CLIP_TICKS,
                loop_config: LoopConfig::default(),
                muted: false,
                ..ClipPlacement::default()
            },
        );
    project
}

fn build_ui(project: &YebanProjectV1) -> yeban_app::ui::MainWindow {
    let view = ViewState::from_project(project).expect("投影");
    let scene = DemoScene::from_view(&view);
    host::build_main_window(&view, &scene).expect("建窗口")
}

fn pool_source(bytes: Vec<u8>) -> AudioAssetSource {
    let pool: Rc<RefCell<BTreeMap<AssetHash, Vec<u8>>>> =
        Rc::new(RefCell::new(BTreeMap::from([(
            AssetHash::of_bytes(&bytes),
            bytes,
        )])));
    Box::new(move |hash| pool.borrow().get(hash).cloned())
}

#[test]
fn a_corrupt_audio_asset_reaches_the_ui_and_a_good_one_stays_quiet() {
    let _tier = Tier1Window::install(WINDOW).expect("安装测试窗口平台");
    let ui = build_ui(&project_with_audio(
        &AssetHash::of_bytes(b"placeholder"),
        "placeholder",
    ));

    // ① 故意损坏：字节与工程引用的哈希一致，但 WAV 解码必然失败。
    let corrupt = b"this-is-not-a-wav".to_vec();
    let corrupt_hash = AssetHash::of_bytes(&corrupt);
    let corrupt_project = project_with_audio(&corrupt_hash, "坏掉的 take");
    let mut corrupt_loop =
        ProductionLoop::start_with_audio_source(&corrupt_project, 0, Some(pool_source(corrupt)))
            .expect("损坏素材不能阻断引擎换代");
    let corrupt_report = corrupt_loop
        .engine_handle()
        .borrow()
        .audio_clip_report()
        .clone();
    assert_eq!(corrupt_report.skipped.len(), 1, "损坏素材必须进 skipped");
    assert!(
        corrupt_report.skipped[0].reason.contains("解码失败"),
        "原因必须是解码失败（实际 {}）",
        corrupt_report.skipped[0].reason
    );
    assert!(
        corrupt_loop.announce_audio_clip_skips(&ui, &corrupt_project),
        "损坏素材必须产生界面提示"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(toast.contains("坏掉的 take"), "提示必须点名片段：{toast}");
    assert!(toast.contains("解码失败"), "提示必须带逐字原因：{toast}");
    assert!(
        ui.get_show_floating_toast(),
        "提示条必须真的显示（不能只写 module-status）"
    );
    assert!(
        !corrupt_loop.announce_audio_clip_skips(&ui, &corrupt_project),
        "同一份报告修订号不得重复弹（用户关掉后又被弹回来 = 噪声）"
    );

    // ② 两类文案的纯函数对照：解码失败走"整份素材"，缺字节走"片段本次无声"。
    let mut mixed = corrupt_report.clone();
    mixed.skipped.push(AudioClipSkip {
        asset: corrupt_hash.as_str().to_owned(),
        reason: "会话资产池里没有这份字节（判据注入）".to_owned(),
    });
    let mixed_text =
        host::audio_clip_skip_notice(&corrupt_project, &mixed).expect("两类跳过都必须产生提示");
    assert!(
        mixed_text.contains("整份素材都不会发声"),
        "素材级文案缺失：{mixed_text}"
    );
    assert!(
        mixed_text.contains("片段仍在时间线上，但这次播放不会有声音"),
        "片段级文案缺失：{mixed_text}"
    );

    // ③ 正常素材：报告为空 ⇒ 同一条 GUI 通道不再产生新提示。
    let good = wav_bytes("good", 4_800);
    let good_hash = AssetHash::of_bytes(&good);
    let good_project = project_with_audio(&good_hash, "正常的 take");
    let mut good_loop =
        ProductionLoop::start_with_audio_source(&good_project, 0, Some(pool_source(good)))
            .expect("正常素材必须能建引擎");
    let good_report = good_loop
        .engine_handle()
        .borrow()
        .audio_clip_report()
        .clone();
    assert!(good_report.skipped.is_empty(), "正常素材不能有 skipped");
    assert!(
        !good_loop.announce_audio_clip_skips(&ui, &good_project),
        "正常素材不能产生噪声提示"
    );
    assert_eq!(
        ui.get_toast_message().to_string(),
        toast,
        "正常素材不能覆盖已有提示"
    );

    // ④ 三条 GUI 入口的接线契约（心跳 / 换工程 / 启动装配）：删掉任一条 ⇒ 静默回归。
    let host_src = include_str!("../src/host.rs");
    assert!(
        host_src.contains("self.announce_audio_clip_skips(ui, project)"),
        "心跳（tick）入口必须投递注入报告"
    );
    assert!(
        host_src.contains(".announce_audio_clip_skips(ui, project)"),
        "换工程（open_archive_runtime）入口必须投递注入报告"
    );
    assert!(
        host_src.contains("forget_audio_clip_report_tracking()"),
        "清空引擎时必须忘掉旧报告的去重修订号"
    );
    assert!(
        host_src.matches("set_quiet_diagnostics(true)").count() >= 2,
        "装配点与 0 轨换代都必须把诊断改成提示条口径"
    );
    let main_src = include_str!("../src/main.rs");
    assert!(
        main_src.contains("announce_audio_clip_skips(&ui, &project_rc.borrow())"),
        "启动装配点必须投递第一份注入报告"
    );
}
