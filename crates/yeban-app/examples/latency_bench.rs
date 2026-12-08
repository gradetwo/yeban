//! T-FIX-2006633：延迟治理第一期五场景基准采集器（**只测量，不改产品行为**）。
//!
//! 本 example 由 `scripts/latency_bench_runner.py` 按场景逐次拉起；每次进程只跑一个
//! 场景，保证波形缓存等会话级派生量处于冷启动。场景工程全部由本文件生成（⛔ 不手改
//! 生成物），固定操作脚本只调用产品既有入口：
//!
//! | 操作 | 产品入口 |
//! | :--- | :--- |
//! | 打开 | `yeban_app::open::open_project_archive_file` |
//! | 播放（播放头投影） | `yeban_app::bridge::ViewState::from_project_with_zoom_cursor` |
//! | 拖动片段 | 改模型摆放起点后同一投影入口 |
//! | 缩放 | 同一投影入口，只换 `ticks_per_pixel` |
//! | 保存 | `yeban_app::save::save_archive_file` |
//! | 导出 | `yeban_app::export_wav::export_wav_with_sfz_file_and_assets` |
//!
//! 另外两组脚本：
//! - **取消**：给导出传 `AtomicBool`，在渲染中途置位；断言返回 `Cancelled`、正式文件
//!   逐字节不变、目录里没有半成品；
//! - **失败注入**：读盘（截断容器）、写盘（不存在父目录）、下载中断（本地服务端发完
//!   `Content-Length` 后立刻断流），逐项记录失败浮出耗时并断言 < 100 ms。
//!
//! 输出 JSON 的 `samples_us` 与延迟台账的 `samples_ms` 同源（只差单位换算），由
//! `scripts/latency_bench_runner.py` 聚合为 `p50/p95/p99/max`。

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::demo_download::{self, CancelFlag, DownloadEvent, ExpectedKind};
use yeban_app::export_wav::{
    WavExportOptions, export_wav_with_sfz_file_and_assets,
    export_wav_with_sfz_file_and_assets_under_cancellable,
};
use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};
use yeban_app::save::save_archive_file;
use yeban_app::ui_latency::{
    LATENCY_LOG_SCHEMA, LatencyLogRecord, LatencyRecordKind, monotonic_us,
};
use yeban_app::waveform_cache;
use yeban_engine::sfz_instrument::SfzInstrument;
use yeban_model::AssetHash;
use yeban_model::container::ProjectArchive;
use yeban_model::ids::EntityId;
use yeban_model::music::CurveType;
use yeban_model::music::MidiNote;
use yeban_model::project::{
    AssetMetadata, AutomationLane, AutomationPoint, AutomationTarget, AutomationValueDomain,
    AutomationWriteMode, ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind,
    LoopConfig, MediaKind, ParameterValue, RoutingEdge, RoutingKind, SamplerBinding, TrackKind,
    TrackV3,
};
use yeban_model::samples::{
    default_project, filled_project, filled_project_assets, project_with_notes,
};
use yeban_sfz::parser::ParseLimits;

const SCHEMA: &str = "yeban.latency.bench.v1";

type FixtureAssets = Vec<(AssetHash, Vec<u8>)>;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut scenario = None;
    let mut workdir = None;
    let mut out = None;
    let mut iterations = 5_usize;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--scenario" => scenario = args.next(),
            "--workdir" => workdir = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "--iterations" => {
                iterations = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--iterations 必须是正整数"));
            }
            other => fail(&format!("未知参数 `{other}`")),
        }
    }
    let scenario = scenario.unwrap_or_else(|| fail("缺 --scenario"));
    let workdir = workdir.unwrap_or_else(|| fail("缺 --workdir"));
    let out = out.unwrap_or_else(|| fail("缺 --out"));
    if iterations < 5 {
        // 台账口径：n < 5 只能标“指示性”，不能冒充统计分位。基准至少 5 次。
        fail("--iterations 至少为 5（n<5 不构成统计分位）");
    }
    if let Err(error) = run(&scenario, &workdir, &out, iterations) {
        eprintln!("latency_bench 失败: {error}");
        std::process::exit(1);
    }
}

fn fail(message: &str) -> ! {
    eprintln!("latency_bench 参数失败: {message}");
    std::process::exit(2);
}

