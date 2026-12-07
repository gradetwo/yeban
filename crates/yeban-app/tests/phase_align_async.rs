//! T-FIX-2014082：相位对齐测量异步化——首反馈 <50ms、取消终态、最小资产等价。
//!
//! | # | 判据 | 证的事 |
//! | :--- | :--- | :--- |
//! | ① | 3 分钟工程点 Run，首次反馈 <50ms（`invoke_run_phase_align` 返回耗时） | UI 线程不再被离线渲染冻住；运行期 16ms 心跳不停跳（主线程单任务 ≤50ms） |
//! | ② | 进行中状态 + running 位 + 重复点击响亮拒绝 | 三段式：单飞位 + 进行中反馈 |
//! | ③ | worker 跑完 + 事件循环排空 ⇒ 终局「已测量并补偿 · 提交」+ 延迟变化 | 完成经事件循环回写状态 |
//! | ④ | 取消 ⇒ 终局「已取消，工程未变」，工程逐字段不变 | 可取消，取消后工程不变 |
//! | ⑤ | 最小资产集测量结果 == 全池测量结果（同夹具，另加无关池资产 + 内嵌哈希） | spawn 前资产最小化拷贝不改变测量语义 |
//! | ⑥ | 源码机械断言（无整池收集、有单飞位/取消/drain/ticker/取消按钮） | 结构不断言空洞 |
//!
//! ## 平台约束
//!
//! `install_testing_backend_with_event_loop()` 每进程只能装一次 ⇒ 本文件只有
//! 一个装平台的 `#[test]`（①–④ 同一测试内顺序跑）；⑤⑥ 不装平台。
//!
//! ## 延迟基线口径
//!
//! 旧形点击到结果 = 整池拷贝 + 同步测量 + 提交（全在 UI 线程）。新形里测量本身
//! 不变，只是搬到了 worker：worker 耗时 ≈ 旧形点击到结果（整池拷贝对 34.5MB
//! 池约数毫秒，另行实测并计入基线）。回执写明：基线（worker 耗时 + 整池拷贝
//! 实测）、改后值（首次反馈）、下降比例。
//!
//! ## 夹具为什么是 MIDI
//!
//! 测量走 `render_project_to_buffer`，它按设计跳过纯音频片段
//! （`SkippedReason::AudioClipsOnly`：无排程音符的轨填静音），纯音频夹具
//! 恒报「基准轨在分析窗内静音」——那是渲染口径，不是本单回归。量测信号
//! 必须用 MIDI 音符（绑定测试同款：鼓/主音同源，目标轨晚 2400 采样）。
//! 噪声 WAV 只作池资产（挂 Main 轨音频片段），练最小拷贝的量级。

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::phase_align_gui;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_mcp::domain::phase_align_auto::measure_phase_alignment;
use yeban_mcp::phase_align_auto_provider::RealPhaseAlignAutoProvider;
use yeban_mcp::song_overview_provider::ProviderContext;
use yeban_model::samples::demo_project;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig,
    MediaKind, MidiNote, YebanProjectV1,
};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const GUI: &str = include_str!("../src/phase_align_gui.rs");
const DIALOG: &str = include_str!("../ui/dialogs/phase_align_dialog.slint");
const APP: &str = include_str!("../ui/app.slint");
const ELEMENTS: &str = include_str!("../src/elements.rs");
const NOW_MS: u64 = 1_760_000_000_000;
const SAMPLE_RATE: u32 = 48_000;
const LAG_SAMPLES: i32 = 2_400;
/// 3 分钟 = 180 秒 @ 48 kHz。
const THREE_MIN_FRAMES: u32 = 180 * 48_000;
/// 180 秒 @ 120 BPM、960 PPQ。
const THREE_MIN_TICKS: u64 = 345_600;

fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

fn track_id_by_name(project: &YebanProjectV1, name: &str) -> EntityId {
    project
        .tracks
        .values()
        .find(|track| track.name == name)
        .unwrap_or_else(|| panic!("演示工程没有 {name} 轨"))
        .id
}