fn run(scenario: &str, workdir: &Path, out: &Path, iterations: usize) -> Result<(), String> {
    std::fs::create_dir_all(workdir).map_err(|e| format!("建工作目录失败: {e}"))?;
    let fixture = build_fixture(scenario, workdir)?;
    fixture
        .project
        .validate()
        .map_err(|e| format!("场景工程自校验失败: {e}"))?;

    let project_path = workdir.join("fixture.yeban");
    let _ = std::fs::remove_file(&project_path);
    let archive = archive_for(&fixture.project, &fixture.assets);
    save_archive_file(&archive, &project_path).map_err(|e| format!("基准夹具落盘失败: {e}"))?;

    let mut samples: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut notes: BTreeMap<String, String> = BTreeMap::new();

    // 打开：真实容器读盘 + 解码 + 工程返回。
    // 先做一次不计入样本的预热，避免把页缓存/首次分配算进稳态分位。
    open_project_archive_file(&project_path, &ProjectOpenOptions::default())
        .map_err(|e| format!("打开预热失败: {e}"))?;
    for _ in 0..iterations {
        let t0 = Instant::now();
        let opened = open_project_archive_file(&project_path, &ProjectOpenOptions::default())
            .map_err(|e| format!("打开失败（夹具自检）: {e}"))?;
        let elapsed = micros(t0);
        if opened.project.title != fixture.project.title {
            return Err("打开回来的工程标题与写出工程不一致".to_owned());
        }
        push(&mut samples, "open", elapsed);
    }
    notes.insert(
        "open".to_owned(),
        "同步打开入口；无中间进度回调，首次反馈=完成返回".to_owned(),
    );

    // 播放：产品投影层按播放头 tick 重算视图（与 UI 心跳同一条入口）。
    ViewState::from_project_with_zoom_and_cursor(&fixture.project, 30, 0)
        .map_err(|e| format!("播放头投影预热失败: {e}"))?;
    for frame in 0..30 {
        let cursor_tick = 48_000_u64 * frame as u64 / 120;
        let t0 = Instant::now();
        let view = ViewState::from_project_with_zoom_and_cursor(&fixture.project, 30, cursor_tick)
            .map_err(|e| format!("播放头投影失败: {e}"))?;
        let elapsed = micros(t0);
        if view.track_names().is_empty() && has_display_track(&fixture.project) {
            return Err("播放头投影丢掉了全部轨道（判据不能恒绿）".to_owned());
        }
        push(&mut samples, "play", elapsed);
    }
    notes.insert(
        "play".to_owned(),
        "播放头单帧投影；同步测量，无异步进度通道".to_owned(),
    );

    // 拖动片段：移动第一条摆放的起点，再走同一投影入口。
    ViewState::from_project(&fixture.project).map_err(|e| format!("拖动预热失败: {e}"))?;
    for step in 0..iterations {
        let mut dragged = fixture.project.clone();
        let mut moved = false;
        for track in dragged.tracks.values_mut() {
            if let Some((_, placement)) = track.clips.iter_mut().next() {
                placement.start_tick = placement
                    .start_tick
                    .saturating_add(240_u64 * (step as u64 + 1));
                moved = true;
                break;
            }
        }
        let t0 = Instant::now();
        let view = if moved {
            ViewState::from_project(&dragged).map_err(|e| format!("拖动后投影失败: {e}"))?
        } else {
            // 空工程没有片段可拖：固定脚本退化为“拖播放头”，仍是同一条产品投影入口，
            // 并在 operation_notes 里如实写明；⛔ 不伪造一个片段来冒充拖动。
            ViewState::from_project_with_zoom_and_cursor(&dragged, 30, step as u64 * 480)
                .map_err(|e| format!("空工程拖动（播放头）投影失败: {e}"))?
        };
        let elapsed = micros(t0);
        if view.track_names().is_empty() && has_display_track(&dragged) {
            return Err("拖动后投影丢掉了全部轨道".to_owned());
        }
        push(&mut samples, "drag", elapsed);
    }
    notes.insert(
        "drag".to_owned(),
        if fixture
            .project
            .tracks
            .values()
            .any(|track| !track.clips.is_empty())
        {
            "模型摆放起点移动 + 产品投影；同步测量".to_owned()
        } else {
            "空工程无片段：拖动脚本退化为播放头拖动（同一投影入口），固定开销基线".to_owned()
        },
    );

    // 缩放：同一投影入口，逐档换 ticks-per-pixel。
    ViewState::from_project_with_zoom(&fixture.project, 30)
        .map_err(|e| format!("缩放预热失败: {e}"))?;
    for zoom in [8_u64, 16, 30, 60, 120] {
        let t0 = Instant::now();
        let view = ViewState::from_project_with_zoom(&fixture.project, zoom)
            .map_err(|e| format!("缩放投影失败: {e}"))?;
        let elapsed = micros(t0);
        if view.track_names().is_empty() && has_display_track(&fixture.project) {
            return Err("缩放投影丢掉了全部轨道".to_owned());
        }
        push(&mut samples, "zoom", elapsed);
    }
    notes.insert("zoom".to_owned(), "5 档缩放各一次；同步测量".to_owned());

    // 保存：全保真归档原子写。
    save_archive_file(&archive, workdir.join("saved-warmup.yeban"))
        .map_err(|e| format!("保存预热失败: {e}"))?;
    for _ in 0..iterations {
        let target = workdir.join("saved.yeban");
        let t0 = Instant::now();
        save_archive_file(&archive, &target).map_err(|e| format!("基准保存失败: {e}"))?;
        push(&mut samples, "save", micros(t0));
    }
    notes.insert(
        "save".to_owned(),
        "同步原子保存；首次反馈=完成返回".to_owned(),
    );

    // 导出：产品离线导出入口，1 秒母带（短到可多次重复，仍走完整渲染/量化/落盘）。
    export_wav_with_sfz_file_and_assets(
        &fixture.project,
        &workdir.join("export-warmup.wav"),
        export_options(48_000),
        fixture
            .sfz
            .as_ref()
            .map(|instrument| (Arc::clone(instrument), fixture.sfz_path.clone())),
        &fixture.assets,
    )
    .map_err(|e| format!("导出预热失败: {e}"))?;
    for index in 0..iterations {
        let target = workdir.join(format!("export-{index}.wav"));
        let t0 = Instant::now();
        let report = export_wav_with_sfz_file_and_assets(
            &fixture.project,
            &target,
            export_options(48_000),
            fixture
                .sfz
                .as_ref()
                .map(|instrument| (Arc::clone(instrument), fixture.sfz_path.clone())),
            &fixture.assets,
        )
        .map_err(|e| format!("基准导出失败: {e}"))?;
        let elapsed = micros(t0);
        if report.frames != 48_000 {
            return Err(format!("导出帧数不符: {}", report.frames));
        }
        push(&mut samples, "export", elapsed);
    }
    notes.insert(
        "export".to_owned(),
        "同步 1 秒导出；无进度 ticker 的逐帧回调，首次反馈=完成返回".to_owned(),
    );

    if scenario == "long-audio" {
        let t0 = Instant::now();
        waveform_cache::spawn_batch(
            fixture
                .assets
                .iter()
                .map(|(hash, bytes)| (hash.as_str().to_owned(), bytes.clone()))
                .collect(),
        );
        while !waveform_cache::is_idle() {
            std::thread::sleep(Duration::from_micros(200));
        }
        let elapsed = micros(t0);
        for (hash, _) in &fixture.assets {
            if waveform_cache::peaks(hash.as_str(), 128).is_empty() {
                return Err(format!("波形冷启动后仍无峰值: {}", hash.as_str()));
            }
        }
        push(&mut samples, "waveform-cold-start", elapsed);
        notes.insert(
            "waveform-cold-start".to_owned(),
            "会话波形缓存冷启动（后台解码线程），首次反馈=缓存可用".to_owned(),
        );
    }

    let cancel = cancel_script(&fixture, workdir)?;
    let failures = failure_script(&fixture, workdir, out)?;

    let main_thread_task_max_us = samples.values().flatten().copied().max().unwrap_or(0);
    let timings: BTreeMap<String, serde_json::Value> = samples
        .iter()
        .map(|(op, values)| {
            let first = values.first().copied().unwrap_or(0);
            (
                op.clone(),
                serde_json::json!({
                    "first_feedback_us": first,
                    "progress_max_gap_us": null,
                    "progress_channel": "none-synchronous",
                    "note": notes.get(op).cloned().unwrap_or_default(),
                }),
            )
        })
        .collect();
    let doc = serde_json::json!({
        "schema": SCHEMA,
        "latency_log_schema": LATENCY_LOG_SCHEMA,
        "scenario": scenario,
        "description": fixture.description,
        "iterations": iterations,
        "samples_us": samples,
        "operation_notes": notes,
        "timings": timings,
        "main_thread_task_max_us": main_thread_task_max_us,
        "cancel": cancel,
        "failures": failures,
        "generated_at_unix_ms": now_unix_ms(),
        "host": host_label(),
    });
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|e| format!("序列化输出失败: {e}"))?;
    bytes.push(b'\n');
    std::fs::write(out, bytes).map_err(|e| format!("写输出失败: {e}"))?;
    Ok(())
}