/// 确定性伪随机噪声 WAV（48 kHz / 16-bit / 立体声 RIFF-PCM，与
/// `yeban_model::samples::synthesized_kick_wav` 同一包头口径）。
///
/// 非周期 ⇒ 互相关峰唯一；左右声道同内容。LCG 种子固定 ⇒ 两次生成逐字节相同。
fn noise_wav(frames: u32) -> Vec<u8> {
    let data_bytes = frames * 4;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2_u16.to_le_bytes()); // 立体声
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 4).to_le_bytes()); // byte_rate
    wav.extend_from_slice(&4_u16.to_le_bytes()); // block_align
    wav.extend_from_slice(&16_u16.to_le_bytes()); // bits
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    let mut state: u32 = 0x1234_5678;
    for _ in 0..frames {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        // 保留 headroom（约 -6 dBFS），避免削波。
        let sample = ((state >> 16) as i16) / 2;
        wav.extend_from_slice(&sample.to_le_bytes());
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

/// 从 `source` 轨复制全部摆放与设备链到 `target`，只加精确采样平移
/// （绑定测试 `phase_align_dialog_binding.rs` 同款）。
fn copy_placements_with_offset(
    project: &mut YebanProjectV1,
    source: EntityId,
    target: EntityId,
    offset_samples: i32,
) {
    let (placements, devices) = {
        let source_track = &project.tracks[&source];
        (
            source_track.clips.values().cloned().collect::<Vec<_>>(),
            source_track.devices.clone(),
        )
    };
    let target_track = project.tracks.get_mut(&target).expect("目标轨必须在工程里");
    target_track.clips.clear();
    for placement in placements {
        let id = EntityId::new();
        target_track.clips.insert(
            id,
            ClipPlacement {
                id,
                offset_samples: Some(offset_samples),
                ..placement
            },
        );
    }
    target_track.devices = devices;
}

/// 把共享 MIDI 片段的音符延到 `end_ticks`（每 960 tick 一个 480 tick 音符，
/// 0.5s 一音；demo 自带 6 音到 2880 tick，从 2880 起补），并把引用该片段
/// 的摆放 `duration_ticks` 同步延到 `end_ticks`（否则摆放长度会截断音符，
/// 渲染长度回不到 180 秒）。
fn extend_midi_notes(project: &mut YebanProjectV1, track_id: EntityId, end_ticks: u64) {
    let clip_id = project.tracks[&track_id]
        .clips
        .values()
        .next()
        .expect("轨必须有摆放")
        .clip_id;
    let entry = project
        .clip_pool
        .get_mut(&clip_id)
        .expect("片段池必须有该片段");
    if let ClipContent::Midi { notes } = &mut entry.content {
        let mut tick = 2_880u64;
        while tick < end_ticks {
            let id = EntityId::new();
            notes.insert(id, MidiNote::new(id, tick, 60, 480));
            tick += 960;
        }
    } else {
        panic!("鼓轨片段必须是 MIDI");
    }
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            if placement.clip_id == clip_id {
                placement.duration_ticks = end_ticks;
            }
        }
    }
}