struct Fixture {
    description: String,
    project: yeban_model::YebanProjectV1,
    assets: Vec<(AssetHash, Vec<u8>)>,
    sfz: Option<Arc<SfzInstrument>>,
    sfz_path: Option<PathBuf>,
}

fn build_fixture(scenario: &str, workdir: &Path) -> Result<Fixture, String> {
    match scenario {
        "empty" => Ok(Fixture {
            description: "空工程：默认工程（0 轨 + 主总线），固定开销基线".to_owned(),
            project: default_project(),
            assets: Vec::new(),
            sfz: None,
            sfz_path: None,
        }),
        "notes-100k" => {
            let project = project_with_notes(100_000);
            let assets = filled_project_assets();
            Ok(Fixture {
                description: "10 万音符工程（BASELINE-003 夹具，沿用 project_with_notes）"
                    .to_owned(),
                project,
                assets,
                sfz: None,
                sfz_path: None,
            })
        }
        "tracks-64" => Ok(Fixture {
            description: "64 轨工程：每轨片段 + 音量自动化 + 两件设备链".to_owned(),
            project: project_with_64_tracks(),
            assets: Vec::new(),
            sfz: None,
            sfz_path: None,
        }),
        "sfz-large" => {
            let (project, sfz, sfz_path) = project_with_large_sfz(workdir)?;
            Ok(Fixture {
                description: "大 SFZ 工程：1000 个样本文件（贴近 1024 文件装载预算）".to_owned(),
                project,
                assets: Vec::new(),
                sfz: Some(sfz),
                sfz_path: Some(sfz_path),
            })
        }
        "long-audio" => {
            let (project, assets) = project_with_long_audio(workdir)?;
            Ok(Fixture {
                description: "长音频工程：4 条 30 秒波形片段 + 波形缓存冷启动".to_owned(),
                project,
                assets,
                sfz: None,
                sfz_path: None,
            })
        }
        other => Err(format!(
            "未知场景 `{other}`（必须是 empty / notes-100k / tracks-64 / sfz-large / long-audio）"
        )),
    }
}

fn project_with_64_tracks() -> yeban_model::YebanProjectV1 {
    let mut project = filled_project();
    let master_id = project.master_bus_track_id;
    let master = project
        .tracks
        .remove(&master_id)
        .expect("filled_project 必有主总线");
    project.tracks.clear();
    project.tracks.insert(master_id, master);
    project.clip_pool.clear();
    project.assets.clear();
    project.routing_graph.nodes = vec![master_id];
    project.routing_graph.edges.clear();
    project.track_order.clear();
    project.title = "64-track latency fixture".to_owned();
    project.id = EntityId::new();

    let mut nodes = vec![master_id];
    let mut track_order = Vec::new();
    for index in 0..64_u128 {
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let lane_id = EntityId::new();
        let device_a = EntityId::new();
        let device_b = EntityId::new();
        let edge_id = EntityId::new();
        let point_a = EntityId::new();
        let point_b = EntityId::new();

        let mut notes = BTreeMap::new();
        for note_index in 0..8_u64 {
            let note_id = EntityId::new();
            notes.insert(
                note_id,
                MidiNote::new(note_id, note_index * 480, 48 + (index % 24) as u8, 360),
            );
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("Clip {}", index + 1),
                content: ClipContent::Midi { notes },
            },
        );

        let target = AutomationTarget::TrackVolume { track_id };
        let mut points = BTreeMap::new();
        points.insert(
            point_a,
            AutomationPoint {
                id: point_a,
                tick: 0,
                value: -6.0,
                curve: CurveType::Linear,
            },
        );
        points.insert(
            point_b,
            AutomationPoint {
                id: point_b,
                tick: 7_680,
                value: 0.0,
                curve: CurveType::SCurve,
            },
        );
        let mut automation_lanes = BTreeMap::new();
        automation_lanes.insert(
            target,
            AutomationLane {
                target: AutomationTarget::TrackVolume { track_id },
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Touch,
                domain: AutomationValueDomain::new(-60.0, 12.0).ok(),
            },
        );

        let mut devices = Vec::new();
        for (device_id, slot, cutoff) in [(device_a, 0_u8, 800.0_f32), (device_b, 1, 2_400.0)] {
            devices.push(DeviceDefinition {
                id: device_id,
                name: format!("Device {}-{}", index + 1, slot),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![ParameterValue {
                    name: "cutoff".to_owned(),
                    value: cutoff,
                    unit: Some("Hz".to_owned()),
                }],
                latency_samples: u32::from(slot) * 16,
                plugin: None,
            });
        }

        let mut clips = BTreeMap::new();
        clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 3_840,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

        let mut track = TrackV3 {
            id: track_id,
            name: format!("Track {:02}", index + 1),
            kind: TrackKind::Midi,
            volume_db: -3.0 - (index % 8) as f32,
            pan: 0.0,
            mute: false,
            solo: false,
            solo_safe: false,
            folder_id: None,
            color: Some(format!(
                "#{:02X}88{:02X}",
                (index * 7) % 255,
                (index * 3) % 255
            )),
            devices,
            automation_lanes,
            clips,
            ..TrackV3::default()
        };
        track.devices.shrink_to_fit();
        let _ = lane_id; // 保留每轨唯一身份（避免优化掉且不参与工程拓扑）
        project.tracks.insert(track_id, track);
        nodes.push(track_id);
        track_order.push(track_id);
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
    }
    nodes.sort();
    project.routing_graph.nodes = nodes;
    project.track_order = track_order;
    project
}