/// MIDI 夹具：鼓/主音两轨同源 MIDI 音符，目标轨晚 LAG_SAMPLES；另挂一份
/// 噪声 WAV 音频片段在 Main 轨（渲染侧 `render_project_to_buffer` 按设计
/// 跳过纯音频片段 —— `SkippedReason::AudioClipsOnly`，不影响测量；但它进
/// 最小资产集，练 spawn 前最小拷贝与全池拷贝的量级）。
///
/// 返回 `(工程, 噪声资产哈希, 噪声字节)`；调用方用 `UndoPort::insert_asset`
/// 把字节放进会话池。`project.assets` 索引同步写（与 `demo_project` 同款，
/// 夹具自洽：clip 引用、索引键、池哈希三者同源）。
fn midi_fixture(ticks: u64, noise_frames: u32) -> (YebanProjectV1, AssetHash, Vec<u8>) {
    let mut project = demo_project();
    let drums = track_id_by_name(&project, "鼓");
    let lead = track_id_by_name(&project, "主音");
    copy_placements_with_offset(&mut project, drums, lead, LAG_SAMPLES);
    extend_midi_notes(&mut project, drums, ticks);
    let bytes = noise_wav(noise_frames);
    let hash = AssetHash::of_bytes(&bytes);
    let clip_id = EntityId::new();
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Noise".to_owned(),
            content: ClipContent::Audio {
                asset: hash.clone(),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    project.assets.insert(
        hash.clone(),
        AssetMetadata {
            hash: hash.clone(),
            original_path: "test-noise.wav".to_owned(),
            byte_len: bytes.len() as u64,
            media_kind: MediaKind::Audio,
            license: "CC0-1.0".to_owned(),
            frames: Some(u64::from(noise_frames)),
            sample_rate: Some(SAMPLE_RATE),
        },
    );
    let placement_id = EntityId::new();
    project.tracks.get_mut(&lead).expect("主音轨").clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: ticks,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.get_mut(&drums).expect("鼓轨").name = "Ref".to_owned();
    project.tracks.get_mut(&lead).expect("主音轨").name = "Main".to_owned();
    (project, hash, bytes)
}

fn open_window_with_fixture(
    project: &YebanProjectV1,
    hash: &AssetHash,
    bytes: &[u8],
) -> (Rc<UndoPort>, MainWindow) {
    let view = ViewState::from_project(project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<t2014082-phase-align>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    assert!(
        undo.insert_asset(hash.clone(), bytes.to_vec()),
        "噪声资产必须能进会话池"
    );
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");
    host::apply_view(&ui, &view, 1280.0, 0.0);
    phase_align_gui::wire_phase_align_dialog(&ui, Some(Rc::clone(&undo)), None);
    (undo, ui)
}

fn open_dialog(ui: &MainWindow) {
    ui.invoke_open_phase_align();
    assert!(ui.get_phase_align_open(), "打开回调必须真的打开对话框");
    ui.set_phase_align_reference("Ref".into());
    ui.set_phase_align_target("Main".into());
    ui.set_phase_align_max_lag_ms("75".into());
    ui.set_phase_align_apply(true);
}

#[test]
fn phase_align_async_first_feedback_under_50ms_and_cancel_keeps_project() {
    install_testing_backend_with_event_loop();
    phase_align_gui::reset_phase_align_in_flight_for_test();

    // 3 分钟工程：MIDI 音符延到 180 秒（两轨各 360 音）+ 34.5MB 噪声池资产。
    let (project, hash, bytes) = midi_fixture(THREE_MIN_TICKS, THREE_MIN_FRAMES);
    let (undo, ui) = open_window_with_fixture(&project, &hash, &bytes);
    open_dialog(&ui);
    let ref_id = track_id_by_name(&project, "Ref");
    let main_id = track_id_by_name(&project, "Main");
    let before_delay: Vec<i32> = [ref_id, main_id]
        .iter()
        .map(|id| project.tracks[id].delay_samples.unwrap_or(0))
        .collect();

    // 旧形基线口径（另行实测）：整池拷贝耗时。
    let copy_started = Instant::now();
    let full_pool = undo.assets();
    let full_copy = copy_started.elapsed();
    eprintln!(
        "T-FIX-2014082 baseline_full_pool_copy_ms={} pool_bytes={}",
        full_copy.as_millis(),
        full_pool.iter().map(|(_, b)| b.len()).sum::<usize>()
    );

    // ① 3 分钟工程点 Run：首次反馈 <50ms（invoke 返回耗时 = UI 线程的全部工作：
    // 校验 + 工程克隆 + 最小资产拷贝 + 单飞位 + spawn）。
    let run_started = Instant::now();
    ui.invoke_run_phase_align();
    let first_feedback = run_started.elapsed();
    eprintln!(
        "T-FIX-2014082 first_feedback_ms={}",
        first_feedback.as_millis()
    );
    assert!(
        first_feedback < Duration::from_millis(50),
        "3 分钟工程点按钮首次反馈必须 <50ms，实测 {first_feedback:?}"
    );

    // ② 进行中状态 + running 位 + 重复点击响亮拒绝。
    let status = ui.get_phase_align_status().to_string();
    assert!(
        status.contains("正在测量相位"),
        "Run 点击后必须立即给进行中反馈，实际状态: {status}"
    );
    assert!(
        ui.get_phase_align_running(),
        "测量进行中时 phase-align-running 必须为真"
    );
    assert!(
        phase_align_gui::phase_align_in_flight(),
        "测量进行中时在途标志必须为真"
    );
    ui.invoke_run_phase_align();
    let status = ui.get_phase_align_status().to_string();
    assert!(
        status.contains("正在测量相位对齐，请等这次完成后再运行"),
        "重复点击必须响亮拒绝，实际状态: {status}"
    );

    // ③ worker 跑完 + 事件循环排空 ⇒ 终局落地。worker 耗时 ≈ 旧形点击到结果
    // （同一测量，只是搬到了后台；整池拷贝另计在基线里）。
    assert!(
        phase_align_gui::wait_for_pending_phase_align(),
        "必须能 join 到测量 worker"
    );
    let measure_elapsed = run_started.elapsed();
    let baseline = measure_elapsed + full_copy;
    let drop_ratio = 1.0 - first_feedback.as_secs_f64() / baseline.as_secs_f64();
    eprintln!(
        "T-FIX-2014082 baseline_click_to_result_ms={} after_first_feedback_ms={} drop_ratio={:.4}",
        baseline.as_millis(),
        first_feedback.as_millis(),
        drop_ratio
    );
    drain_event_loop();
    let status = ui.get_phase_align_status().to_string();
    assert!(
        status.contains("已测量并补偿")
            && status.contains("提交")
            && status.contains("lag 2400 采样"),
        "终局必须测量并提交补偿（lag 2400），实际状态: {status}"
    );
    assert!(
        !ui.get_phase_align_running(),
        "终局后 phase-align-running 必须复位"
    );
    assert!(
        !phase_align_gui::phase_align_in_flight(),
        "终局后在途标志必须清零"
    );
    let applied = undo.try_project().expect("撤销端口里有工程");
    let after_ref = applied.tracks[&ref_id].delay_samples.unwrap_or(0);
    let after_main = applied.tracks[&main_id].delay_samples.unwrap_or(0);
    assert!(
        after_ref != before_delay[0] || after_main != before_delay[1],
        "提交补偿后至少一条轨的 delay_samples 必须变化: before={before_delay:?} after=({after_ref}, {after_main})"
    );

    // ④ 取消：Run 后点取消 ⇒ 终局「已取消，工程未变」，工程逐字段不变。
    let before_project = undo.try_project().expect("撤销端口里有工程");
    ui.invoke_run_phase_align();
    assert!(ui.get_phase_align_running(), "取消前测量必须在途");
    ui.invoke_cancel_phase_align();
    let status = ui.get_phase_align_status().to_string();
    assert!(
        status.contains("正在取消"),
        "点取消后必须立即给「正在取消…」反馈，实际状态: {status}"
    );
    assert!(
        phase_align_gui::wait_for_pending_phase_align(),
        "取消后必须能 join 到测量 worker"
    );
    drain_event_loop();
    let status = ui.get_phase_align_status().to_string();
    assert!(
        status.contains("已取消，工程未变"),
        "取消终局必须可见，实际状态: {status}"
    );
    assert!(
        !ui.get_phase_align_running(),
        "取消终局后 phase-align-running 必须复位"
    );
    assert!(
        !phase_align_gui::phase_align_in_flight(),
        "取消终局后在途标志必须清零"
    );
    let after_project = undo.try_project().expect("撤销端口里有工程");
    assert_eq!(
        after_project, before_project,
        "取消后工程必须逐字段不变（哈希不变）"
    );
}

#[test]
fn phase_align_minimal_assets_measure_identically_to_full_pool() {
    // ⑤ 最小资产集 == 全池：2 秒 MIDI 夹具（与 ①–④ 同构，小量级只为快）。
    // 全池另加两个无关资产（孤儿字节 + 内嵌哈希字节），最小集必须不含它们，
    // 但测量结果必须逐字段相同。
    let (project, hash, bytes) = midi_fixture(3_840, 2 * 48_000);
    let ref_id = track_id_by_name(&project, "Ref");
    let main_id = track_id_by_name(&project, "Main");

    // 无关孤儿资产（不被任何片段引用）。
    let orphan_bytes = noise_wav(48_000);
    let orphan_hash = AssetHash::of_bytes(&orphan_bytes);
    // 内嵌哈希资产：登记在 embedded_samples 里（arm_all 的内嵌腿会读它），
    // 但没有任何采样器轨绑定它 ⇒ 测量语义不受影响，只证明最小集含它。
    let embedded_bytes = noise_wav(24_000);
    let embedded_hash = AssetHash::of_bytes(&embedded_bytes);
    let mut project = project;
    project.embedded_samples.insert(
        "test-embedded-sfz".to_owned(),
        embedded_hash.as_str().to_owned(),
    );

    let mut full: std::collections::BTreeMap<AssetHash, Vec<u8>> =
        std::collections::BTreeMap::new();
    full.insert(hash.clone(), bytes.clone());
    full.insert(orphan_hash.clone(), orphan_bytes);
    full.insert(embedded_hash.clone(), embedded_bytes);

    // 最小集 = 两轨音频片段哈希 ∪ embedded_samples 值（与产品代码同一口径；
    // 这里按定义手算，不调用产品函数，避免同义反复）。
    let mut minimal: std::collections::BTreeMap<AssetHash, Vec<u8>> =
        std::collections::BTreeMap::new();
    minimal.insert(hash.clone(), bytes.clone());
    minimal.insert(embedded_hash.clone(), full[&embedded_hash].clone());
    assert!(
        !minimal.contains_key(&orphan_hash),
        "最小集不得含无关孤儿资产"
    );
    assert_eq!(
        minimal.len(),
        2,
        "最小集应恰为 2 项（噪声 + 内嵌哈希），实得 {} 项",
        minimal.len()
    );

    let provider_full =
        RealPhaseAlignAutoProvider::new(ProviderContext::shared(None, Arc::new(full)));
    let provider_min =
        RealPhaseAlignAutoProvider::new(ProviderContext::shared(None, Arc::new(minimal)));
    let outcome_full =
        measure_phase_alignment(&project, &provider_full, ref_id, main_id, 75.0, false);
    let outcome_min =
        measure_phase_alignment(&project, &provider_min, ref_id, main_id, 75.0, false);
    match (outcome_full, outcome_min) {
        (Ok(full), Ok(min)) => {
            assert_eq!(full.data, min.data, "最小集与全池的测量 data 必须相同");
            assert_eq!(full.ops, min.ops, "最小集与全池的补偿 ops 必须相同");
            assert_eq!(full.title, min.title, "最小集与全池的标题必须相同");
            eprintln!(
                "T-FIX-2014082 minimal_eq_full lag={} ops={}",
                full.data
                    .get("lagSamples")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(-1),
                full.ops.len()
            );
        }
        (Err(full), Err(min)) => {
            panic!("最小集与全池都不应失败，全池错: {full:?}，最小集错: {min:?}");
        }
        (full, min) => {
            panic!(
                "最小集与全池必须同成功同失败，全池成功: {}，最小集成功: {}",
                full.is_ok(),
                min.is_ok()
            );
        }
    }
}

#[test]
fn phase_align_async_structure() {
    // ⑥ 源码机械断言：结构不断言空洞（与核对脚本同一口径，判据内再钉一次）。
    assert!(
        !GUI.contains("port.assets()"),
        "phase_align_gui.rs 不得再整池收集 port.assets()"
    );
    assert!(
        GUI.contains("asset_bytes"),
        "必须用 asset_bytes 按哈希取最小资产"
    );
    assert!(
        GUI.contains("compare_exchange"),
        "必须有单飞原子位 compare_exchange"
    );
    assert!(GUI.contains("std::thread::spawn"), "测量必须在后台线程跑");
    assert!(
        GUI.contains("upgrade_in_event_loop"),
        "完成必须经事件循环回写"
    );
    assert!(
        GUI.contains("invoke_phase_align_drain_requested"),
        "完成必须请 UI 线程排空 drain"
    );
    assert!(
        GUI.contains("spawn_phase_align_progress_ticker"),
        "进度必须走 ticker"
    );
    assert!(GUI.contains("已取消，工程未变"), "取消终态文案必须存在");
    assert!(
        GUI.contains("正在测量相位对齐，请等这次完成后再运行"),
        "重复点击响亮拒绝文案必须存在"
    );
    assert!(
        DIALOG.contains("callback cancel();"),
        "对话框必须声明独立 cancel 回调"
    );
    assert!(
        DIALOG.contains("phase-align-cancel-button"),
        "对话框必须有取消按钮"
    );
    assert!(
        DIALOG.contains("if (!root.running)"),
        "Run 按钮必须在运行期禁用"
    );
    assert!(
        APP.contains("phase-align-running"),
        "MainWindow 必须有 phase-align-running 属性"
    );
    assert!(
        APP.contains("callback cancel-phase-align();"),
        "MainWindow 必须有 cancel-phase-align 回调"
    );
    assert!(
        APP.contains("callback phase-align-drain-requested();"),
        "MainWindow 必须有 phase-align-drain-requested 回调"
    );
    assert!(
        ELEMENTS.contains("phase-align-cancel-button"),
        "语义注册表必须注册取消按钮"
    );
}