fn project_with_large_sfz(
    workdir: &Path,
) -> Result<(yeban_model::YebanProjectV1, Arc<SfzInstrument>, PathBuf), String> {
    let sfz_dir = workdir.join("sfz");
    let samples_dir = sfz_dir.join("samples");
    std::fs::create_dir_all(&samples_dir).map_err(|e| format!("建 SFZ 目录失败: {e}"))?;
    let file_count = 1_000_usize; // 1024 是 DEFAULT_MAX_INCLUDE_FILES；1000 贴近上限
    let mut text = String::from("// T-FIX-2006633 large SFZ fixture\n");
    text.push_str("<control> default_path=samples/\n");
    for index in 0..file_count {
        let sample_name = format!("s{index:04}.wav");
        let sample_path = samples_dir.join(&sample_name);
        write_wav_bytes(&sample_path, 48_000, 1, 16, 8, index as f32 * 0.1)?;
        text.push_str(&format!(
            "<region> sample={sample_name} pitch_keycenter={} lokey={} hikey={} volume=-6\n",
            36 + (index % 49),
            36 + (index % 49),
            36 + (index % 49),
        ));
    }
    let sfz_path = sfz_dir.join("large.sfz");
    std::fs::write(&sfz_path, &text).map_err(|e| format!("写 SFZ 失败: {e}"))?;
    let instrument = SfzInstrument::load(text, &ParseLimits::default())
        .map_err(|e| format!("装载生成 SFZ 失败: {e}"))?;
    if instrument.region_count() != file_count {
        return Err(format!(
            "SFZ 区域数不符（装载预算口径）: {} != {file_count}",
            instrument.region_count()
        ));
    }

    let mut project = filled_project();
    let master_id = project.master_bus_track_id;
    let mut lead_id = None;
    for (id, track) in &project.tracks {
        if track.kind == TrackKind::Midi {
            lead_id = Some(*id);
            break;
        }
    }
    let lead_id = lead_id.ok_or("filled_project 缺 MIDI 轨")?;
    let mut keep = vec![master_id, lead_id];
    project.tracks.retain(|id, _| keep.contains(id));
    keep.sort();
    project.routing_graph.nodes = keep.clone();
    project.routing_graph.edges.retain(|_, edge| {
        keep.contains(&edge.source_node) && keep.contains(&edge.destination_node)
    });
    project
        .clip_pool
        .retain(|_, clip| matches!(clip.content, ClipContent::Midi { .. }));
    project.assets.clear();
    if let Some(lead) = project.tracks.get_mut(&lead_id) {
        lead.sampler = Some(SamplerBinding {
            path: sfz_path.to_string_lossy().into_owned(),
            note_octave_override: None,
        });
        // 多铺 64 个音符，导出时按区域选样。
        let target_clip = lead
            .clips
            .values()
            .next()
            .map(|placement| placement.clip_id);
        if let Some(clip_id) = target_clip
            && let Some(entry) = project.clip_pool.get_mut(&clip_id)
            && let ClipContent::Midi { notes } = &mut entry.content
        {
            notes.clear();
            for index in 0..64_u64 {
                let note_id = EntityId::new();
                notes.insert(
                    note_id,
                    MidiNote::new(note_id, index * 480, 48 + (index % 24) as u8, 240),
                );
            }
        }
    }
    project.title = "Large SFZ latency fixture".to_owned();
    project.id = EntityId::new();
    Ok((project, Arc::new(instrument), sfz_path))
}

fn project_with_long_audio(
    workdir: &Path,
) -> Result<(yeban_model::YebanProjectV1, FixtureAssets), String> {
    let audio_dir = workdir.join("audio");
    std::fs::create_dir_all(&audio_dir).map_err(|e| format!("建音频目录失败: {e}"))?;
    let seconds = 30_u64;
    let frames = 48_000_u64 * seconds;
    let mut project = default_project();
    project.title = "Long audio latency fixture".to_owned();
    project.id = EntityId::new();
    let master_id = project.master_bus_track_id;

    let track_id = EntityId::new();
    let mut track = TrackV3 {
        id: track_id,
        name: "Long audio".to_owned(),
        kind: TrackKind::Audio,
        volume_db: -3.0,
        ..TrackV3::default()
    };
    let mut assets = Vec::new();
    let mut edges = Vec::new();
    for index in 0..4_u64 {
        let path = audio_dir.join(format!("long-{index}.wav"));
        let bytes = wav_bytes(48_000, 2, 16, frames, index as f32);
        std::fs::write(&path, &bytes).map_err(|e| format!("写长音频失败: {e}"))?;
        let hash = AssetHash::of_bytes(&bytes);
        project.assets.insert(
            hash.clone(),
            AssetMetadata {
                hash: hash.clone(),
                original_path: path.to_string_lossy().into_owned(),
                byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),
                frames: Some(frames),
                sample_rate: Some(48_000),
            },
        );
        let clip_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("Long audio {}", index + 1),
                content: ClipContent::Audio {
                    asset: hash.clone(),
                    gain_db: -1.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: index * 30_720,
                duration_ticks: 30_720,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let edge_id = EntityId::new();
        edges.push(RoutingEdge {
            id: edge_id,
            source_node: track_id,
            destination_node: master_id,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        });
        assets.push((hash, bytes));
    }
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes = vec![master_id, track_id];
    project.routing_graph.nodes.sort();
    for edge in edges {
        project.routing_graph.edges.insert(edge.id, edge);
    }
    project.track_order = vec![track_id];
    Ok((project, assets))
}

fn archive_for(
    project: &yeban_model::YebanProjectV1,
    assets: &[(AssetHash, Vec<u8>)],
) -> ProjectArchive {
    ProjectArchive {
        project: project.clone(),
        history_dag: Vec::new(),
        proposals: None,
        assets: assets.to_vec(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

fn export_options(frames: u64) -> WavExportOptions {
    WavExportOptions {
        frames,
        ..WavExportOptions::default()
    }
}

fn push(samples: &mut BTreeMap<String, Vec<u64>>, operation: &str, elapsed: u64) {
    samples
        .entry(operation.to_owned())
        .or_default()
        .push(elapsed);
}

fn micros(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

fn cancel_script(fixture: &Fixture, workdir: &Path) -> Result<serde_json::Value, String> {
    let target = workdir.join("cancel-target.wav");
    std::fs::write(&target, b"sentinel-not-to-be-replaced")
        .map_err(|e| format!("写哨兵失败: {e}"))?;
    let sentinel = std::fs::read(&target).map_err(|e| format!("读哨兵失败: {e}"))?;
    let project_hash_before = project_hash(&fixture.project);
    let cancel = Arc::new(AtomicBool::new(false));
    let confirmed_us = Arc::new(AtomicU64::new(0));
    let request_us = monotonic_us();

    let worker = {
        let cancel = Arc::clone(&cancel);
        let confirmed_us = Arc::clone(&confirmed_us);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2));
            cancel.store(true, Ordering::SeqCst);
            confirmed_us.store(monotonic_us(), Ordering::SeqCst);
        })
    };
    let t0 = Instant::now();
    let result = export_wav_with_sfz_file_and_assets_under_cancellable(
        &fixture.project,
        &target,
        export_options(48_000 * 60),
        fixture
            .sfz
            .as_ref()
            .map(|instrument| (Arc::clone(instrument), fixture.sfz_path.clone())),
        &fixture.assets,
        None,
        Some(Arc::clone(&cancel)),
    );
    let effective_us = micros(t0);
    worker.join().map_err(|_| "取消线程 panic".to_owned())?;
    let error = match result {
        Err(yeban_app::export_wav::WavExportError::Cancelled) => "Cancelled".to_owned(),
        other => return Err(format!("取消脚本没有返回 Cancelled: {other:?}")),
    };
    let after = std::fs::read(&target).map_err(|e| format!("取消后读哨兵失败: {e}"))?;
    if after != sentinel {
        return Err("取消后正式文件被改写（半写内容替换了原文件）".to_owned());
    }
    let project_hash_after = project_hash(&fixture.project);
    if project_hash_after != project_hash_before {
        return Err("取消后原工程哈希变了".to_owned());
    }
    let leftovers = temp_leftovers(workdir);
    if !leftovers.is_empty() {
        return Err(format!("取消后目录里留有半成品: {leftovers:?}"));
    }
    let click_to_confirm_us = confirmed_us
        .load(Ordering::SeqCst)
        .saturating_sub(request_us);
    Ok(serde_json::json!({
        "operation": "export-wav",
        "request_us": request_us,
        "click_to_confirm_us": click_to_confirm_us,
        "cancel_effective_us": effective_us,
        "cleanup_us": micros(t0),
        "error": error,
        "target_preserved": true,
        "project_hash_before": project_hash_before,
        "project_hash_after": project_hash_after,
        "unfinished_outputs_absent": true,
        "note": "取消令牌在 2ms 后置位；正式文件是预置哨兵，返回后逐字节不变；无 .part/.tmp 残留。",
    }))
}

fn failure_script(
    _fixture: &Fixture,
    workdir: &Path,
    out: &Path,
) -> Result<serde_json::Value, String> {
    // 1) 读盘失败：截断的 ZIP 容器。
    let broken = workdir.join("broken.yeban");
    std::fs::write(&broken, b"PK\x03\x04truncated").map_err(|e| format!("写坏文件失败: {e}"))?;
    let t0 = Instant::now();
    let read_error = match open_project_archive_file(&broken, &ProjectOpenOptions::default()) {
        Ok(_) => return Err("截断容器居然打开成功".to_owned()),
        Err(error) => error.to_string(),
    };
    let read_us = micros(t0);

    // 2) 写盘失败：父目录不存在（不会静默创建）。
    //    用**最小探针工程**把“写边界失败浮出”与夹具序列化耗时隔离：大夹具的
    //    序列化本身可达 1s（100k 音符 / 23MB 长音频），把它算进“失败显示”会测成
    //    另一个对象。失败注入本身与场景无关，每场景都跑同一套探针。
    let probe = default_project();
    let archive = archive_for(&probe, &[]);
    let bad_target = workdir.join("missing-parent").join("cannot-write.yeban");
    let t0 = Instant::now();
    let write_error = match save_archive_file(&archive, &bad_target) {
        Ok(_) => return Err("父目录不存在时保存居然成功".to_owned()),
        Err(error) => error.to_string(),
    };
    let write_us = micros(t0);

    // 3) 下载中断：本地服务端声明大 Content-Length，只发几字节就断流。
    let (url, server) = partial_http_server()?;
    let target = workdir.join("interrupted-download.yeban");
    let cancel = CancelFlag::new();
    let t0 = Instant::now();
    let mut download_error = String::new();
    let result = demo_download::download_to_expected(
        &url,
        &target,
        ExpectedKind::Project,
        &cancel,
        |event| {
            if let DownloadEvent::Failed(message) = event {
                download_error = message;
            }
        },
    );
    let download_us = micros(t0);
    let _ = server.join();
    match result {
        Ok(_) => return Err("断流下载居然成功".to_owned()),
        Err((error, message)) => {
            if download_error.is_empty() {
                download_error = message;
            }
            if error == demo_download::DownloadError::Cancelled {
                return Err("断流被误判成用户取消".to_owned());
            }
        }
    }
    let leftover = demo_download::part_path(&target);
    if leftover.exists() || target.exists() {
        return Err(format!(
            "下载中断后留下文件: {} / {}",
            target.display(),
            leftover.display()
        ));
    }

    for (name, us) in [
        ("read", read_us),
        ("write", write_us),
        ("download", download_us),
    ] {
        if us > 100_000 {
            return Err(format!("失败注入 `{name}` 浮出耗时 {us}µs > 100ms"));
        }
    }

    // 失败事件也进统一延迟日志（与产品延迟台账同一 schema），⛔ 不静默。
    let sink = out.with_extension("failures.jsonl");
    let records = [
        ("open", read_us, "read-failure", read_error.clone()),
        ("save", write_us, "write-failure", write_error.clone()),
        (
            "download",
            download_us,
            "download-interrupted",
            download_error.clone(),
        ),
    ];
    let mut text = String::new();
    for (operation, duration, kind, detail) in records {
        let record = LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::Defect,
            operation: format!("bench-{operation}-{kind}"),
            timestamp_us: monotonic_us(),
            duration_us: duration,
            budget_us: Some(100_000),
            over_budget: duration > 100_000,
            defect: None,
            detail,
        };
        text.push_str(&record.to_jsonl());
        text.push('\n');
    }
    std::fs::write(&sink, text).map_err(|e| format!("写失败日志失败: {e}"))?;

    Ok(serde_json::json!({
        "read_failure": { "surfaced_us": read_us, "within_100ms": read_us <= 100_000, "error": read_error },
        "write_failure": { "surfaced_us": write_us, "within_100ms": write_us <= 100_000, "error": write_error, "probe": "minimal project; isolates write-boundary surfacing from fixture serialization" },
        "download_interrupted": { "surfaced_us": download_us, "within_100ms": download_us <= 100_000, "error": download_error, "no_partial_file": true },
        "log": sink,
    }))
}

fn has_display_track(project: &yeban_model::YebanProjectV1) -> bool {
    project
        .tracks
        .values()
        .any(|track| track.kind != TrackKind::Master)
}

fn project_hash(project: &yeban_model::YebanProjectV1) -> String {
    let bytes = serde_json::to_vec(project).expect("工程可序列化");
    AssetHash::of_bytes(&bytes).as_str().to_owned()
}

fn temp_leftovers(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".part") || name.ends_with(".tmp") || name.contains(".tmp.") {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

fn partial_http_server() -> Result<(String, std::thread::JoinHandle<()>), String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("绑定本地失败服务器失败: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("读本地端口失败: {e}"))?;
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 512];
            let _ = stream.read(&mut request);
            // 声明 100000 字节，只发 3 字节就关闭 ⇒ 读循环必然报“连接中断”。
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100000\r\nConnection: close\r\n\r\nPK\x03\x04",
            );
            let _ = stream.flush();
        }
    });
    Ok((format!("http://{addr}/interrupted.yeban"), handle))
}

fn host_label() -> String {
    let mut label = String::new();
    if let Ok(cpu) = std::fs::read_to_string("/proc/cpuinfo") {
        let cores = cpu
            .lines()
            .filter(|line| line.starts_with("processor"))
            .count();
        label.push_str(&format!("cores={cores}"));
    }
    if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
        for line in mem.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                label.push_str(&format!(" mem_kb={}", rest.trim().trim_end_matches(" kB")));
                break;
            }
        }
    }
    if label.is_empty() {
        label.push_str("unknown");
    }
    label
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn write_wav_bytes(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    bits: u16,
    frames: u64,
    seed: f32,
) -> Result<(), String> {
    let bytes = wav_bytes(sample_rate, channels, bits, frames, seed);
    std::fs::write(path, bytes).map_err(|e| format!("写 WAV 失败 {}: {e}", path.display()))
}

fn wav_bytes(sample_rate: u32, channels: u16, bits: u16, frames: u64, seed: f32) -> Vec<u8> {
    let bytes_per_sample = bits / 8;
    let block_align = channels * bytes_per_sample;
    let block_align_u32 = u32::from(block_align);
    let data_len = u32::try_from(frames).unwrap_or(u32::MAX) * block_align_u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * block_align_u32).to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..frames {
        let value = ((frame as f32 * 0.01 + seed).sin() * 20_000.0) as i16;
        for channel in 0..channels {
            let sample = value.saturating_add((channel as i16) * 32);
            match bytes_per_sample {
                2 => out.extend_from_slice(&sample.to_le_bytes()),
                3 => {
                    let wide = i32::from(sample) << 8;
                    out.extend_from_slice(&[
                        (wide & 0xff) as u8,
                        ((wide >> 8) & 0xff) as u8,
                        ((wide >> 16) & 0xff) as u8,
                    ]);
                }
                4 => out.extend_from_slice(&(i32::from(sample) << 16).to_le_bytes()),
                _ => out.extend_from_slice(&sample.to_le_bytes()),
            }
        }
    }
    out
}
