//! **音频片段渲染进母带**的端到端判据 [MCP-TOOL-008, ROAD-M4-005, ARCH-DSP-002, ARCH-PDC-001]。
//!
//! 这一份判据回答的是 `line/mcp-render` 留在能力矩阵里的那一格：
//! `audioClips` 曾经是 `unsupported`（CAS 资产字节根本没被消费）。现在
//! `ClipContent::Audio` 真的进母带，因此这里逐条钉住：
//!
//! | # | 判据 | 被什么注入破坏 |
//! | :--- | :--- | :--- |
//! | 1 | 素材样本**真的**出现在母带里（容差 = 抖动 + 量化） | 静音源/丢弃片段 |
//! | 2 | 片段**落在 placement 的帧位置**，起止 ≤ 1 帧 | tick→帧换算错、落位 +1 |
//! | 3 | `mute` / `solo` / 片段 `gain_db` 门控可测 | 门控被绕过 |
//! | 4 | 采样率不一致 ⇒ **真重采样**且时长不变 | 改标签/丢帧（假重采样） |
//! | 5 | 采样率不一致**不是**错误（旧的 `unwired` 拒绝已退役） | 退回"一票拒绝" |
//! | 6 | 两次渲染逐字节相同 + **钉死摘要常量** | 引入熵源 |
//! | 7 | 缺资产（索引与池里都没有）⇒ `assetMissing` | 静默当静音 |
//! | 8 | 池里的字节与声明的哈希不符 ⇒ `assetHashMismatch` | 关掉完整性校验 |
//! | 9 | 声明了但池里没有字节 ⇒ 登记 `audioClips`（不假装渲染） | 静默当"渲染过" |
//! | 10 | 坏/截断资产 ⇒ 契约内错误码，**不 panic** | 吞成静音 |
//! | 11 | `dryRun` 不落盘且给出同一批实测数字 | dryRun 真写盘 |
//! | 12 | 同 `idempotencyKey` 不重复渲染 | 关掉幂等缓存 |
//! | 13 | PDC：带延迟的音轨与零延迟音轨实测差 `L_max` 帧 | 音频片段绕过延迟表 |
//!
//! ## 夹具纪律（与 `render_master.rs` 一致）
//!
//! - 素材**由代码生成**（仓库里不放音频文件，AGENTS.md §2 红线 9）；
//! - 一律用 **32-bit float WAV**：`yeban-decode` 的台账记载它对 f32 WAV 是
//!   **逐位透传**（`docs/ledger/decode-core-notes.md` §3.2），因此"母带里的样本"
//!   与"我写进去的样本"可以直接比 —— 没有"解码器缩放口径"这一层不确定性；
//! - 临时目录全部落在 `std::env::temp_dir()`，[`Scratch`] 的 `Drop` 负责删除。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::render::{self, RenderArtifact};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ErrorCode;
use yeban_model::{
    AssetHash, AssetMetadata, AutomationLane, AutomationPoint, AutomationTarget,
    AutomationWriteMode, ClipContent, ClipPlacement, ClipPoolEntry, CurveType, DeviceDefinition,
    DeviceKind, EntityId, LoopConfig, MediaKind, ParameterValue, PluginBinding, RoutingEdge,
    RoutingKind, SampleRate, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::rf64::parse_container;

/// 判据用的固定注入时钟（与 `render_master.rs` 同一个值 ⇒ 两份台账可比）。
const NOW_MS: u64 = 1_760_000_000_000;

/// 120 BPM / 960 PPQ 下 **1 秒** = 1920 tick。
const ONE_SECOND_TICKS: u64 = 1_920;

// ---------------------------------------------------------------------------
// 夹具脚手架
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// 临时目录（`Drop` 时删除）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-audio-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// 目录里的条目名（判"dryRun 一个字节都没写"用）。
    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.dir)
            .expect("列目录")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// 确定性 ULID（末 4 位是种子），跨运行逐字节稳定。
fn id(seed: u32) -> EntityId {
    let text = format!("01J8ZR{:0>16}{seed:04}", 0);
    assert_eq!(text.len(), 26, "ULID 必须 26 字符");
    EntityId::from_str(&text).expect("合法 Crockford Base32 ULID")
}

// ---------------------------------------------------------------------------
// 素材夹具：代码生成的 WAV 字节（独立实现，不用生产代码）
// ---------------------------------------------------------------------------

/// 组装一份最小 RIFF/WAVE（44 字节头 + `data`）。
fn wav_bytes(channels: u16, sample_rate: u32, tag: u16, bits: u16, payload: &[u8]) -> Vec<u8> {
    let block_align = channels * (bits / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let mut out = Vec::with_capacity(44 + payload.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(
        &u32::try_from(36 + payload.len())
            .expect("小文件")
            .to_le_bytes(),
    );
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::try_from(payload.len()).expect("小文件").to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

/// 32-bit float WAV（`WAVE_FORMAT_IEEE_FLOAT` = tag 3）。
///
/// `samples` 是**交织**的 f32；`channels` 必须整除它的长度。
fn wav_f32(channels: u16, sample_rate: u32, samples: &[f32]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        payload.extend_from_slice(&sample.to_le_bytes());
    }
    wav_bytes(channels, sample_rate, 3, 32, &payload)
}

/// 16-bit PCM WAV（tag 1）。
fn wav_s16(channels: u16, sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        payload.extend_from_slice(&sample.to_le_bytes());
    }
    wav_bytes(channels, sample_rate, 1, 16, &payload)
}

/// 一段**逐位可复现**的立体声素材：两个声道用不同的阶梯，便于发现声道串位。
///
/// 取值全部是 1/64 的整数倍 ⇒ 在 f32 与 24-bit 里**精确可表示**，
/// 因此"母带里的样本"与"写进去的样本"之间的差只可能来自抖动与量化。
fn pattern(frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let left = ((index % 64) as f32) / 64.0 - 0.5;
        let right = 0.25 - ((index % 32) as f32) / 64.0;
        out.push(left);
        out.push(right);
    }
    out
}

/// 恒定电平的立体声素材（PDC 判据用它：电平本身就是一个可读的"事件"）。
fn constant(frames: usize, level: f32) -> Vec<f32> {
    vec![level; frames * 2]
}

// ---------------------------------------------------------------------------
// 工程夹具
// ---------------------------------------------------------------------------

/// 夹具旋钮。默认值 = "一个 48 kHz 立体声片段摆在 0 tick、时值 1 秒、增益 0 dB"。
struct Tune {
    /// 片段增益 (dB)。
    clip_gain_db: f32,
    /// placement 起始 tick。
    start_tick: u64,
    /// placement 时值（tick）。
    duration_ticks: u64,
    /// placement 是否静音。
    placement_muted: bool,
    /// 音轨是否静音。
    track_mute: bool,
    /// 音轨是否独奏。
    track_solo: bool,
    /// 是否往会话 CAS 池里放字节。
    provide_bytes: bool,
    /// 是否在工程 `assets` 索引里声明。
    declare_in_index: bool,
    /// 音轨设备链的延迟（帧）。
    device_latency: u32,
    /// ⭐ `#241`：摆放的循环配置（缺省 = 关闭）。
    loop_config: LoopConfig,
    /// ⭐ 手动相位对齐：摆放的采样偏移（`ClipPlacement.offset_samples`，缺省 0 = 无偏移）。
    clip_offset_samples: i32,
    /// ⭐ T-FIX-374：摆放的**显式**淡入（tick；`None` = 不淡，旧行为）。
    fade_in_ticks: Option<u64>,
    /// ⭐ T-FIX-374：摆放的**显式**淡出（tick；`None` = 不淡）。
    fade_out_ticks: Option<u64>,
    /// T-FIX-488：素材内起点（帧；`None` = 从 0 读）。
    source_start_samples: Option<u64>,
    /// ⭐ 效果器线：音轨是否挂一台带 `stub:gain` 绑定的外部效果器（缺省增益 1.0＝直通）。
    effect_stub: bool,
    /// ⭐ 效果器线：再挂第二台带 `stub:gain` 绑定的外部效果器（与 `effect_stub` 叠加，
    /// 不二选一；T-FIX-2012324 起 MCP 走 GUI 全链：两台都执行，不再首台胜出）。
    effect_stub_second: bool,
    /// ⭐ 效果器线：坏绑定路径（打不开的插件；与 `effect_stub` 二选一）。
    effect_bad_path: bool,
    /// ⭐ T-FIX-345：给 `stub:gain` 绑定的已保存状态（空 = 插件默认）。
    effect_state: Vec<u8>,
    /// ⭐ T-FIX-2012324：给第二台 `stub:gain` 绑定的已保存状态（空 = 插件默认；
    /// 与 `effect_state` 同款容器，第二台的增益由它决定）。
    effect_state_second: Vec<u8>,
    /// ⭐ T-FIX-345：把 `effect_state` 填成损坏容器（验证响亮拒绝）。
    effect_state_corrupt: bool,
    /// ⭐ OpenTune 真插件线（Job 1c）：音轨挂真 OpenTune bundle 作外部效果器
    /// （路径取 `OPENTUNE_VST3_PATH`，缺省 `~/.vst3/OpenTune.vst3`）。
    /// 只在 `#[ignore]` 的真插件判据里用，不进 CI。
    effect_opentune: bool,
}

impl Default for Tune {
    fn default() -> Self {
        Self {
            clip_gain_db: 0.0,
            start_tick: 0,
            duration_ticks: ONE_SECOND_TICKS,
            placement_muted: false,
            track_mute: false,
            track_solo: false,
            provide_bytes: true,
            declare_in_index: true,
            device_latency: 0,
            loop_config: LoopConfig::default(),
            clip_offset_samples: 0,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
            effect_stub: false,
            effect_stub_second: false,
            effect_bad_path: false,
            effect_state: Vec::new(),
            effect_state_second: Vec::new(),
            effect_state_corrupt: false,
            effect_opentune: false,
        }
    }
}

/// 一份 "Master + 一条音轨 → Master" 的工程，带一个音频片段。
struct Fixture {
    project: YebanProjectV1,
    asset: AssetHash,
    bytes: Option<Vec<u8>>,
}

/// 用给定的素材字节构造夹具工程。
fn fixture(bytes: Vec<u8>, tune: &Tune) -> Fixture {
    let asset = AssetHash::of_bytes(&bytes);
    let master = id(1);
    let lead = id(2);
    let clip = id(10);
    let placement = id(20);
    let edge = id(40);
    let mut project = YebanProjectV1 {
        id: id(999),
        title: "audio clip fixture".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_0001,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let mut devices = if tune.device_latency == 0 {
        Vec::new()
    } else {
        vec![DeviceDefinition {
            id: id(101),
            name: "lat".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: tune.device_latency,
            plugin: None,
        }]
    };
    if tune.effect_stub {
        devices.push(DeviceDefinition {
            id: id(102),
            name: "stub-gain".to_owned(),
            kind: DeviceKind::ExternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: Some(PluginBinding {
                path: "stub:gain".to_owned(),
                class: None,
                state: if tune.effect_state_corrupt {
                    vec![0xDE, 0xAD, 0xBE, 0xEF]
                } else {
                    tune.effect_state.clone()
                },
            }),
        });
    }
    if tune.effect_stub_second {
        devices.push(DeviceDefinition {
            id: id(105),
            name: "stub-gain-2".to_owned(),
            kind: DeviceKind::ExternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: Some(PluginBinding {
                path: "stub:gain".to_owned(),
                class: None,
                state: tune.effect_state_second.clone(),
            }),
        });
    }
    if tune.effect_bad_path {
        devices.push(DeviceDefinition {
            id: id(103),
            name: "bad-effect".to_owned(),
            kind: DeviceKind::ExternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: Some(PluginBinding {
                path: "/definitely/not/a/plugin.so".to_owned(),
                class: None,
                state: Vec::new(),
            }),
        });
    }
    if tune.effect_opentune {
        let bundle = match std::env::var("OPENTUNE_VST3_PATH") {
            Ok(path) if !path.is_empty() => path,
            _ => {
                let home = std::env::var("HOME").unwrap_or_else(|_| "/home/hatch".to_owned());
                format!("{home}/.vst3/OpenTune.vst3")
            }
        };
        devices.push(DeviceDefinition {
            id: id(104),
            name: "OpenTune".to_owned(),
            kind: DeviceKind::ExternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: Some(PluginBinding {
                path: bundle,
                class: Some("OpenTune".to_owned()),
                state: Vec::new(),
            }),
        });
    }
    let mut track = TrackV3 {
        id: lead,
        name: "Lead".to_owned(),
        kind: TrackKind::Audio,
        volume_db: 0.0,
        pan: 0.0,
        mute: tune.track_mute,
        solo: tune.track_solo,
        devices,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: tune.start_tick,
            duration_ticks: tune.duration_ticks,
            muted: tune.placement_muted,
            offset_samples: if tune.clip_offset_samples == 0 {
                None
            } else {
                Some(tune.clip_offset_samples)
            },
            fade_in_ticks: tune.fade_in_ticks,
            fade_out_ticks: tune.fade_out_ticks,
            source_start_samples: tune.source_start_samples,
            loop_config: tune.loop_config,
        },
    );
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "Kick".to_owned(),
            content: ClipContent::Audio {
                asset: asset.clone(),
                gain_db: tune.clip_gain_db,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    if tune.declare_in_index {
        project.assets.insert(
            asset.clone(),
            AssetMetadata {
                hash: asset.clone(),
                original_path: "samples/kick.wav".to_owned(),
                byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),

                frames: None,
                sample_rate: None,
            },
        );
    }
    project.tracks.insert(lead, track);
    project.routing_graph.nodes = vec![lead, master];
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: lead,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
        .validate()
        .unwrap_or_else(|error| panic!("夹具工程必须合法: {error}"));
    Fixture {
        project,
        asset,
        bytes: tune.provide_bytes.then_some(bytes),
    }
}

/// 会话 CAS 池：`bytes` 为 `None` 时是空池（"内存注入的会话"形态）。
fn pool(fixture: &Fixture) -> BTreeMap<AssetHash, Vec<u8>> {
    let mut pool = BTreeMap::new();
    if let Some(bytes) = &fixture.bytes {
        pool.insert(fixture.asset.clone(), bytes.clone());
    }
    pool
}

/// 走**领域渲染本体**（`render::build`），不经过工具管线。
///
/// 直接用 `build` 是为了能注入一份**手工构造**的资产池（例如"池里的字节与声明的
/// 哈希不符"——走 `Domain::put_asset` 是造不出来的，它总是用字节算出键）。
fn build_with(
    project: &YebanProjectV1,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    path: &Path,
    arguments: Value,
) -> Result<RenderArtifact, Fault> {
    let request =
        render::validate(arguments.as_object().expect("参数必须是对象")).expect("参数合法");
    // 夹具里的"工程文件"必须与产物是**两个不同**的路径，否则会撞上
    // 统一输出门（"输出不能是工程文件本身"）—— 那正是 `render_master.rs`
    // 判据 8 钉住的护栏。这里从产物路径派生一个同目录的假工程路径即可。
    let project_path = path.with_extension("project.yeban");
    render::build(project, &project_path, &request, NOW_MS, assets)
}

/// T-FIX-345：按 `YBPGST01` 容器格式拼一段插件状态（与 `PluginState::encode` 同形）。
fn plugin_state_bytes(processor: &[u8], controller: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"YBPGST01");
    out.extend_from_slice(&1_u32.to_le_bytes());
    out.extend_from_slice(&(processor.len() as u32).to_le_bytes());
    out.extend_from_slice(processor);
    out.extend_from_slice(&(controller.len() as u32).to_le_bytes());
    out.extend_from_slice(controller);
    out
}

/// 默认实参：48 kHz / wav / 不做归一化。
fn args(wav_path: &Path) -> Value {
    json!({
        "format": "wav",
        "sampleRate": 48000,
        "path": wav_path.display().to_string(),
    })
}

/// 独立解码器：24-bit 小端负载 → `[-1, 1)` 浮点（不用生产代码）。
fn decode_i24(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<3>()
        .0
        .iter()
        .map(|chunk| {
            let raw =
                i32::from(chunk[0]) | (i32::from(chunk[1]) << 8) | (i32::from(chunk[2]) << 16);
            let signed = (raw << 8) >> 8;
            signed as f32 / 8_388_608.0
        })
        .collect()
}

/// 从产物里取 `data` 负载（24-bit 交织样本）。
fn payload_samples(artifact: &RenderArtifact) -> Vec<f32> {
    let parsed = parse_container(&artifact.bytes).expect("产物必须是合法 WAVE 容器");
    decode_i24(&artifact.bytes[parsed.data.clone()])
}

/// 负载的 SHA-256（钉死常量用；与容器头部无关）。
fn payload_sha256(artifact: &RenderArtifact) -> String {
    let parsed = parse_container(&artifact.bytes).expect("产物必须是合法 WAVE 容器");
    AssetHash::of_bytes(&artifact.bytes[parsed.data.clone()])
        .as_str()
        .to_owned()
}

/// 某一帧**左声道**的样本（带符号）。
///
/// PDC 判据必须读符号：`-0.25` 与 `+0.25` 的 `frame_peak` 完全相同，
/// 而"快支路被补上"这件事恰恰表现为**电平从 +0.5 变成 +0.25 再变成 −0.25**。
fn frame_value(samples: &[f32], frame: usize) -> f32 {
    samples[frame * 2]
}

/// 一帧的最大绝对样本值。
fn frame_peak(samples: &[f32], frame: usize) -> f32 {
    let base = frame * 2;
    samples[base].abs().max(samples[base + 1].abs())
}

/// 第一个"有信号"（|样本| > 阈值）的帧号；没有则 `None`。
///
/// 阈值取 `0.01`（约 −40 dBFS）：抖动只有 ±1 LSB（≈1.2e-7），因此静音段的
/// 每个样本都远在阈值之下，不会把"抖出来的 ±1 LSB"误读成一个事件。
fn first_audible_frame(samples: &[f32], threshold: f32) -> Option<usize> {
    (0..samples.len() / 2).find(|&frame| frame_peak(samples, frame) > threshold)
}

/// 最后一个"有信号"的帧号。
fn last_audible_frame(samples: &[f32], threshold: f32) -> Option<usize> {
    (0..samples.len() / 2)
        .rev()
        .find(|&frame| frame_peak(samples, frame) > threshold)
}

/// 整段母带的峰值。
fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()))
}

// ---------------------------------------------------------------------------
// 判据 1：素材样本真的进了母带
// ---------------------------------------------------------------------------

/// 判据 1 [①]：一个音频片段渲染进母带，输出与**该资产的样本**逐样本对应。
///
/// ## 容差与理由
///
/// 母带是 24-bit **整数** PCM，导出前加 TPDF 抖动。因此文件里的样本与浮点素材
/// 之间只可能差两处：
///
/// 1. **抖动**：`tpdf_lsb ∈ (-1, +1)` LSB（TPDF 峰峰 2 LSB，见 `dither.rs`）；
/// 2. **四舍五入到整数**：至多 0.5 LSB。
///
/// 合计上界 1.5 LSB，判据取 **2 LSB**（`2 / 2²³ ≈ 2.38e-7`）。
/// 这个容差**不是放水**：素材取值是 1/64 的整数倍（在 24-bit 上精确可表示），
/// 因此"源被换成静音""片段被丢弃""增益算错"造成的偏差都在 1e-2 量级以上，
/// 会被这条容差稳稳抓住（`docs/ledger/audio-render-notes.md` 有注入实测）。
#[test]
fn an_audio_clip_renders_into_the_master_matching_the_asset_samples() {
    let scratch = Scratch::new("samples");
    let samples = pattern(480);
    let fixture = fixture(wav_f32(2, 48_000, &samples), &Tune::default());
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();

    // 能力矩阵：它现在**真的**渲染了，不再登记 `audioClips`。
    assert_eq!(data["audio"]["wired"], true);
    assert_eq!(data["audio"]["clipsRendered"], 1);
    assert_eq!(data["audio"]["assetsReferenced"], 1);
    assert_eq!(data["audio"]["assets"][0]["bytesPresent"], true);
    assert_eq!(data["audio"]["assets"][0]["resampled"], false);
    assert_eq!(data["audio"]["assets"][0]["channelLayout"], "identity");
    assert_eq!(data["audio"]["assets"][0]["sourceSampleRate"], 48_000);
    assert_eq!(data["audio"]["assets"][0]["sourceChannels"], 2);
    assert_eq!(data["sources"][0]["kind"], "audio-clip");
    assert_eq!(data["sources"][0]["audioClips"], 1);
    assert_eq!(data["sources"][0]["audioClipsUnrendered"], 0);
    assert_eq!(data["sources"][0]["audioClipsGated"], 0);
    assert_eq!(data["sources"][0]["notes"], 0);
    assert_eq!(
        data["unsupported"],
        json!([]),
        "干净工程不该登记任何 unsupported"
    );

    // 逐样本对账：前 480 帧 == 素材；其余是静音（只允许 ±1 LSB 的抖动）。
    let rendered = payload_samples(&artifact);
    assert_eq!(rendered.len(), 48_000 * 2);
    let tolerance = 2.0 / 8_388_608.0;
    let mut worst = 0.0f32;
    for (index, expected) in samples.iter().enumerate() {
        worst = worst.max((rendered[index] - expected).abs());
    }
    assert!(
        worst <= tolerance,
        "素材样本没有逐样本出现在母带里: 最大偏差 {worst} > 容差 {tolerance}"
    );
    for frame in 480..48_000 {
        assert!(
            frame_peak(&rendered, frame) <= tolerance,
            "第 {frame} 帧不该有信号 (素材只有 480 帧)"
        );
    }
}

// ---------------------------------------------------------------------------
// 判据 1b（T-FIX-441）：1 tick 淡出尾帧真的落到 0
// ---------------------------------------------------------------------------

/// 判据 1b：MCP 离线母带里 `fadeOutTicks = 1`（120BPM/48kHz/PPQ960 = **25 帧**）
/// 的最后一个被渲染帧必须静音。旧公式在末帧留 `sqrt(1/25)=0.2`，对应
/// `0.5 * 0.2 = 0.1` 的残留 —— 与"下一帧 0"形成可测台阶。
///
/// 判据直接读母带 PCM，不经过模型层断言：证明 `line/mcp-render` 的
/// `fadeOutTicks → frames → plan_fade_windows → 渲染循环` 整条链接对了。
#[test]
fn a_one_tick_fade_out_renders_its_last_frame_at_zero() {
    let scratch = Scratch::new("fade-out-one-tick");
    let samples = constant(700, 0.5);
    let tune = Tune {
        start_tick: 0,
        duration_ticks: 25,
        fade_out_ticks: Some(1),
        ..Tune::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let rendered = payload_samples(&artifact);

    assert_eq!(artifact.frames, 625, "25 tick @120BPM/48kHz = 625 帧");
    let tolerance = 2.0 / 8_388_608.0;
    let last = frame_peak(&rendered, 624);
    assert!(last <= tolerance, "fadeOut 末帧必须静音，实测峰值 {last}");
    let previous = frame_peak(&rendered, 623);
    let expected = 0.5 * (1.0_f32 / 24.0).sqrt();
    assert!(
        (previous - expected).abs() <= tolerance,
        "倒数第二帧应为 0.5*sqrt(1/24)={expected}，实测 {previous}"
    );
    // 旧公式下末帧是 0.1；这里最响的末两帧差也必须远小于它。
    assert!(
        (previous - last - expected).abs() <= tolerance,
        "末两帧阶跃应只剩 sqrt 网格值，实测 {}",
        previous - last
    );
}

// ---------------------------------------------------------------------------
// 判据 2：落位
// ---------------------------------------------------------------------------

/// 判据 2 [②]：片段落在 `placement.start_tick` 换算出的帧上，起止误差 ≤ 1 帧。
///
/// 判据取**恰好相等**（比"≤ 1 个 L1 处理量子（128 帧）"严格一百多倍）：
/// `ticks_to_frames` 是 IEEE-754 乘除 + 一次 `round` 的换算（唯一实现在
/// `yeban_model::time_math`，`#247`），没有理由差一帧。
#[test]
fn the_clip_lands_exactly_on_the_placement_start_frame() {
    let scratch = Scratch::new("landing");
    let samples = pattern(240);
    // 摆在 0.5 秒处（960 tick @120BPM）。
    let tune = Tune {
        start_tick: 960,
        duration_ticks: 960,
        ..Tune::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let rendered = payload_samples(&artifact);

    assert_eq!(artifact.frames, 48_000, "1 秒母带");
    assert_eq!(
        first_audible_frame(&rendered, 0.01),
        Some(24_000),
        "0.5 秒处 = 第 24000 帧 (960 tick @120BPM / 48kHz)"
    );
    assert_eq!(
        last_audible_frame(&rendered, 0.01),
        Some(24_000 + 239),
        "240 帧素材必须整段落在区间内 (起止误差 0 帧 ≤ 1 帧)"
    );
    // 起点之前**没有**任何事件（抖动不构成事件）。
    for frame in 0..24_000 {
        assert!(frame_peak(&rendered, frame) <= 1.0 / 8_388_608.0);
    }
}

/// 手动相位对齐：`offset_samples` 让片段首个可闻帧精确移动偏移量，且默认母带长度
/// 跟着最大的正偏移延长（否则 7b 步夹住会静默截尾）。
///
/// 夹具：片段摆在 0.5 秒处（960 tick = 24 000 帧）、时值 1 秒（48 000 帧），
/// 素材 240 帧。+240 ⇒ 首可闻 24 240、末可闻 24 479、母带 48 240 帧；
/// −240 ⇒ 首可闻 23 760、母带仍 48 000 帧（负偏移不延长）。
/// T-FIX-488：`source_start_samples` 让摆放从素材内部起读，不移动摆放的时间轴。
/// 素材 480 帧、素材内起点 240、摆放 [960, 1920) tick ⇒ 首可闻帧仍是 24 000，
/// 但只播 240 帧（素材后半），证明读指针跳过前 240 帧而不是重放素材开头。
#[test]
fn source_start_samples_skips_the_asset_prefix_without_moving_the_clip() {
    let scratch = Scratch::new("source-start");
    let samples = pattern(480);
    let tune = Tune {
        start_tick: 960,
        duration_ticks: 960,
        source_start_samples: Some(240),
        ..Tune::default()
    };
    let source_fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("source-start.wav");
    let artifact = build_with(
        &source_fixture.project,
        &pool(&source_fixture),
        &out,
        args(&out),
    )
    .expect("渲染");
    let rendered = payload_samples(&artifact);
    assert_eq!(
        first_audible_frame(&rendered, 0.01),
        Some(24_000),
        "素材内起点不移动摆放：首可闻帧仍是摆放起点 24 000"
    );
    assert_eq!(
        last_audible_frame(&rendered, 0.01),
        Some(24_000 + 239),
        "只播素材后半 240 帧 ⇒ 末帧 24 239，而不是重放素材前 240 帧"
    );
    for frame in 0..24_000 {
        assert!(
            frame_peak(&rendered, frame) <= 1.0 / 8_388_608.0,
            "素材内起点之前的帧必须静音（实际帧 {frame} 有信号）"
        );
    }
}

#[test]
fn clip_offset_moves_the_first_audible_frame_by_exactly_the_offset() {
    let scratch = Scratch::new("offset-landing");
    let samples = pattern(240);

    let plus = Tune {
        start_tick: 960,
        duration_ticks: 960,
        clip_offset_samples: 240,
        ..Tune::default()
    };
    let plus_fixture = fixture(wav_f32(2, 48_000, &samples), &plus);
    let out = scratch.join("plus.wav");
    let artifact = build_with(
        &plus_fixture.project,
        &pool(&plus_fixture),
        &out,
        args(&out),
    )
    .expect("渲染");
    let rendered = payload_samples(&artifact);
    assert_eq!(
        artifact.frames, 48_240,
        "默认母带长度 = 时间轴末端 + 最大正偏移"
    );
    assert_eq!(
        first_audible_frame(&rendered, 0.01),
        Some(24_240),
        "+240 采样 ⇒ 首可闻帧移 240"
    );
    assert_eq!(
        last_audible_frame(&rendered, 0.01),
        Some(24_240 + 239),
        "240 帧素材必须整段落在移位后的区间内"
    );
    for frame in 0..24_240 {
        assert!(frame_peak(&rendered, frame) <= 1.0 / 8_388_608.0);
    }

    let minus = Tune {
        start_tick: 960,
        duration_ticks: 960,
        clip_offset_samples: -240,
        ..Tune::default()
    };
    // 局部名 `fixture` 会遮住同名构造器 ⇒ 第二份夹具换名。
    let minus_fixture = fixture(wav_f32(2, 48_000, &samples), &minus);
    let out = scratch.join("minus.wav");
    let artifact = build_with(
        &minus_fixture.project,
        &pool(&minus_fixture),
        &out,
        args(&out),
    )
    .expect("渲染");
    let rendered = payload_samples(&artifact);
    assert_eq!(artifact.frames, 48_000, "负偏移不延长默认母带长度");
    assert_eq!(
        first_audible_frame(&rendered, 0.01),
        Some(23_760),
        "−240 采样 ⇒ 首可闻帧前移 240"
    );
    assert_eq!(
        last_audible_frame(&rendered, 0.01),
        Some(23_760 + 239),
        "240 帧素材必须整段落在移位后的区间内"
    );
    for frame in 0..23_760 {
        assert!(frame_peak(&rendered, frame) <= 1.0 / 8_388_608.0);
    }
}

// ---------------------------------------------------------------------------
// 判据 3：门控
// ---------------------------------------------------------------------------

/// 判据 3 [③]：`placement.muted` / 音轨 `mute` / `solo` / 片段 `gain_db` 都真的生效。
///
/// 每一条都用一个**可测的差异**证明，而不是"字段被读到了"：
/// 静音 ⇒ 母带峰值 ≤ 1 LSB；−6 dB ⇒ 峰值减半（±1%）；独奏本轨 ⇒ 仍然发声。
#[test]
fn mute_solo_and_clip_gain_measurably_gate_the_audio_clip() {
    let scratch = Scratch::new("gating");
    let samples = constant(480, 0.5);

    let render_case = |tune: &Tune, name: &str| -> (RenderArtifact, Value) {
        let fixture = fixture(wav_f32(2, 48_000, &samples), tune);
        let out = scratch.join(name);
        let artifact =
            build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
        let data = artifact.response_data();
        (artifact, data)
    };

    // (a) 基线：恒定 0.5。
    let (base, base_data) = render_case(&Tune::default(), "base.wav");
    let base_peak = peak(&payload_samples(&base));
    assert!(
        (base_peak - 0.5).abs() < 1.0e-6,
        "基线峰值应为 0.5, 实测 {base_peak}"
    );
    assert_eq!(base_data["sources"][0]["audible"], true);

    // (b) 片段增益 −6 dB ⇒ 峰值减半。
    let (quiet, quiet_data) = render_case(
        &Tune {
            clip_gain_db: -6.0,
            ..Tune::default()
        },
        "gain.wav",
    );
    let quiet_peak = peak(&payload_samples(&quiet));
    let expected = 0.5 * 10f32.powf(-6.0 / 20.0);
    assert!(
        (quiet_peak - expected).abs() < expected * 0.01,
        "−6 dB 片段增益必须可测: 期望 {expected}, 实测 {quiet_peak}"
    );
    assert_eq!(quiet_data["audio"]["clipsRendered"], 1);

    // (c) placement 静音 ⇒ 它**不算内容**：整个工程只剩 0 帧可渲染, 因此如实
    // 报 `RENDER_FAILED`, 而不是写一份全静音的母带冒充成功。这与 MIDI 摆放的
    // 既有语义完全一致（`audible_end_tick` 同样跳过静音的摆放）。
    let muted_fixture = fixture(
        wav_f32(2, 48_000, &samples),
        &Tune {
            placement_muted: true,
            ..Tune::default()
        },
    );
    let muted_out = scratch.join("placement-muted.wav");
    let fault = build_with(
        &muted_fixture.project,
        &pool(&muted_fixture),
        &muted_out,
        args(&muted_out),
    )
    .expect_err("静音的摆放不构成内容");
    assert_eq!(fault.domain_code(), Some(ErrorCode::RenderFailed));
    let muted_value = fault.into_result().expect("带内");
    assert_eq!(muted_value["error"]["data"]["endTick"], 0);
    assert!(!muted_out.exists(), "失败时不得留下半成品");

    // (d) 音轨 mute ⇒ 静音，且如实报 `audible = false` + 被门控的片段数。
    let (track_muted, track_muted_data) = render_case(
        &Tune {
            track_mute: true,
            ..Tune::default()
        },
        "track-muted.wav",
    );
    assert!(
        peak(&payload_samples(&track_muted)) <= 2.0 / 8_388_608.0,
        "mute 的音轨不得发声"
    );
    assert_eq!(track_muted_data["sources"][0]["audible"], false);
    assert_eq!(track_muted_data["sources"][0]["audioClipsGated"], 1);
    assert_eq!(track_muted_data["audio"]["clipsRendered"], 0);

    // (d2) 音轨 mute + 资产缺字节 ⇒ 门控先于解码：不失败、不报 missingAudioAssets，
    //      只把摆放数进 audioClipsGated。静音轨的坏资产不该让整份母带导出失败。
    let (gated_missing, gated_missing_data) = render_case(
        &Tune {
            track_mute: true,
            provide_bytes: false,
            ..Tune::default()
        },
        "track-muted-missing.wav",
    );
    assert!(
        peak(&payload_samples(&gated_missing)) <= 2.0 / 8_388_608.0,
        "mute 且缺资产的音轨不得发声"
    );
    assert_eq!(gated_missing_data["sources"][0]["audible"], false);
    assert_eq!(gated_missing_data["sources"][0]["audioClipsGated"], 1);
    assert_eq!(gated_missing_data["sources"][0]["audioClipsUnrendered"], 0);
    assert_eq!(
        gated_missing_data["warnings"]
            .as_array()
            .expect("warnings 必须是数组")
            .iter()
            .filter(|warning| warning["code"] == "missingAudioAssets")
            .count(),
        0,
        "被 mute/solo 门控的缺资产片段只计数，不报缺资产警告"
    );

    // (e) 本轨 solo ⇒ 仍然发声（solo 只门控别人）。
    let (solo, solo_data) = render_case(
        &Tune {
            track_solo: true,
            ..Tune::default()
        },
        "solo.wav",
    );
    assert!((peak(&payload_samples(&solo)) - 0.5).abs() < 1.0e-6);
    assert_eq!(solo_data["sources"][0]["audible"], true);
}

// ---------------------------------------------------------------------------
// 判据 4 / 5：采样率
// ---------------------------------------------------------------------------

/// 判据 4 [④]：素材采样率 ≠ 渲染采样率 ⇒ **真的重采样**，且时长不变。
///
/// 这条判据的判别力在于它能区分三种实现：
///
/// | 实现 | 结果 |
/// | :--- | :--- |
/// | 真重采样（rubato sinc） | 1 秒素材 ⇒ 1 秒音频（约 48000 帧） |
/// | 改采样率标签（把 44100 帧当 48 kHz 用） | 音频只有 0.919 秒 ⇒ **判据红** |
/// | 丢帧 | 时长对但音高错 ⇒ 由 `resampled` 标志 + 长度契约兜住 |
///
/// 阈值取 47000 帧（留 ~2% 给重采样滤波器的边缘过渡，rubato 的 sinc 半径是
/// `sinc_len/2 = 128` 帧，本机影子实现是线性插值，两者都远小于 2%）。
#[test]
fn a_44k1_asset_in_a_48k_project_is_resampled_and_keeps_its_duration() {
    let scratch = Scratch::new("resample");
    // 1 秒 @44.1 kHz 的恒定电平素材。
    let samples = constant(44_100, 0.5);
    let fixture = fixture(wav_f32(2, 44_100, &samples), &Tune::default());
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();

    assert_eq!(data["audio"]["assets"][0]["resampled"], true);
    assert_eq!(data["audio"]["assets"][0]["sourceSampleRate"], 44_100);
    assert_eq!(data["audio"]["assets"][0]["targetSampleRate"], 48_000);
    assert_eq!(
        data["audio"]["assets"][0]["channelLayout"], "identity",
        "重采样不得改变声道布局"
    );
    // 长度契约: `ceil(in * out_rate / in_rate)` ± (0.1% 或 8 帧, 取大者)。
    let rendered_frames = data["audio"]["assets"][0]["renderedFrames"]
        .as_u64()
        .expect("renderedFrames");
    let ideal = 48_000u64;
    let slack = (ideal / 1_000).max(8);
    assert!(
        rendered_frames.abs_diff(ideal) <= slack,
        "重采样后的帧数 {rendered_frames} 偏离理想值 {ideal} 超过 {slack} 帧"
    );

    // 真正的判别力: 音频必须几乎铺满 1 秒 —— "改标签"的实现只会铺 0.919 秒。
    let rendered = payload_samples(&artifact);
    assert_eq!(rendered.len(), 48_000 * 2);
    let late = (47_000..48_000)
        .filter(|&frame| frame_peak(&rendered, frame) > 0.01)
        .count();
    assert!(
        late > 800,
        "47000 帧之后只有 {late} 帧有信号 —— 素材被当成 48 kHz 直接搬过来了(时长缩水)"
    );
    assert_eq!(
        first_audible_frame(&rendered, 0.01),
        Some(0),
        "重采样不引入前置静音"
    );
}

/// 判据 5 [④]：采样率不一致**不再是错误**（旧的 `unwired: "resampler"` 拒绝退役）。
#[test]
fn a_sample_rate_mismatch_is_no_longer_an_error() {
    let scratch = Scratch::new("rate-mismatch");
    let samples = pattern(480);
    let fixture = fixture(wav_f32(2, 48_000, &samples), &Tune::default());
    let out = scratch.join("master.wav");
    // 工程 48 kHz, 请求 96 kHz: 素材要被升采样, MIDI 直接按 96 kHz 合成。
    let artifact = build_with(
        &fixture.project,
        &pool(&fixture),
        &out,
        json!({"format": "wav", "sampleRate": 96000, "path": out.display().to_string()}),
    )
    .expect("96 kHz 请求必须成功");
    let data = artifact.response_data();
    assert_eq!(data["sampleRate"], 96_000);
    assert_eq!(data["audio"]["assets"][0]["resampled"], true);
    assert_eq!(data["audio"]["assets"][0]["targetSampleRate"], 96_000);
    assert!(
        data.get("unwired").is_none(),
        "重采样已接线, 不该再有 `unwired`: {data}"
    );
    // 口径必须写清"用的是哪一种"重采样。
    let method = data["audio"]["resampler"]["method"]
        .as_str()
        .expect("resampler.method");
    assert!(method.contains("rubato"), "{method}");
    assert!(method.contains("BlackmanHarris2"), "{method}");
}

// ---------------------------------------------------------------------------
// 判据 5b（`#241`）：音频片段的循环重复**真的展开**（source_offset 指向素材里的区间）
// ---------------------------------------------------------------------------

/// 素材 0.5 秒恒定 0.5，摆在 `0..1920`（1 秒），循环区间 `0..960`（0.5 秒）。
///
/// ⇒ `N = 2`：两遍都搬素材的 `[0, 24000)` 帧，母带整段恒定 0.5；
/// 关掉循环的同一个工程在第 2 段只有抖动。`audioClips` 必须仍是 **1 条摆放**
/// （循环展开成两个 span 不能把摆放数报成 2）。
#[test]
fn an_audio_loop_is_expanded_into_n_repetitions() {
    let scratch = Scratch::new("audio-loop");
    let samples = constant(24_000, 0.5);
    let looped = fixture(
        wav_f32(2, 48_000, &samples),
        &Tune {
            loop_config: LoopConfig {
                enabled: true,
                start_tick: 0,
                end_tick: 960,
            },
            ..Tune::default()
        },
    );
    let out = scratch.join("looped.wav");
    let artifact = build_with(&looped.project, &pool(&looped), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    assert_eq!(
        data["unsupported"],
        json!([]),
        "循环重复已展开 ⇒ 不许登记 clipLoopRepetition: {data}"
    );
    assert_eq!(data["frames"], 48_000);
    assert_eq!(
        data["audio"]["clipsRendered"], 1,
        "展开成两个 span 不能把**摆放数**报成 2: {data}"
    );
    let rendered = payload_samples(&artifact);
    let segment = 24_000;
    let peaks: Vec<f32> = (0..2)
        .map(|index| peak(&rendered[index * segment * 2..(index + 1) * segment * 2]))
        .collect();
    println!("### 音频循环两段峰值（逐字）: {peaks:?}");
    for (index, value) in peaks.iter().enumerate() {
        assert!(
            (value - 0.5).abs() < 1.0e-6,
            "第 {} 段必须搬同一段素材 (峰值 0.5), 实测 {value}",
            index + 1
        );
    }

    // 正对照：同一份素材关掉循环 ⇒ 第 2 段静音（素材只有 0.5 秒）。
    let plain = fixture(
        wav_f32(2, 48_000, &samples),
        &Tune {
            loop_config: LoopConfig::default(),
            ..Tune::default()
        },
    );
    let plain_out = scratch.join("plain.wav");
    let plain_artifact =
        build_with(&plain.project, &pool(&plain), &plain_out, args(&plain_out)).expect("渲染");
    let plain_samples = payload_samples(&plain_artifact);
    let first = peak(&plain_samples[..segment * 2]);
    let second = peak(&plain_samples[segment * 2..]);
    println!("### 关循环两段峰值（逐字）: {first} / {second}");
    assert!((first - 0.5).abs() < 1.0e-6, "正对照第 1 段应为 0.5");
    assert!(
        second <= 2.0 / 8_388_608.0,
        "关循环后第 2 段必须只有抖动, 实测 {second}"
    );
}

// ---------------------------------------------------------------------------
// 判据 6：确定性 + 钉死摘要
// ---------------------------------------------------------------------------

/// 判据 6 [⑤]：同输入两次渲染**逐字节相同**，且命中钉死的摘要常量。
///
/// 常量由**独立的 Python 实现**算出（`docs/ledger/audio-render-notes.md` §5 记录了
/// 口径：同一份 f32 素材 → SHA-256 over IEEE-754 位型；24-bit 负载由独立的
/// xorshift32 + TPDF 复算）。它们与 `render_master.rs` 的两个常量同一性质：
/// **同平台同工具链**下跨机器可比（[ARCH-DET-001] 的 L1 形式）。
///
/// 为什么这一条不做跨架构承诺：重采样含超越函数（rubato 的窗系数），按
/// `ADR-0001` **D32** 属"超越函数类"。本判据的夹具**同率**（48 kHz → 48 kHz，
/// 逐位透传、零滤波），因此这条链上没有超越函数，位级常量是站得住的。
#[test]
fn two_renders_of_the_same_project_are_byte_identical_and_hit_the_pinned_hashes() {
    let scratch = Scratch::new("determinism");
    let samples = pattern(480);
    let fixture = fixture(wav_f32(2, 48_000, &samples), &Tune::default());
    let out = scratch.join("master.wav");
    let first = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染一");
    let second = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染二");

    assert_eq!(first.bytes, second.bytes, "两次渲染必须逐字节相同");
    assert_eq!(first.sha256, second.sha256);
    assert_eq!(first.master_digest, second.master_digest);
    assert_eq!(payload_sha256(&first), payload_sha256(&second));

    assert_eq!(
        first.master_digest, PINNED_MASTER_DIGEST,
        "母带浮点摘要变了 —— 要么改了渲染语义, 要么引入了熵源"
    );
    assert_eq!(
        payload_sha256(&first),
        PINNED_PAYLOAD_SHA256,
        "24-bit 负载变了 —— 抖动/量化/素材有一条不再确定"
    );
    assert_eq!(
        first.sha256, PINNED_FILE_SHA256,
        "整份文件的 SHA-256 变了 —— 容器头部或负载不再确定"
    );
}

/// 母带**浮点**样本位型的 SHA-256（`RenderArtifact::master_digest`）。
const PINNED_MASTER_DIGEST: &str =
    "c600d4f011f6e223d41363cfc8763b13f1c55ba426f0a95b895c0461c8f3a213";

/// 24-bit PCM **负载**的 SHA-256（不含容器头部）。
const PINNED_PAYLOAD_SHA256: &str =
    "1c6747217c02b1c93c3d24673568be2dc5ea58c5644552fb4fd5ca7a92775f31";

/// 整份 RIFF 文件的 SHA-256。
///
/// **`#214` 重钉（基线三件套）**：旧值
/// `6d290a90a091128c1842c6a7ce10f044773dafdcfc919b534f441f42d7522c37` 是在 BWF 的
/// `OriginationDate`/`OriginationTime` 取**注入墙钟**时测到的。现在两条戳取自工程
/// 创建时刻（本夹具的工程没有创建时刻 ⇒ `0` ⇒ 纪元哨兵 `1970-01-01`/`00:00:00`）
/// ⇒ **只有文件字节变了**；`PINNED_MASTER_DIGEST` 与 `PINNED_PAYLOAD_SHA256`
/// **一位都没变**，这正是"缺陷在封装、不在 DSP"的读数。新值由判据自己报出后照抄。
///
/// **`#255` 重钉（`bext` 奇长度互通修复）**：该夹具的 `CodingHistory` 是奇数长度,
/// 写入器现在把 NUL 终止符计入 `bext` 负载（chunk 外不再有补位）⇒ 长度字段 +1。
/// `PINNED_MASTER_DIGEST` 与 `PINNED_PAYLOAD_SHA256` **一位都没变** —— 仍然只动封装。
const PINNED_FILE_SHA256: &str = "07d5e34c5af6cba4855281ae0b0eb36ecd083ddabd46da68bd8f290b49f45704";

// ---------------------------------------------------------------------------
// 判据 7 / 8 / 9：资产缺失、完整性、以及"声明了但没有字节"
// ---------------------------------------------------------------------------

/// 判据 7 [⑥a]：片段引用的资产**索引与池里都没有** ⇒ 明确的 `assetMissing`。
#[test]
fn an_asset_that_exists_nowhere_is_a_named_error() {
    let scratch = Scratch::new("missing");
    let samples = pattern(240);
    let tune = Tune {
        provide_bytes: false,
        declare_in_index: false,
        ..Tune::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let fault =
        build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect_err("必须报错");
    assert_eq!(fault.domain_code(), Some(ErrorCode::RenderFailed));
    let value = fault.into_result().expect("带内");
    assert_eq!(value["error"]["code"], "RENDER_FAILED");
    assert_eq!(value["error"]["data"]["reason"], "assetMissing");
    assert_eq!(
        value["error"]["data"]["asset"],
        fixture.asset.as_str(),
        "必须报出是哪一个资产"
    );
    assert_eq!(value["error"]["data"]["declaredInIndex"], false);
    assert!(!out.exists(), "失败时不得留下半成品");
}

/// 判据 8 [⑥b]：会话池里的字节与它声明的 SHA-256 不符 ⇒ `assetHashMismatch`。
///
/// 这条走的是**手工构造的池**：`Domain::put_asset` 永远用字节算出键，因此
/// "键与内容不符"只能从 `render::build` 的 `AssetStore` 注入点造出来 ——
/// 这也正是它存在的理由（第三道完整性校验，前两道在容器的读写两侧）。
#[test]
fn bytes_that_do_not_match_the_declared_hash_are_rejected() {
    let scratch = Scratch::new("mismatch");
    let good = wav_f32(2, 48_000, &pattern(240));
    let fixture = fixture(good.clone(), &Tune::default());
    let out = scratch.join("master.wav");
    // 池里放**别的**字节, 但键仍是工程声明的那个哈希。
    let mut tampered: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
    let mut other = good.clone();
    other[20] ^= 0xFF; // 动一个字节
    tampered.insert(fixture.asset.clone(), other.clone());
    let fault = build_with(&fixture.project, &tampered, &out, args(&out)).expect_err("必须报错");
    assert_eq!(fault.domain_code(), Some(ErrorCode::RenderFailed));
    let value = fault.into_result().expect("带内");
    assert_eq!(value["error"]["data"]["reason"], "assetHashMismatch");
    assert_eq!(value["error"]["data"]["asset"], fixture.asset.as_str());
    assert_eq!(
        value["error"]["data"]["actual"],
        AssetHash::of_bytes(&other).as_str(),
        "必须报出实际算出的哈希, 便于自纠"
    );
    assert!(!out.exists());
}

/// 判据 9 [口径]：工程**声明**了资产、会话池里没有字节 ⇒ 登记 `audioClips` + 静音。
///
/// 这是 `Domain::open_in_memory` 注入的会话的形态（那条种子路径本来就不携带资产
/// 载荷；`ADR-0001 D43` 之后**没有**第二条路能造出这种会话）。口径的选择写成判据：
/// **不假装渲染过**，也不把它当成工程损坏（工程确实声明了它）。
#[test]
fn a_declared_asset_without_payload_is_registered_rather_than_faked() {
    let scratch = Scratch::new("absent-payload");
    let samples = pattern(240);
    let tune = Tune {
        provide_bytes: false,
        declare_in_index: true,
        ..Tune::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    assert_eq!(data["unsupported"], json!(["audioClips"]));
    assert_eq!(data["unsupportedCounts"]["audioClips"], 1);
    assert_eq!(data["audio"]["clipsRendered"], 0);
    assert_eq!(data["audio"]["assets"][0]["bytesPresent"], false);
    assert_eq!(data["audio"]["assets"][0]["declaredInIndex"], true);
    assert_eq!(data["sources"][0]["audioClips"], 0);
    assert_eq!(data["sources"][0]["audioClipsUnrendered"], 1);
    let warnings = data["warnings"].as_array().expect("warnings 必须是数组");
    let missing = warnings
        .iter()
        .find(|warning| warning["code"] == "missingAudioAssets")
        .expect("缺资产必须发 missingAudioAssets 警告，不能只进 unsupported");
    assert_eq!(missing["blocking"], false);
    assert_eq!(missing["count"], 1);
    assert_eq!(missing["assets"][0]["hash"], fixture.asset.as_str());
    assert_eq!(missing["assets"][0]["asset"], fixture.asset.as_str());
    assert_eq!(missing["assets"][0]["track"], "Lead");
    assert_eq!(missing["assets"][0]["clip"], id(10).to_canonical_string());
    assert_eq!(
        missing["assets"][0]["placement"],
        id(20).to_canonical_string()
    );
    assert_eq!(missing["assets"][0]["originalPath"], "samples/kick.wav");
    let silent = warnings
        .iter()
        .find(|warning| warning["code"] == "silentSources")
        .expect("排了音频却一帧没出，必须进入 silentSources");
    assert_eq!(silent["sources"][0]["audioClipsUnrendered"], 1);
    assert!(
        peak(&payload_samples(&artifact)) <= 2.0 / 8_388_608.0,
        "没有字节就只能当静音"
    );
}

// ---------------------------------------------------------------------------
// 判据 10：坏资产不 panic
// ---------------------------------------------------------------------------

/// 判据 10 [⑦]：坏资产（垃圾字节 / 截断 / 不支持位深）⇒ 契约内错误码，**不 panic**。
#[test]
fn broken_assets_are_contract_errors_not_panics() {
    let scratch = Scratch::new("broken");

    // (a) 完全不是音频。
    let garbage = b"this is definitely not an audio container at all".to_vec();
    // (b) `data` 块声明 4096 帧但文件被截断到 512 字节。
    let mut truncated = wav_s16(1, 48_000, &[1_000i16; 4096]);
    truncated.truncate(512);
    // (c) 12-bit PCM：本构建没有这个解码器。
    let odd_depth = wav_bytes(1, 48_000, 1, 12, &[0u8; 64]);

    for (context, bytes) in [
        ("垃圾字节", garbage),
        ("截断的 data 块", truncated),
        ("12-bit PCM", odd_depth),
    ] {
        let fixture = fixture(bytes, &Tune::default());
        let out = scratch.join("broken.wav");
        let fault = match build_with(&fixture.project, &pool(&fixture), &out, args(&out)) {
            Ok(_) => panic!("{context}: 坏资产必须报错, 不许静音成功"),
            Err(fault) => fault,
        };
        // 契约内的错误码: 要么 `RENDER_FAILED`, 要么 `IO_ERROR`（解码器报 I/O 时）。
        let code = fault.domain_code().expect("必须是领域码");
        assert!(
            matches!(code, ErrorCode::RenderFailed | ErrorCode::IoError),
            "{context}: 错误码 {code:?} 不在预期集合里"
        );
        let value = fault.into_result().expect("带内");
        let rendered = value["error"]["code"].as_str().expect("code");
        assert!(
            ErrorCode::SCHEMA_CONTRACT
                .iter()
                .any(|known| known.as_str() == rendered),
            "{context}: {rendered} 不在契约的 error.code 枚举里"
        );
        assert_eq!(
            value["error"]["data"]["reason"], "assetDecodeFailed",
            "{context}: 必须说清是解码失败"
        );
        assert!(!out.exists(), "{context}: 失败时不得留下半成品");
    }
}

// ---------------------------------------------------------------------------
// 判据 11 / 12：dryRun 与幂等（走真实工具管线）
// ---------------------------------------------------------------------------

/// 注入一份夹具工程 + 资产字节的分发器。
fn dispatcher_with(fixture: &Fixture, path: &Path) -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(NOW_MS);
    dispatcher
        .domain_mut()
        .open_in_memory(path.to_path_buf(), fixture.project.clone(), false)
        .expect("注入夹具工程");
    if let Some(bytes) = &fixture.bytes {
        let hash = dispatcher
            .domain_mut()
            .put_asset(bytes.clone())
            .expect("放进会话 CAS 池");
        assert_eq!(hash, fixture.asset, "CAS 键必须由字节算出");
    }
    (dispatcher, auth)
}

/// 走真实 `tools/call` 管线（工具路径上不允许 JSON-RPC 层错误）。
fn call(dispatcher: &mut Dispatcher, auth: &str, arguments: Value) -> Value {
    call_named(dispatcher, auth, "yeban_render_master", arguments)
}

/// 与 [`call`] 同一条管线，但**点名工具**（`yeban_import_audio` 等也走这里）。
fn call_named(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    match (response.result, response.error) {
        (Some(result), None) => result,
        (None, Some(error)) => panic!("工具路径上不该有 JSON-RPC 错误: {error:?}"),
        other => panic!("result 与 error 必须恰好一个: {other:?}"),
    }
}

/// 判据 11 [⑧]：`dryRun` 给同一批**实测**数字，且一个字节都不写。
#[test]
fn dry_run_renders_the_audio_clip_without_writing_anything() {
    let scratch = Scratch::new("dryrun");
    let samples = pattern(480);
    let fixture = fixture(wav_f32(2, 48_000, &samples), &Tune::default());
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("demo.yeban"));
    let before = scratch.entries();

    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "dryRun": true}),
    );
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(scratch.entries(), before, "dryRun 不许写任何文件");
    let preview = &result["data"]["preview"];
    assert_eq!(preview["audio"]["clipsRendered"], 1);
    assert_eq!(preview["audio"]["assets"][0]["bytesPresent"], true);
    assert_eq!(preview["frames"], 48_000);
    assert_eq!(
        preview["payloadBytes"], 288_000,
        "48000 帧 × 2 声道 × 3 字节"
    );
    assert_eq!(preview["writesFile"], true, "预览要如实说真调用会写盘");
    assert_eq!(
        preview["wouldWrite"]["sha256"]
            .as_str()
            .expect("sha256")
            .len(),
        64
    );
}

/// 判据 12 [⑨]：同 `idempotencyKey` 不重复渲染（`mtime` 不变 + 删掉后重放不重建）。
#[test]
fn the_same_idempotency_key_does_not_render_the_audio_clip_twice() {
    let scratch = Scratch::new("idempotency");
    let samples = pattern(480);
    let fixture = fixture(wav_f32(2, 48_000, &samples), &Tune::default());
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("demo.yeban"));
    let out = scratch.join("idem.wav");
    let arguments = json!({
        "format": "wav",
        "sampleRate": 48000,
        "path": out.display().to_string(),
        "idempotencyKey": "audio-clip-k1",
    });

    let first = call(&mut dispatcher, &auth, arguments.clone());
    assert_eq!(first["status"], "success", "{first}");
    let metadata = fs::metadata(&out).expect("产物必须存在");
    let digest = AssetHash::of_bytes(&fs::read(&out).expect("读产物"))
        .as_str()
        .to_owned();

    let second = call(&mut dispatcher, &auth, arguments.clone());
    // 幂等命中时响应外面多一层 `replayed` 信封（主体仍是首次的 `ToolResponse`）。
    assert_eq!(second["replayed"], true, "第二次必须命中幂等缓存");
    assert_eq!(
        second["response"]["result"], first,
        "重放的主体必须与首次逐字节相同"
    );
    let after = fs::metadata(&out).expect("产物必须还在");
    assert_eq!(
        metadata.modified().expect("mtime"),
        after.modified().expect("mtime"),
        "同幂等键的重放不得重新渲染"
    );
    assert_eq!(
        AssetHash::of_bytes(&fs::read(&out).expect("读产物")).as_str(),
        digest,
        "重放必须给出同一份产物"
    );

    // 删掉产物后重放: 幂等缓存命中 ⇒ **不重建**（真渲染才会重建）。
    fs::remove_file(&out).expect("删产物");
    let third = call(&mut dispatcher, &auth, arguments);
    assert_eq!(third["replayed"], true, "{third}");
    assert!(
        !out.exists(),
        "幂等命中时不该重新渲染 —— 重新渲染会再写一次文件"
    );
}

// ---------------------------------------------------------------------------
// 判据 13：PDC
// ---------------------------------------------------------------------------

/// 判据 13 [⑩]：音频片段参与 [ARCH-PDC-001] 的延迟对齐，实测偏移 = `L_max`。
///
/// 夹具：两条音轨引用**不同电平**的两个素材（+0.5 / −0.25），都摆在 0 tick：
///
/// - `lat` 轨挂一个 48 帧延迟的设备 ⇒ 它的边延迟是 `L_max − 48 = 0`；
/// - `fast` 轨没有设备 ⇒ 它的边延迟是 `L_max − 0 = 48`。
///
/// 于是母带是：`[0,48)` = 0.5；`[48,480)` = 0.25；`[480,528)` = −0.25；之后静音。
/// 三个电平台阶把"补偿了恰好 48 帧"变成一个**逐样本可读**的读数，
/// 同时证明音频片段用的就是 `DeviceDefinition::latency_samples` 这张**唯一的**表
/// （响应里的 `latencySource` 也一并钉住）。
#[test]
fn pdc_shifts_the_audio_clip_branch_by_exactly_the_device_latency() {
    let scratch = Scratch::new("pdc");
    let slow_bytes = wav_f32(2, 48_000, &constant(480, 0.5));
    let fast_bytes = wav_f32(2, 48_000, &constant(480, -0.25));
    let slow_hash = AssetHash::of_bytes(&slow_bytes);
    let fast_hash = AssetHash::of_bytes(&fast_bytes);

    let master = id(1);
    let slow_track = id(2);
    let fast_track = id(3);
    let slow_clip = id(10);
    let fast_clip = id(11);
    let slow_placement = id(20);
    let fast_placement = id(21);
    let mut project = YebanProjectV1 {
        id: id(999),
        title: "pdc fixture".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_0001,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        slow_track,
        TrackV3 {
            id: slow_track,
            name: "lat".to_owned(),
            kind: TrackKind::Audio,
            devices: vec![DeviceDefinition {
                id: id(101),
                name: "lat48".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 48,
                plugin: None,
            }],
            clips: BTreeMap::from([(
                slow_placement,
                ClipPlacement {
                    id: slow_placement,
                    clip_id: slow_clip,
                    duration_ticks: ONE_SECOND_TICKS,
                    ..ClipPlacement::default()
                },
            )]),
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        fast_track,
        TrackV3 {
            id: fast_track,
            name: "fast".to_owned(),
            kind: TrackKind::Audio,
            clips: BTreeMap::from([(
                fast_placement,
                ClipPlacement {
                    id: fast_placement,
                    clip_id: fast_clip,
                    duration_ticks: ONE_SECOND_TICKS,
                    ..ClipPlacement::default()
                },
            )]),
            ..TrackV3::default()
        },
    );
    for (clip_id, name, hash) in [
        (slow_clip, "slow", slow_hash.clone()),
        (fast_clip, "fast", fast_hash.clone()),
    ] {
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: name.to_owned(),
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
                hash,
                original_path: format!("samples/{name}.wav"),
                byte_len: 44 + 480 * 8,
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),

                frames: None,
                sample_rate: None,
            },
        );
    }
    project.routing_graph.nodes = vec![slow_track, fast_track, master];
    for (seed, source) in [(40u32, slow_track), (41, fast_track)] {
        let edge_id = id(seed);
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: source,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.validate().expect("夹具必须合法");

    let mut assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
    assets.insert(slow_hash, slow_bytes);
    assets.insert(fast_hash, fast_bytes);
    let out = scratch.join("master.wav");
    let artifact = build_with(&project, &assets, &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    assert_eq!(data["longestPathFrames"], 48, "L_max 只能来自设备延迟");
    assert_eq!(
        data["latencySource"], "DeviceDefinition::latency_samples (track_latencies)",
        "音频片段不许自建第二延迟来源"
    );
    // 设备链的**参数**没有求值 ⇒ `deviceChainDsp` 必须登记（与 `render_master.rs`
    // 的延迟判据同一处置）。延迟本身是真的, 未实现的是 DSP 参数。
    assert_eq!(data["unsupported"], json!(["deviceChainDsp"]));
    assert_eq!(data["audio"]["clipsRendered"], 2);

    let rendered = payload_samples(&artifact);
    let tolerance = 1.0e-5;
    assert!(
        (frame_value(&rendered, 0) - 0.5).abs() < tolerance,
        "第 0 帧只有长支路 (+0.5)"
    );
    assert!(
        (frame_value(&rendered, 47) - 0.5).abs() < tolerance,
        "补偿还没生效: 前 48 帧只有长支路"
    );
    assert!(
        (frame_value(&rendered, 48) - 0.25).abs() < tolerance,
        "第 48 帧起快支路 (−0.25) 被补上 —— 实测偏移必须是 L_max: 实测 {}",
        frame_value(&rendered, 48)
    );
    assert!((frame_value(&rendered, 479) - 0.25).abs() < tolerance);
    assert!(
        (frame_value(&rendered, 480) + 0.25).abs() < tolerance,
        "长支路素材只有 480 帧, 之后只剩快支路的 −0.25: 实测 {}",
        frame_value(&rendered, 480)
    );
    assert!((frame_value(&rendered, 527) + 0.25).abs() < tolerance);
    assert!(frame_peak(&rendered, 528) <= 2.0 / 8_388_608.0);
    assert_eq!(
        first_audible_frame(&rendered, 0.01),
        Some(0),
        "带延迟设备的那条支路不补延迟"
    );
    let shifted = (48..480)
        .filter(|&frame| (frame_value(&rendered, frame) - 0.25).abs() < tolerance)
        .count();
    assert_eq!(shifted, 432, "48..480 共 432 帧必须是补偿后的电平 +0.25");
    let fast_only = (480..528)
        .filter(|&frame| (frame_value(&rendered, frame) + 0.25).abs() < tolerance)
        .count();
    assert_eq!(
        fast_only, 48,
        "480..528 共 48 帧只剩快支路的 −0.25 —— 这就是 48 帧补偿的**尾部**证据"
    );
}

// ---------------------------------------------------------------------------
// 判据 14 / 15：**只用 MCP 工具**从零把音频片段放上轨道并渲染出来
// ---------------------------------------------------------------------------

/// 一份"有音轨、没有片段池条目、没有摆放、池里没有字节"的起点工程。
///
/// 这正是 `yeban_import_audio` + `trackId` 要驱动的那条链路的起点：17 个工具里
/// **没有任何**工具能造出片段池条目或摆放（`propose_section` 需要工程里先有 MIDI 材料），
/// 因此本判据从"工程有音轨、音频侧一切为空"开始，把"登记 + 摆放"整件事交给工具。
fn empty_audio_project_around(bytes: &[u8]) -> Fixture {
    let mut fixture = fixture(
        bytes.to_vec(),
        &Tune {
            declare_in_index: false,
            provide_bytes: false,
            ..Tune::default()
        },
    );
    fixture.project.clip_pool.clear();
    for track in fixture.project.tracks.values_mut() {
        track.clips.clear();
    }
    fixture.project.assets.clear();
    fixture.bytes = None;
    fixture.project.validate().expect("起点工程必须合法");
    fixture
}

/// 判据 14 [端到端]：`yeban_import_audio`（带 `trackId`）→ `yeban_render_master`，
/// **不带任何判据旁路**：全程走真实 `tools/call` 管线。
///
/// 这条判据的牙齿：
/// - 把 `yeban_import_audio` 的摆放那一半去掉（只登记 `clip_pool`）⇒
///   `clipsRendered` 变 0、母带里没有素材样本 ⇒ 红；
/// - 把 `trackId` 悄悄忽略掉 ⇒ 同上；
/// - 把池里的字节当成"声明即可"（读 `project.assets` 而不是 CAS 池）⇒
///   `bytesPresent` 变 `false` ⇒ 红。
#[test]
fn the_mcp_tools_alone_place_and_render_an_audio_clip_from_zero() {
    let scratch = Scratch::new("tool-e2e");
    // 单声道 4800 帧 @48 kHz = 100 ms、恒定 0.5（母带里必须能测到这个电平）。
    let samples = vec![0.5f32; 4_800];
    let bytes = wav_f32(1, 48_000, &samples);
    let fixture = empty_audio_project_around(&bytes);
    let wav = scratch.join("kick.wav");
    fs::write(&wav, &bytes).expect("写素材文件");
    let out = scratch.join("master.wav");
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("demo.yeban"));

    // ---- ① 导入 + 摆放：一个工具、一次提交、两个字面事实 ----
    let imported = call_named(
        &mut dispatcher,
        &auth,
        "yeban_import_audio",
        json!({ "license": "CC0-1.0",
            "name": "Kick",
            "path": wav.display().to_string(),
            "trackId": id(2).to_canonical_string(),
            "startTick": 0,
            "gainDb": 0.0,
        }),
    );
    assert_eq!(imported["status"], "success", "{imported}");
    let data = &imported["data"];
    assert_eq!(data["created"], true, "片段是新的: {data}");
    assert_eq!(
        data["placement"]["placed"], true,
        "摆放必须真的提交: {data}"
    );
    assert_eq!(data["placement"]["trackId"], id(2).to_canonical_string());
    assert_eq!(data["placement"]["startTick"], 0);
    assert_eq!(data["decoded"]["frames"], 4_800, "单声道 4800 帧: {data}");
    assert_eq!(
        data["placement"]["durationTicks"], 192,
        "4800 帧 @48k / 120 BPM ⇒ 0.1 s = 0.2 拍 ⇒ 192 tick (整数关系): {data}"
    );
    let placement_id = data["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned();

    // 工程侧：摆放真的落在音轨上（不是只出现在响应里）。
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let landed = project
        .tracks
        .get(&id(2))
        .expect("音轨在场")
        .clips
        .get(&EntityId::from_str(&placement_id).expect("ULID"))
        .expect("摆放必须在音轨的 clips 上");
    assert_eq!(landed.duration_ticks, 192);
    // ⭐ 步 ② 起：工具面导入**同时**声明工程索引（`Op::SetAsset`，与 `AddClip` 同批）
    // ⇒ 这里断言**有**那一条，且它带着调用方给的许可。
    assert_eq!(
        project.assets.len(),
        1,
        "工程 assets 索引必须有那一条 (步 ② 起; 此前是 needs-3)"
    );
    assert_eq!(
        project.assets.values().next().expect("一条索引项").license,
        "CC0-1.0",
        "许可来自调用方 (MUST-GATE-014)"
    );

    // ---- ② 渲染：片段真的进母带，且字节真的从会话 CAS 池里读到 ----
    let rendered = call_named(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    assert_eq!(data["audio"]["clipsRendered"], 1, "{data}");
    let assets = data["audio"]["assets"].as_array().expect("assets");
    assert_eq!(assets.len(), 1);
    assert_eq!(
        assets[0]["bytesPresent"], true,
        "渲染读的是会话 CAS 池, 不是 project.assets 索引: {assets:?}"
    );
    assert_eq!(assets[0]["renderedFrames"], 4_800, "{assets:?}");
    assert_eq!(assets[0]["resampled"], false, "同为 48 kHz ⇒ 不重采样");
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|key| key == "audioClips"),
        "已渲染的片段不得登记为 unsupported: {data}"
    );
    let source = data["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["node"] == id(2).to_canonical_string())
        .expect("音频轨必须在 sources 里");
    assert_eq!(source["audioClips"], 1, "{source}");
    assert_eq!(source["audioClipsUnrendered"], 0, "{source}");
    assert_eq!(source["kind"], "audio-clip", "{source}");

    // ---- ③ 母带载荷里真的有那段素材（不是"报了个数字"） ----
    let produced = fs::read(&out).expect("读产物");
    let parsed = parse_container(&produced).expect("产物必须是合法 WAVE 容器");
    let rendered_samples = decode_i24(&produced[parsed.data.clone()]);
    // 实测口径（音频片段路径）：`pan == 0` 时增益**不做** −3 dB 衰减 ⇒ 单声道 0.5
    // 原样进两个输出声道（与 MIDI 合成源总是走等功率声相不同）。
    let expected = 0.5f32;
    assert!(
        (peak(&rendered_samples) - expected).abs() < 1.0e-3,
        "素材电平 0.5 必须出现在母带里 (实测口径期望 {expected}): 实测 {}",
        peak(&rendered_samples)
    );
    assert!(
        (frame_value(&rendered_samples, 0) - expected).abs() < 1.0e-3,
        "第 0 帧就是素材: 实测 {}",
        frame_value(&rendered_samples, 0)
    );
    assert!(
        (frame_value(&rendered_samples, 4_799) - expected).abs() < 1.0e-3,
        "第 4799 帧仍在摆放时值内: 实测 {}",
        frame_value(&rendered_samples, 4_799)
    );
}

/// 判据 15 [端到端 + 确定性的载体]：导入 + 摆放 ⇒ 保存 ⇒ 关闭 ⇒ 重开 ⇒ 再渲染，
/// **两处的事实与产物摘要必须一致**。
///
/// 这条判据钉住的是"字节从哪来"的**结论**：容器的 `assets/{sha256}` 条目由会话 CAS 池
/// 写出，**与索引无关** —— ⭐ 步 ② 起 `yeban_import_audio` **同时**声明了
/// `project.assets` 索引（`Op::SetAsset`，`MUST-GATE-014` 的许可留痕），
/// 而渲染读的**仍然**是池里的字节。因此重开之后渲染仍然读得到字节
/// （`bytesPresent: true`），**且**索引项带着调用方给的许可一起往返（下面断言）。
///
/// 牙齿：谁把"保存/打开"改成以 `project.assets` 索引为字节的准入条件，
/// 这一条立刻红（重开之后 `bytesPresent` 变 `false`、`clipsRendered` 变 0）。
#[test]
fn a_placed_audio_clip_survives_save_close_reopen_with_its_assets_index() {
    let scratch = Scratch::new("tool-e2e-reopen");
    let samples = vec![0.5f32; 4_800];
    let bytes = wav_f32(1, 48_000, &samples);
    let fixture = empty_audio_project_around(&bytes);
    let project_path = scratch.join("demo.yeban");
    let wav = scratch.join("kick.wav");
    fs::write(&wav, &bytes).expect("写素材文件");
    let first_out = scratch.join("first.wav");
    let second_out = scratch.join("second.wav");
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &project_path);

    let imported = call_named(
        &mut dispatcher,
        &auth,
        "yeban_import_audio",
        json!({ "license": "CC0-1.0",
            "name": "Kick",
            "path": wav.display().to_string(),
            "trackId": id(2).to_canonical_string(),
            "startTick": 0,
        }),
    );
    assert_eq!(imported["data"]["placement"]["placed"], true, "{imported}");

    let saved = call_named(&mut dispatcher, &auth, "yeban_save_project", json!({}));
    assert_eq!(saved["status"], "success", "{saved}");
    assert_eq!(saved["data"]["saved"], true, "{saved}");
    assert_eq!(
        saved["data"]["assets"], 1,
        "容器里必须有 1 条 assets/{{sha256}}（字节随池走, 与索引无关）: {saved}"
    );

    let first = call_named(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"format": "wav", "sampleRate": 48000, "path": first_out.display().to_string()}),
    );
    assert_eq!(first["data"]["audio"]["clipsRendered"], 1, "{first}");

    // 关闭（保存并释放锁）⇒ 重新打开 ⇒ 再渲染。
    let closed = call_named(&mut dispatcher, &auth, "yeban_close_project", json!({}));
    assert_eq!(closed["status"], "success", "{closed}");
    let reopened = call_named(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": project_path.display().to_string()}),
    );
    assert_eq!(reopened["status"], "success", "{reopened}");
    assert_eq!(
        reopened["data"]["assets"], 1,
        "重开后池里必须有那份字节: {reopened}"
    );
    assert_eq!(
        reopened["data"]["project"]["clipCount"], 1,
        "片段池条目跨保存存活: {reopened}"
    );
    // ⭐ **本断言在步 ② 被显式改过**（正是上面那段注释要求的那一刻）：
    // `yeban_import_audio` 现在在**同一个 `Op::Batch`** 里声明索引
    // （`Op::SetAsset`，模型 `8bb21154` 补齐）⇒ 索引**跨保存/重开存活**，
    // 且**带着调用方给的许可**（`MUST-GATE-014` 的"逐条可查"因此有了落点）。
    let reopened_assets = &dispatcher
        .domain()
        .active_project()
        .expect("活跃工程")
        .assets;
    assert_eq!(
        reopened_assets.len(),
        1,
        "重开之后 project.assets 索引必须**有**那一条 (步 ② 起)"
    );
    let declared = reopened_assets.values().next().expect("一条索引项");
    assert_eq!(
        declared.license, "CC0-1.0",
        "许可必须随容器往返 (MUST-GATE-014 要求逐条可查)"
    );
    assert_eq!(
        declared.media_kind,
        yeban_model::MediaKind::Audio,
        "索引项的介质种类"
    );

    let second = call_named(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"format": "wav", "sampleRate": 48000, "path": second_out.display().to_string()}),
    );
    assert_eq!(second["status"], "success", "{second}");
    assert_eq!(
        second["data"]["audio"]["clipsRendered"], 1,
        "重开之后片段仍然进母带: {second}"
    );
    assert_eq!(
        second["data"]["audio"]["assets"][0]["bytesPresent"], true,
        "重开之后字节仍然在会话 CAS 池里: {second}"
    );
    // 两次渲染：`bext` 的两条戳取自**工程创建时刻**（`#214` 起，不再取墙钟）
    // ⇒ 与注入时钟无关，产物逐字节相同。
    let first_bytes = fs::read(&first_out).expect("第一次产物");
    let second_bytes = fs::read(&second_out).expect("第二次产物");
    assert_eq!(
        first_bytes, second_bytes,
        "同一工程 ⇒ 两次渲染必须逐字节相同"
    );
    assert_eq!(
        first["data"]["sha256"], second["data"]["sha256"],
        "同一工程 ⇒ 同一 sha256"
    );
}

/// **>2 声道的素材被拒绝，而不是静默丢声道**（`RENDER_FAILED` +
/// `data.reason = "assetChannelLayout"`），且被拒的渲染**不落盘**。
///
/// 为什么必须有这一条：`clip_math::channel_layout(4, 2)` 返回 `None`，而这条 `None`
/// 分支是"绝不悄悄降混"这条契约的**唯一**证据。它此前没有任何判据 —— 第四批注入
/// （`assetChannelLayout` 那条分支被改成 `continue`）在**全量**测试下全绿。
///
/// 注入（实测红）：把这条 `return Err(...)` 换成 `continue`（把 4 声道素材当"没渲染"）
/// ⇒ 本判据红。
#[test]
fn a_multichannel_asset_is_refused_instead_of_silently_downmixed() {
    let scratch = Scratch::new("channel-layout");
    // 4 声道：两份立体声图案拼起来（解码只看 WAV 头里的声道数与帧数）。
    let mut samples = pattern(480);
    samples.extend(pattern(480));
    let quad = fixture(wav_f32(4, 48_000, &samples), &Tune::default());
    let out = scratch.join("master.wav");
    let fault = build_with(&quad.project, &pool(&quad), &out, args(&out))
        .expect_err("4 声道素材进立体声母线必须被拒");
    assert_eq!(fault.domain_code(), Some(ErrorCode::RenderFailed));
    let value = fault.into_result().expect("带内");
    assert_eq!(value["error"]["code"], "RENDER_FAILED");
    assert_eq!(value["error"]["data"]["reason"], "assetChannelLayout");
    assert_eq!(value["error"]["data"]["sourceChannels"], 4);
    assert_eq!(value["error"]["data"]["targetChannels"], 2);
    assert_eq!(
        value["error"]["data"]["supported"],
        json!([1, 2]),
        "报文必须列出支持的声道数, 便于自纠"
    );
    assert!(!out.exists(), "被拒的渲染不得留下半成品");

    // 阴性对照: 单声道素材（supported 里的另一项）照旧渲染得出来。
    let single = fixture(wav_f32(1, 48_000, &pattern(240)), &Tune::default());
    let mono_out = scratch.join("mono.wav");
    let artifact = build_with(&single.project, &pool(&single), &mono_out, args(&mono_out))
        .expect("单声道素材必须能渲染");
    assert_eq!(
        artifact.response_data()["audio"]["assets"][0]["channelLayout"],
        "mono-to-all",
        "单声道素材走 `ChannelLayout::MonoToAll` 的规范名 (与 clip_math 同一份真相)"
    );
}

// ===========================================================================
// 任务单 `#256`：发送增益自动化（`SendGain`）在离线导出里真的被求值
// ===========================================================================

/// `#256` 实测：发送渐强工程的**浮点母带位级摘要**。
///
/// 它与 `crates/yeban-app/tests/send_gain_automation_export.rs` 里的同名常量**逐字相同**
/// —— 这是“两条导出产出同一位级母带”的机械锚（两条判据各自钉住它，任一侧漂移就红）。
const SEND_RAMP_MASTER_DIGEST: &str =
    "b0897bc0e84190746037c73c9311241aeb1f97374d75e0e558379c1d9652b72f";

/// 给一条**发送**边加一条 `SendGain` 泳道。
fn with_send_lane(
    mut project: YebanProjectV1,
    track_id: EntityId,
    edge_id: EntityId,
    points: &[(u64, f32)],
    read_enabled: bool,
    first_point_seed: u32,
) -> YebanProjectV1 {
    let target = AutomationTarget::SendGain { track_id, edge_id };
    let mut map = BTreeMap::new();
    for (index, (tick, value)) in points.iter().enumerate() {
        let point = AutomationPoint {
            id: id(first_point_seed + index as u32),
            tick: *tick,
            value: *value,
            curve: CurveType::Linear,
        };
        map.insert(point.id, point);
    }
    project
        .tracks
        .get_mut(&track_id)
        .expect("目标音轨必须存在")
        .automation_lanes
        .insert(
            target,
            AutomationLane {
                target,
                points: map,
                read_enabled,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
    project.validate().expect("带发送泳道的夹具必须合法");
    project
}

/// 把 "Lead → Master" 改成 "Lead →(send) Aux → Master"（隔离出发送增益的落点）。
///
/// 直接边 `id(40)` 被取走：否则 Lead 还有一条**绕过发送**的直达路径，发送量渐强
/// 会被直达信号掩盖，判据就测不到 `SendGain`。
fn with_send_bus(mut fixture: Fixture) -> Fixture {
    let lead = id(2);
    let master = id(1);
    let aux = id(3);
    let send_edge = id(42);
    let aux_edge = id(43);
    fixture.project.tracks.insert(
        aux,
        TrackV3 {
            id: aux,
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        },
    );
    fixture.project.routing_graph.edges.remove(&id(40));
    fixture.project.routing_graph.nodes = vec![lead, aux, master];
    fixture.project.routing_graph.edges.insert(
        send_edge,
        RoutingEdge {
            id: send_edge,
            source_node: lead,
            destination_node: aux,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    fixture.project.routing_graph.edges.insert(
        aux_edge,
        RoutingEdge {
            id: aux_edge,
            source_node: aux,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    fixture.project.validate().expect("发送总线夹具必须合法");
    fixture
}

/// 4 等段的**左声道**峰值（与 app 侧 `#243` 判据同一网格：`frames / 4`）。
fn four_window_peaks(samples: &[f32], frames: usize) -> [f32; 4] {
    let window = frames / 4;
    let mut peaks = [0.0f32; 4];
    for (index, peak) in peaks.iter_mut().enumerate() {
        let start = index * window;
        let end = (start + window).min(samples.len() / 2);
        *peak = (start..end).fold(0.0f32, |acc, frame| acc.max(frame_peak(samples, frame)));
    }
    peaks
}

/// ⭐ 判据 2/5：`tick 0 = -60 dB → tick 1920 = 0 dB` 的发送渐强 ⇒ 4 段严格递增。
///
/// 理论末/首 ≈ 1000×（dB 线性化后 -60→0）；判据只要 ≥ 3×（与 `#243` 同一条下界，
/// 留出源波形/平滑的余量）。
#[test]
fn a_send_gain_ramp_is_strictly_monotonic_and_reported_applied() {
    let scratch = Scratch::new("send-ramp");
    let mut fixture = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    fixture.project = with_send_lane(
        fixture.project,
        id(2),
        id(42),
        &[(0, -60.0), (ONE_SECOND_TICKS, 0.0)],
        true,
        200,
    );
    let out = scratch.join("send-ramp.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    let samples = payload_samples(&artifact);
    let peaks = four_window_peaks(&samples, 48_000);
    println!(
        "### MCP 发送渐强 4 段峰值 = {peaks:?} / ratio = {:.6} / sha256 = {} / masterDigest = {}",
        peaks[3] / peaks[0],
        artifact.sha256,
        artifact.master_digest
    );
    assert!(
        peaks[0] < peaks[1] && peaks[1] < peaks[2] && peaks[2] < peaks[3],
        "4 段必须严格单调递增: {peaks:?}"
    );
    assert!(peaks[3] / peaks[0] >= 3.0, "{peaks:?}");
    assert_eq!(
        artifact.master_digest, SEND_RAMP_MASTER_DIGEST,
        "发送渐强的浮点母带必须与 app 侧逐位相同"
    );

    // 读数：这条 `SendGain` 泳道真的被应用；`automationLanes` 不再出现。
    assert_eq!(data["automation"]["lanes"], 1);
    assert_eq!(data["automation"]["evaluableLanes"], 1);
    assert_eq!(data["automation"]["appliedLanes"], 1);
    assert_eq!(data["automation"]["unsupportedLanes"], 0);
    assert_eq!(
        data["automation"]["targetsSupported"],
        json!([
            "TrackVolume",
            "TrackPan",
            "SendGain",
            "DeviceParam",
            "MidiCc"
        ]),
        "⭐ #257：TrackPan 也进了支持集合；⭐ #266：DeviceParam 进集合（只到 output_gain_db）"
    );
    assert_eq!(
        data["automation"]["tracks"][0]["lanes"][0]["target"],
        "SendGain"
    );
    assert_eq!(data["automation"]["tracks"][0]["lanes"][0]["applied"], true);
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "被应用的 SendGain 泳道不许再报 automationLanes: {data}"
    );
}

/// ⭐ 判据 3/4：无泳道、`readEnabled:false`、曲线恒等于静态边增益 ⇒ 三者**逐字节相同**。
#[test]
fn send_gain_identity_paths_are_byte_identical_to_no_lane() {
    let scratch = Scratch::new("send-identity");
    let base = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    let baseline_out = scratch.join("send-base.wav");
    let baseline = build_with(
        &base.project,
        &pool(&base),
        &baseline_out,
        args(&baseline_out),
    )
    .expect("渲染");
    let baseline_len = payload_samples(&baseline).len();

    // 关掉的泳道。
    let mut disabled = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    disabled.project = with_send_lane(
        disabled.project,
        id(2),
        id(42),
        &[(0, -60.0), (ONE_SECOND_TICKS, 0.0)],
        false,
        210,
    );
    let disabled_out = scratch.join("send-disabled.wav");
    let disabled = build_with(
        &disabled.project,
        &pool(&disabled),
        &disabled_out,
        args(&disabled_out),
    )
    .expect("渲染");
    assert_eq!(
        disabled.sha256, baseline.sha256,
        "readEnabled:false 必须等于没有泳道"
    );
    assert_eq!(disabled.master_digest, baseline.master_digest);

    // 曲线处处等于静态边增益（None = 0 dB）。
    let mut flat = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    flat.project = with_send_lane(
        flat.project,
        id(2),
        id(42),
        &[(0, 0.0), (960, 0.0), (ONE_SECOND_TICKS, 0.0)],
        true,
        220,
    );
    let flat_out = scratch.join("send-flat.wav");
    let flat = build_with(&flat.project, &pool(&flat), &flat_out, args(&flat_out)).expect("渲染");
    println!(
        "### MCP 恒等: baseline={} disabled={} flat={}",
        baseline.sha256, disabled.sha256, flat.sha256
    );
    assert_eq!(flat.sha256, baseline.sha256, "静态恒等必须逐字节相同");
    assert_eq!(flat.master_digest, baseline.master_digest);
    assert_eq!(baseline_len, payload_samples(&flat).len());
}

/// ⭐ 判据 7：源轨 `mute:true` + 一条 0 dB 的发送泳道 ⇒ 仍全静音（不被复活）。
#[test]
fn a_send_gain_lane_does_not_resurrect_a_muted_source() {
    let scratch = Scratch::new("send-mute");
    let mut base = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    base.project.tracks.get_mut(&id(2)).expect("Lead").mute = true;
    let base_out = scratch.join("send-mute-base.wav");
    let baseline =
        build_with(&base.project, &pool(&base), &base_out, args(&base_out)).expect("渲染");

    let mut muted = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    muted.project.tracks.get_mut(&id(2)).expect("Lead").mute = true;
    muted.project = with_send_lane(muted.project, id(2), id(42), &[(0, 0.0)], true, 230);
    let out = scratch.join("send-mute.wav");
    let artifact = build_with(&muted.project, &pool(&muted), &out, args(&out)).expect("渲染");
    let samples = payload_samples(&artifact);
    let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    println!(
        "### MCP 静音轨 + 0 dB 发送泳道: peak={peak} sha={}",
        artifact.sha256
    );
    assert!(
        peak <= 2.0 / 8_388_608.0,
        "静音轨的发送必须仍全静音（peak={peak}）"
    );
    assert_eq!(
        artifact.sha256, baseline.sha256,
        "自动化不许改变静音源的字节"
    );
}

/// ⭐ 判据 6：`SendGain` 标成 `applied:true`，而 `DeviceParam`/`Macro` **仍** `applied:false`
///（`automationLanes` 是**共用键** ⇒ 键不能删，只有 `SendGain` 从“不可应用”变成“可应用”）。
#[test]
fn send_gain_applies_while_device_param_and_macro_stay_unsupported() {
    let scratch = Scratch::new("send-mixed");
    let mut fixture = with_send_bus(fixture(
        wav_f32(2, 48_000, &constant(48_000, 0.5)),
        &Tune::default(),
    ));
    fixture
        .project
        .tracks
        .get_mut(&id(2))
        .expect("Lead")
        .devices = vec![DeviceDefinition {
        id: id(101),
        name: "dev".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![yeban_model::ParameterValue {
            name: "mix".to_owned(),
            value: 0.5,
            unit: Some("%".to_owned()),
        }],
        latency_samples: 0,
        plugin: None,
    }];
    fixture.project.tracks.get_mut(&id(2)).expect("Lead").macros =
        vec![yeban_model::MacroParameter {
            name: "macro".to_owned(),
            value: 0.5,
            mappings: Vec::new(),
        }];
    let target_device = AutomationTarget::DeviceParam {
        track_id: id(2),
        slot_index: 0,
        param_index: 0,
    };
    let target_macro = AutomationTarget::Macro {
        track_id: id(2),
        macro_index: 0,
    };
    let mut project = with_send_lane(
        fixture.project,
        id(2),
        id(42),
        &[(0, -60.0), (ONE_SECOND_TICKS, 0.0)],
        true,
        240,
    );
    for (index, target) in [target_device, target_macro].into_iter().enumerate() {
        let point = AutomationPoint {
            id: id(250 + index as u32),
            tick: 0,
            value: 0.5,
            curve: CurveType::Linear,
        };
        project
            .tracks
            .get_mut(&id(2))
            .expect("Lead")
            .automation_lanes
            .insert(
                target,
                AutomationLane {
                    target,
                    points: BTreeMap::from([(point.id, point)]),
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                },
            );
    }
    project.validate().expect("混合泳道夹具必须合法");
    fixture.project = project;

    let out = scratch.join("send-mixed.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    println!(
        "### MCP 混合泳道 automation = {}",
        serde_json::to_string(&data["automation"]).expect("JSON")
    );
    // ⭐ `#263` 判据 5 的**修前/修后同一个数**：带 `DeviceParam` 泳道的整文件 sha256。
    println!("### MCP 混合泳道 sha256 = {}", artifact.sha256);
    println!(
        "### MCP 混合泳道 masterDigest = {}",
        data["masterDigest"].as_str().unwrap_or("<none>")
    );
    let lanes = data["automation"]["tracks"][0]["lanes"]
        .as_array()
        .expect("lanes");
    let lane = |target: &str| {
        lanes
            .iter()
            .find(|lane| lane["target"] == target)
            .unwrap_or_else(|| panic!("缺少 {target} 泳道: {lanes:?}"))
    };
    assert_eq!(lane("SendGain")["applied"], true);
    assert_eq!(lane("DeviceParam")["applied"], false);
    assert_eq!(lane("Macro")["applied"], false);
    // ⭐ `#263`：端到端读数里，`DeviceParam` 的序数地址(0,0)必须解析成**设备身份**
    // 与**参数名原文**；名字不在白名单 ⇒ `paramNotSupported`，但名字仍然报。
    assert_eq!(
        lane("DeviceParam")["resolvedDeviceId"],
        id(101).to_canonical_string(),
        "槽位 0 此刻指到的是 id(101)（不是下标 0）"
    );
    assert_eq!(lane("DeviceParam")["resolvedParamName"], "mix");
    assert_eq!(lane("DeviceParam")["unresolved"], "paramNotSupported");
    assert_eq!(lane("Macro")["resolvedDeviceId"], Value::Null, "非设备目标");
    assert_eq!(
        lane("Macro")["resolvedParamName"],
        Value::Null,
        "非设备目标"
    );
    assert_eq!(lane("Macro")["unresolved"], Value::Null, "非设备目标");
    assert_eq!(data["automation"]["appliedLanes"], 1);
    assert_eq!(data["automation"]["unsupportedLanes"], 2);
    assert!(
        data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "DeviceParam/Macro 仍不支持 ⇒ automationLanes 键必须留着: {data}"
    );
    assert_eq!(
        data["automation"]["targetsUnsupported"],
        json!(["Macro"]),
        "⭐ #257：TrackPan 已支持；⭐ #266：DeviceParam 已支持（只到 output_gain_db）⇒ 只剩 Macro"
    );
    // 判据 2 的另一半：同一条渲染里发送渐强仍然生效。
    let peaks = four_window_peaks(&payload_samples(&artifact), 48_000);
    assert!(
        peaks[0] < peaks[1] && peaks[1] < peaks[2] && peaks[2] < peaks[3],
        "{peaks:?}"
    );
}

/// ⭐ `#257`：`TrackPan` 自动化在 `yeban_render_master` 里生效，且浮点母带摘要与
/// `--export-wav` **逐位相同**（两条导出共用 `TrackPanAutomation`、同一条曲线、同一个
/// 128 帧块网格）。
///
/// 判据：前段左重、后段右重（L/R 比反向）；`data.automation` 报 `TrackPan applied:true`；
/// `masterDigest` 与 `crates/yeban-app/tests/pan_automation_export.rs` 的同名常量**逐字相同**。
#[test]
fn a_track_pan_ramp_moves_left_to_right_and_matches_the_cli_digest() {
    const PAN_RAMP_MASTER_DIGEST: &str =
        "84e17115c2895a44a7b57d7b2638ca4a4ea8aed32f98f95b7b85d70631068ad4";
    let scratch = Scratch::new("pan-ramp");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let mut fixture = fixture(bytes, &Tune::default());
    let lead = id(2);
    let target = AutomationTarget::TrackPan { track_id: lead };
    let mut points = BTreeMap::new();
    for (seed, tick, value) in [(301u32, 0u64, -1.0f32), (302, ONE_SECOND_TICKS, 1.0)] {
        let point = AutomationPoint {
            id: id(seed),
            tick,
            value,
            curve: CurveType::Linear,
        };
        points.insert(point.id, point);
    }
    fixture
        .project
        .tracks
        .get_mut(&lead)
        .expect("Lead")
        .automation_lanes
        .insert(
            target,
            AutomationLane {
                target,
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
    fixture.project.validate().expect("夹具合法");

    let out = scratch.join("pan-ramp.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    let samples = payload_samples(&artifact);
    println!(
        "### MCP pan automation = {}",
        serde_json::to_string(&data["automation"]).expect("JSON")
    );
    let frames = usize::try_from(artifact.frames).expect("帧数");
    let mid = frames / 2;
    let half = |from: usize, to: usize| {
        let mut left = 0.0f64;
        let mut right = 0.0f64;
        for frame in from..to {
            left += f64::from(samples[frame * 2].abs());
            right += f64::from(samples[frame * 2 + 1].abs());
        }
        (left, right)
    };
    let (early_l, early_r) = half(0, mid);
    let (late_l, late_r) = half(mid, frames);
    let early = early_l / early_r;
    let late = late_l / late_r;
    println!(
        "### MCP pan ramp: digest={} sha={} early L/R={early:.6} late L/R={late:.6}",
        data["masterDigest"], data["sha256"]
    );
    assert!(early > 2.0, "前段必须左重: L/R={early:.6}");
    assert!(late < 0.5, "后段必须右重: L/R={late:.6}");
    assert!(early > late, "两段 L/R 比必须反向: {early} vs {late}");
    assert_eq!(
        data["masterDigest"].as_str().expect("masterDigest"),
        PAN_RAMP_MASTER_DIGEST,
        "声相渐强的浮点母带必须与 CLI 侧逐位相同"
    );
    // 读数：TrackPan 真的被应用、`automationLanes` 不再出现。
    assert_eq!(
        data["automation"]["tracks"][0]["lanes"][0]["target"],
        "TrackPan"
    );
    assert_eq!(data["automation"]["tracks"][0]["lanes"][0]["applied"], true);
    assert_eq!(
        data["automation"]["targetsSupported"],
        json!([
            "TrackVolume",
            "TrackPan",
            "SendGain",
            "DeviceParam",
            "MidiCc"
        ])
    );
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "被应用的 TrackPan 泳道不许再报 automationLanes: {data}"
    );
}

// ---------------------------------------------------------------------------
// ⭐ `#266`：`DeviceParam`（本单只接 `output_gain_db`）在 `yeban_render_master` 里生效
// ---------------------------------------------------------------------------

/// 给一条轨的**槽位 0** 放一台只写了一个参数的内置效果器，并（可选）给它挂一条
/// `DeviceParam { slot: 0, param: 0 }` 泳道。
fn with_device_param_lane(
    project: &mut YebanProjectV1,
    track_id: EntityId,
    param_name: &str,
    static_value: f32,
    points: &[(u64, f32)],
    read_enabled: bool,
    first_point_seed: u32,
) {
    let track = project.tracks.get_mut(&track_id).expect("目标音轨必须存在");
    track.devices.push(DeviceDefinition {
        id: id(101),
        name: "strip".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![ParameterValue {
            name: param_name.to_owned(),
            value: static_value,
            unit: None,
        }],
        latency_samples: 0,
        plugin: None,
    });
    let target = AutomationTarget::DeviceParam {
        track_id,
        slot_index: 0,
        param_index: 0,
    };
    let mut map = BTreeMap::new();
    for (index, (tick, value)) in points.iter().enumerate() {
        let point = AutomationPoint {
            id: id(first_point_seed + index as u32),
            tick: *tick,
            value: *value,
            curve: CurveType::Linear,
        };
        map.insert(point.id, point);
    }
    track.automation_lanes.insert(
        target,
        AutomationLane {
            target,
            points: map,
            read_enabled,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        },
    );
    project.validate().expect("带设备参数泳道的夹具必须合法");
}

/// ⭐ `#266` 判据 1/2/4/6：`output_gain_db` 从 `0` 渐降到 `−12 dB` ⇒ 四段峰值严格
/// 单调递减，`data.automation` 报 `DeviceParam applied:true`，浮点母带与 CLI 逐位相同。
#[test]
fn a_device_param_ramp_lowers_the_master_and_matches_the_cli_digest() {
    const DEVICE_RAMP_MASTER_DIGEST: &str =
        "a47b0538ec3a4355c5349ef855fae5a1bfae92533aa84dc2591119abf4494157";
    let scratch = Scratch::new("device-param-ramp");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let mut fixture = fixture(bytes, &Tune::default());
    let lead = id(2);
    with_device_param_lane(
        &mut fixture.project,
        lead,
        "output_gain_db",
        0.0,
        &[(0, 0.0), (ONE_SECOND_TICKS, -12.0)],
        true,
        310,
    );
    let out = scratch.join("device-param-ramp.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    let samples = payload_samples(&artifact);
    let frames = usize::try_from(artifact.frames).expect("帧数");
    let peaks = four_window_peaks(&samples, frames);
    println!(
        "### MCP device-param ramp: digest={} sha={} peaks={peaks:?}\n\
         ###   automation={}",
        data["masterDigest"],
        data["sha256"],
        serde_json::to_string(&data["automation"]).expect("JSON")
    );
    assert!(
        peaks[0] > peaks[1] && peaks[1] > peaks[2] && peaks[2] > peaks[3],
        "四段峰值必须严格单调递减: {peaks:?}"
    );
    assert_eq!(
        data["masterDigest"].as_str().expect("masterDigest"),
        DEVICE_RAMP_MASTER_DIGEST,
        "设备参数渐降的浮点母带必须与 CLI 侧逐位相同"
    );
    let lanes = data["automation"]["tracks"][0]["lanes"]
        .as_array()
        .expect("lanes");
    assert_eq!(lanes.len(), 1);
    let lane = &lanes[0];
    assert_eq!(lane["target"], "DeviceParam");
    assert_eq!(lane["supported"], true);
    assert_eq!(lane["applied"], true);
    assert_eq!(lane["resolvedParamName"], "output_gain_db");
    assert_eq!(lane["unresolved"], Value::Null);
    assert_eq!(
        data["automation"]["targetsSupported"],
        json!([
            "TrackVolume",
            "TrackPan",
            "SendGain",
            "DeviceParam",
            "MidiCc"
        ]),
        "⭐ #266：DeviceParam 已支持（只到 output_gain_db）"
    );
    assert_eq!(
        data["automation"]["targetsUnsupported"],
        json!(["Macro"]),
        "⭐ #266：收掉 DeviceParam，Macro 仍不支持"
    );
    assert_eq!(data["automation"]["appliedLanes"], 1);
    assert_eq!(data["automation"]["unsupportedLanes"], 0);
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "被应用的 DeviceParam 泳道不许再报 automationLanes: {data}"
    );
}

/// ⭐ `#266` 判据 7：泳道指向**白名单外**的名字（`mix`）⇒ **不落点**（母带与无泳道
/// 逐字节相同），但 `deviceChainDsp` **仍然登记**（⛔ 不沉默）。
#[test]
fn a_device_param_lane_on_an_unhandled_name_does_not_land_but_registers_device_chain_dsp() {
    let scratch = Scratch::new("device-param-mix");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let mut fixture = fixture(bytes.clone(), &Tune::default());
    let lead = id(2);
    with_device_param_lane(
        &mut fixture.project,
        lead,
        "mix",
        0.5,
        &[(0, 1.0), (ONE_SECOND_TICKS, 0.0)],
        true,
        320,
    );
    let out = scratch.join("device-param-mix.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    // 同一个工程、同一台设备，只是**没有泳道**（对照）。
    let mut without_lane = fixture;
    without_lane
        .project
        .tracks
        .get_mut(&lead)
        .expect("Lead")
        .automation_lanes
        .clear();
    without_lane.project.validate().expect("对照夹具合法");
    let base_out = scratch.join("device-param-mix-baseline.wav");
    let base = build_with(
        &without_lane.project,
        &pool(&without_lane),
        &base_out,
        args(&base_out),
    )
    .expect("对照渲染");
    println!(
        "### MCP device-param mix: digest={} base_digest={} unsupported={}",
        data["masterDigest"],
        base.response_data()["masterDigest"],
        data["unsupported"]
    );
    assert_eq!(
        data["masterDigest"],
        base.response_data()["masterDigest"],
        "白名单外的名字不许改母带一个字节"
    );
    let lane = &data["automation"]["tracks"][0]["lanes"][0];
    assert_eq!(lane["target"], "DeviceParam");
    assert_eq!(lane["resolvedParamName"], "mix");
    assert_eq!(lane["unresolved"], "paramNotSupported");
    assert_eq!(lane["supported"], false);
    assert_eq!(lane["applied"], false);
    let unsupported = data["unsupported"].as_array().expect("unsupported");
    assert!(
        unsupported.iter().any(|value| value == "deviceChainDsp"),
        "设备链里仍有未消费的名字 ⇒ 必须登记 deviceChainDsp: {data}"
    );
    assert!(
        unsupported.iter().any(|value| value == "automationLanes"),
        "不可落点的泳道必须登记 automationLanes: {data}"
    );
}

/// ⭐ `#267`/`#293`/`#304` 判据：**静态投影消费、但自动化不落点**的名字
/// （现在只剩卷积 IR 形状的 `conv_ir_decay_s`）⇒ **不落点**
/// （母带与“清掉泳道”逐字节相同），但**不沉默**（靠 `automationLanes` 登记）。
///
/// | 名字 | `supported` / `applied` | `unresolved` | `deviceChainDsp` | 为什么 |
/// | :--- | :--- | :--- | :--- | :--- |
/// | `conv_ir_decay_s` | `false` / `false` | `null` | **不登记** | 名字**被卷积的静态投影消费** ⇒ 设备链没有"没消费的参数"；但它是**构造期 IR 形状** ⇒ 自动化不落点 |
///
/// ⚠ `#303` 曾让 `threshold_db` 停在这一类（`unresolved: null`、不登记
/// `deviceChainDsp`，但 `supported: false`）；⭐ `#304` 把它接进自动化名字表 ⇒
/// 本测试不再收它，压缩阈值现在由
/// `an_automated_compressor_threshold_really_lands_and_flat_is_byte_identical` 覆盖。
#[test]
fn names_outside_the_insert_chain_do_not_land_but_are_never_silent() {
    for (param_name, static_value, to, expect_code, expect_chain_dsp) in
        [("conv_ir_decay_s", 0.5, 2.0, false, false)]
    {
        let scratch = Scratch::new("device-param-outside");
        let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
        let mut fixture = fixture(bytes.clone(), &Tune::default());
        let lead = id(2);
        with_device_param_lane(
            &mut fixture.project,
            lead,
            param_name,
            static_value,
            &[(0, static_value), (ONE_SECOND_TICKS, to)],
            true,
            330,
        );
        let out = scratch.join("outside.wav");
        let artifact =
            build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
        let data = artifact.response_data();
        let mut without_lane = fixture;
        without_lane
            .project
            .tracks
            .get_mut(&lead)
            .expect("Lead")
            .automation_lanes
            .clear();
        without_lane.project.validate().expect("对照夹具合法");
        let base_out = scratch.join("outside-baseline.wav");
        let base = build_with(
            &without_lane.project,
            &pool(&without_lane),
            &base_out,
            args(&base_out),
        )
        .expect("对照渲染");
        println!(
            "### MCP #293 outside {param_name}: digest={} base={} unsupported={}",
            data["masterDigest"],
            base.response_data()["masterDigest"],
            data["unsupported"]
        );
        assert_eq!(
            data["masterDigest"],
            base.response_data()["masterDigest"],
            "{param_name}: 名单外的名字不许改母带一个字节"
        );
        let lane = &data["automation"]["tracks"][0]["lanes"][0];
        assert_eq!(lane["target"], "DeviceParam", "{param_name}");
        assert_eq!(lane["resolvedParamName"], param_name);
        // `supported` 的口径 = "这条**自动化泳道**有没有落点"（静态消费 ≠ 可自动化）：
        // 名字不可落点 ⇒ false；`unresolved` 是 `null`（名字被静态投影认得），但
        // `automationLanes` 仍登记。
        assert_eq!(
            lane["supported"], false,
            "{param_name}: 自动化不可落点 ⇒ supported=false"
        );
        assert_eq!(lane["applied"], false, "{param_name} 不许被报成应用");
        if expect_code {
            assert_eq!(lane["unresolved"], "paramNotSupported", "{param_name}");
        } else {
            assert_eq!(
                lane["unresolved"],
                Value::Null,
                "{param_name}: 名字在静态投影里是认得的（被卷积消费），只是不可自动化"
            );
        }
        let unsupported = data["unsupported"].as_array().expect("unsupported");
        assert!(
            unsupported.iter().any(|value| value == "automationLanes"),
            "{param_name}: 不可落点的泳道必须登记 automationLanes: {data}"
        );
        assert_eq!(
            unsupported.iter().any(|value| value == "deviceChainDsp"),
            expect_chain_dsp,
            "{param_name}: deviceChainDsp 的登记口径（见本判据的表）: {data}"
        );
        // 名单是**唯一来源**：长度直接读名册常量（现 110 个拼写），且这个 IR 形状名字不在里面。
        // ⛔ 不许在这里手抄数字：名册增减拼写时字面量必然过期 —— C-1 加 5 个
        // clipper 拼写（105 → 110）后，旧字面量 105 只在真跑到本二进制的
        // mac/win 腿上红，Linux workspace 腿因 fail-fast 停在更早的判据上、
        // 本二进制根本没跑到，红长期无人看见。
        let listed = data["automation"]["appliedDeviceParamNames"]
            .as_array()
            .expect("appliedDeviceParamNames");
        assert_eq!(
            listed.len(),
            yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES.len(),
            "{data}"
        );
        assert!(
            !listed.iter().any(|value| value == param_name),
            "{param_name} 不在落点名单里"
        );
        for name in ["output_gain_db", "cutoff_hz", "eq_mid_q", "reverb_wet"] {
            assert!(
                listed.iter().any(|value| value == name),
                "{name} 必须在名单里: {data}"
            );
        }
    }
}

/// ⭐ `#293` 判据 1/2/4：只写 `reverb_wet: 0` 的源设备 + 非恒等 `reverb_wet` 泳道
/// ⇒ MCP 报 `supported:true` / `applied:true`，母带真的变，且**不再**登记
/// `automationLanes`（该名字现在有落点了）。
#[test]
fn an_automated_reverb_wet_lane_really_lands_and_is_not_silent() {
    let scratch = Scratch::new("device-param-reverb");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let mut fixture = fixture(bytes.clone(), &Tune::default());
    let lead = id(2);
    with_device_param_lane(
        &mut fixture.project,
        lead,
        "reverb_wet",
        0.0,
        &[(0, 0.0), (ONE_SECOND_TICKS, 1.0)],
        true,
        340,
    );
    let out = scratch.join("reverb.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();

    let mut without_lane = fixture;
    without_lane
        .project
        .tracks
        .get_mut(&lead)
        .expect("Lead")
        .automation_lanes
        .clear();
    without_lane.project.validate().expect("对照夹具合法");
    let base_out = scratch.join("reverb-baseline.wav");
    let base = build_with(
        &without_lane.project,
        &pool(&without_lane),
        &base_out,
        args(&base_out),
    )
    .expect("对照渲染");
    println!(
        "### MCP #293 reverb_wet: digest={} base={} unsupported={} lane={}",
        data["masterDigest"],
        base.response_data()["masterDigest"],
        data["unsupported"],
        data["automation"]["tracks"][0]["lanes"][0]
    );
    assert_ne!(
        data["masterDigest"],
        base.response_data()["masterDigest"],
        "混响自动化必须真的改母带（静默无效会得到相同摘要）"
    );
    let lane = &data["automation"]["tracks"][0]["lanes"][0];
    assert_eq!(lane["target"], "DeviceParam");
    assert_eq!(lane["resolvedParamName"], "reverb_wet");
    assert_eq!(lane["supported"], true, "{data}");
    assert_eq!(lane["applied"], true, "{data}");
    assert_eq!(lane["unresolved"], Value::Null, "{data}");
    let unsupported = data["unsupported"].as_array().expect("unsupported");
    assert!(
        !unsupported.iter().any(|value| value == "automationLanes"),
        "混响泳道已有落点 ⇒ 不许再登记 automationLanes: {data}"
    );
    let listed = data["automation"]["appliedDeviceParamNames"]
        .as_array()
        .expect("appliedDeviceParamNames");
    assert_eq!(
        listed.len(),
        yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES.len(),
        "{data}"
    );
    assert!(
        listed.iter().any(|value| value == "reverb_wet"),
        "reverb_wet 必须在名单里: {data}"
    );
}

/// ⭐ `#304` 判据 2/3：`threshold_db` 泳道在 MCP 导出里**真的落点**（`supported` /
/// `applied` 都是 true、母带与文件字节都变）；"处处等于静态值"的泳道**逐字节等于**
/// 无泳道。
///
/// GR 读数在渲染层：`crates/yeban-render/tests/insert_chain.rs::an_automated_compressor_threshold_changes_the_compression_amount_and_the_master`
/// （MCP 响应没有 GR 字段；这里给的是母带/文件摘要）。
#[test]
fn an_automated_compressor_threshold_really_lands_and_flat_is_byte_identical() {
    let scratch = Scratch::new("compressor-threshold");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let lead = id(2);

    let mut base_fixture = fixture(bytes.clone(), &Tune::default());
    // 正对照必须保留**同一台**静态压缩器（否则比的是"有设备 vs 没设备"）。
    with_device_param_lane(
        &mut base_fixture.project,
        lead,
        "threshold_db",
        -30.0,
        &[],
        false,
        0,
    );
    base_fixture
        .project
        .tracks
        .get_mut(&lead)
        .expect("Lead")
        .automation_lanes
        .clear();
    base_fixture.project.validate().expect("对照夹具合法");
    let base_out = scratch.join("compressor-base.wav");
    let base = build_with(
        &base_fixture.project,
        &pool(&base_fixture),
        &base_out,
        args(&base_out),
    )
    .expect("对照渲染");

    let mut ramp_fixture = fixture(bytes.clone(), &Tune::default());
    with_device_param_lane(
        &mut ramp_fixture.project,
        lead,
        "threshold_db",
        -30.0,
        &[(0, -30.0), (ONE_SECOND_TICKS, -12.0)],
        true,
        340,
    );
    let out = scratch.join("compressor-ramp.wav");
    let artifact = build_with(
        &ramp_fixture.project,
        &pool(&ramp_fixture),
        &out,
        args(&out),
    )
    .expect("渲染");
    let data = artifact.response_data();
    println!(
        "### MCP #304 threshold: digest={} base={} sha={} baseSha={} lane={}",
        data["masterDigest"],
        base.response_data()["masterDigest"],
        data["sha256"],
        base.response_data()["sha256"],
        data["automation"]["tracks"][0]["lanes"][0]
    );
    assert_ne!(
        data["masterDigest"],
        base.response_data()["masterDigest"],
        "压缩阈值自动化必须真的改母带（静默无效会得到相同摘要）"
    );
    assert_ne!(
        data["sha256"],
        base.response_data()["sha256"],
        "压缩阈值自动化必须改文件字节"
    );
    let lane = &data["automation"]["tracks"][0]["lanes"][0];
    assert_eq!(lane["target"], "DeviceParam");
    assert_eq!(lane["resolvedParamName"], "threshold_db");
    assert_eq!(lane["supported"], true, "{data}");
    assert_eq!(lane["applied"], true, "{data}");
    assert_eq!(lane["unresolved"], Value::Null, "{data}");
    let unsupported = data["unsupported"].as_array().expect("unsupported");
    assert!(
        !unsupported.iter().any(|value| value == "automationLanes"),
        "压缩阈值已有落点 ⇒ 不许再登记 automationLanes: {data}"
    );
    let listed = data["automation"]["appliedDeviceParamNames"]
        .as_array()
        .expect("appliedDeviceParamNames");
    assert_eq!(
        listed.len(),
        yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES.len(),
        "{data}"
    );
    assert!(
        listed.iter().any(|value| value == "threshold_db"),
        "threshold_db 必须在名单里: {data}"
    );

    // ---- 正对照：泳道处处等于静态值 ⇒ 逐字节等于无泳道 ----
    let mut flat_fixture = fixture(bytes, &Tune::default());
    with_device_param_lane(
        &mut flat_fixture.project,
        lead,
        "threshold_db",
        -30.0,
        &[(0, -30.0), (960, -30.0), (ONE_SECOND_TICKS, -30.0)],
        true,
        380,
    );
    let flat_out = scratch.join("compressor-flat.wav");
    let flat = build_with(
        &flat_fixture.project,
        &pool(&flat_fixture),
        &flat_out,
        args(&flat_out),
    )
    .expect("平泳道渲染");
    let flat_data = flat.response_data();
    println!(
        "### MCP #304 threshold flat: digest={} base={} sha={} baseSha={}",
        flat_data["masterDigest"],
        base.response_data()["masterDigest"],
        flat_data["sha256"],
        base.response_data()["sha256"]
    );
    assert_eq!(
        flat_data["masterDigest"],
        base.response_data()["masterDigest"],
        "处处等于静态值 ⇒ 母带必须逐字节等于无泳道"
    );
    assert_eq!(
        flat_data["sha256"],
        base.response_data()["sha256"],
        "处处等于静态值 ⇒ 文件字节也必须等于无泳道"
    );
}

/// 给一条轨追加一台"显式关闭 + 阈值"的压缩器，返回它的槽位。
fn add_disabled_compressor(project: &mut YebanProjectV1, track_id: EntityId) -> usize {
    let track = project.tracks.get_mut(&track_id).expect("目标音轨必须存在");
    let slot = track.devices.len();
    track.devices.push(DeviceDefinition {
        id: id(102),
        name: "compressor".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "compressor_enabled".to_owned(),
                value: 0.0,
                unit: None,
            },
            ParameterValue {
                name: "threshold_db".to_owned(),
                value: -20.0,
                unit: None,
            },
        ],
        latency_samples: 0,
        plugin: None,
    });
    slot
}

/// 给 `(slot, param)` 挂一条 `DeviceParam` 泳道。
fn with_device_lane(
    project: &mut YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
    points: &[(u64, f32)],
    first_point_seed: u32,
) {
    let track = project.tracks.get_mut(&track_id).expect("目标音轨必须存在");
    let target = AutomationTarget::DeviceParam {
        track_id,
        slot_index,
        param_index,
    };
    let mut map = BTreeMap::new();
    for (index, (tick, value)) in points.iter().enumerate() {
        let point = AutomationPoint {
            id: id(first_point_seed + index as u32),
            tick: *tick,
            value: *value,
            curve: CurveType::Linear,
        };
        map.insert(point.id, point);
    }
    track.automation_lanes.insert(
        target,
        AutomationLane {
            target,
            points: map,
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        },
    );
    project.validate().expect("带设备参数泳道的夹具必须合法");
}

/// ⭐ `#304` 边界判据（用户裁决）：显式 `compressor_enabled: 0` ＋ 只自动化
/// `threshold_db` ⇒ MCP 如实报 `supported:true` / `applied:true`（参数有落点），
/// 但压缩级静态旁通 ⇒ 母带与文件字节**逐字节等于无泳道**。
///
/// "GR == 0"的器件级读数在
/// `crates/yeban-render/tests/insert_chain.rs::an_explicitly_disabled_compressor_is_applied_but_has_zero_gr`
/// （MCP 响应没有 GR 字段）。两条判据合起来把"报 applied 而听不出"变成**读数**。
#[test]
fn an_explicitly_disabled_compressor_is_reported_applied_but_the_master_is_unchanged() {
    let scratch = Scratch::new("compressor-disabled");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let lead = id(2);

    let mut base_fixture = fixture(bytes.clone(), &Tune::default());
    add_disabled_compressor(&mut base_fixture.project, lead);
    base_fixture.project.validate().expect("对照夹具合法");
    let base_out = scratch.join("disabled-base.wav");
    let base = build_with(
        &base_fixture.project,
        &pool(&base_fixture),
        &base_out,
        args(&base_out),
    )
    .expect("对照渲染");

    let mut fixture = fixture(bytes, &Tune::default());
    let slot = add_disabled_compressor(&mut fixture.project, lead);
    with_device_lane(
        &mut fixture.project,
        lead,
        slot,
        1,
        &[(0, -20.0), (ONE_SECOND_TICKS, -40.0)],
        420,
    );
    let out = scratch.join("disabled-ramp.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    println!(
        "### MCP #304 disabled compressor: digest={} base={} sha={} baseSha={} lane={}",
        data["masterDigest"],
        base.response_data()["masterDigest"],
        data["sha256"],
        base.response_data()["sha256"],
        data["automation"]["tracks"][0]["lanes"][0]
    );
    assert_eq!(
        data["masterDigest"],
        base.response_data()["masterDigest"],
        "静态旁通的压缩级 ⇒ 阈值泳道听不出（母带逐字节相同）"
    );
    assert_eq!(
        data["sha256"],
        base.response_data()["sha256"],
        "静态旁通的压缩级 ⇒ 文件字节也相同"
    );
    let lane = &data["automation"]["tracks"][0]["lanes"][0];
    assert_eq!(lane["resolvedParamName"], "threshold_db");
    assert_eq!(
        lane["supported"], true,
        "参数有落点 ⇒ supported 必须如实为 true（听不出由 GR==0 判据给出）: {data}"
    );
    assert_eq!(lane["applied"], true, "{data}");
    assert_eq!(lane["unresolved"], Value::Null, "{data}");
}

// ===========================================================================
// ⭐ 任务单 `#306`：压缩 8 字段里除 `threshold_db` 外的 **7 个**，在 **MCP 路径**
// （`yeban_render_master` 的 `Domain::render::build`）上各自一条音频判据。
//
// `#305` 用同一张表覆盖了 app 导出（`crates/yeban-app/tests/compressor_export.rs`），
// 但 MCP 逐字段仍是空白 —— 这是 `#305` 自报的弱点②。本片照搬它的三条判据形状：
// ① 7 字段 × 静态基线 vs 另一个静态值（`masterDigest` ＋ `sha256` ＋ 窗口 RMS 都动）；
// ② 7 字段 ×（flat lane ＋ `readEnabled:false`）⇒ `masterDigest` 与 `sha256`
//    **逐字节等于无泳道**；
// ③ 机械锚：这 7 个 case 就是 `StripField` 的 8 个变体减 `ThresholdDb`。
//
// ## 与 app 侧的三处**结构差异**（⛔ 不是判据差异）
//
// 1. app 有 f32 母带样本（`RenderProjectOutput::samples`）⇒ 窗口 RMS 直接读浮点；
//    MCP 的 `RenderArtifact` 只有 24-bit 产物字节 ⇒ 先用独立的 `decode_i24` 解码
//    （`payload_samples`，本文件既有），再读窗口。量化噪声 ≈ 1 LSB ≈ 1.2e-7，
//    对 0.05…0.5 的 DC 素材是 1e-6 量级 ⇒ **方向与 0.001 dB 的读数不受影响**。
// 2. app 的 `sha` 靠真落盘 `--export-wav` 后读文件；MCP 的 `sha256` 是
//    `render::build` 内存产物字节的哈希（`dryRun` 语义，不落盘）——
//    两者都是**整份 RIFF 字节**的 SHA-256，口径相同。
// 3. 夹具的素材相位/工程种子不同（MCP 是 L=R=+v，app 是 L=+v/R=−v）⇒
//    **绝对 `masterDigest` / `sha256` 不可比**；检波器读 `max(l², r²)`、窗口读两声道
//    平方和 ⇒ **窗口 dB 与方向可比**。方向表就是 `#305` 的 app 表。
//
// ## ⚠ 四条「受素材约束」的显式登记（⛔ 不是「字段测不了」）
//
// **0 个字段测不了、0 个 `#[ignore]`**：7/7 都有可观测素材。四条约束原样继承：
// 1. `detector_s` 只在**阶跃**上可观测（稳态对称平均与 τ 无关）；
// 2. `release_s` 在**常量**素材上不可观测（target == gain，不走 release 分支），
//    且**下阶跃到 0** 时输出恒为 0 ⇒ 素材必须是 `0.5 → 0.05`；
// 3. `knee_db` 在高于 `threshold + knee/2` 时不可观测（膝上公式不含 W）⇒ 必须近阈值
//    （threshold = −6 dB，电平 ≈ −6.02 dBFS）；
// 4. `compressor_enabled` 是开关 ⇒ 只做**开/关之差**，⛔ 三点单调。
//
// ⚠ **`#306` 的一条登记已被 `#307` 实测更正**（原文：「`compressor_enabled` 的 **0→1
// 泳道**被**静态** `compressor_enabled` 的编译期判据 `compressing_nodes` 挡住」）：
// 该判据只 gate **pre-pan tap 的先后**（`crates/yeban-render/src/inserts.rs:72-73`；
// `automation.rs:1030-1031` 明写「`compressor_enabled` 自己的泳道可以把这一级打开」）⇒
// `pan = 0` 时对音频**恒等**，0→1 的泳道**有落点**（`#307` 判据实测：`masterDigest` 变、
// 泳道 JSON `applied:true`）。`#304` 的边界（`pan != 0` 时检波参考点按静态位判）仍在、
// `#307` 不扩。上面的**方向**判据仍用**静态 0 vs 1**：那是「字段值能改音频」，
// 与「泳道落点」是两件事（后者见本文件 `#307` 的两条判据）。
// ===========================================================================

/// 阶跃发生的位置（0.2 s @ 48 kHz；与 `#305` 同一位置）。
const COMP_STEP_AT: usize = 9_600;

/// 交错立体声阶跃素材：`at` 前 `before`、之后 `after`（L=R）。
///
/// ⚠ `after` 必须非零：`release_s` 只在“目标增益回到 1”时被选中，输入 0 时输出恒 0。
fn step_samples(frames: usize, before: f32, after: f32, at: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let value = if index < at { before } else { after };
        out.push(value);
        out.push(value);
    }
    out
}

/// 交错立体声缓冲在 `[start, end)` 帧上的 RMS（两声道合并，与 `#305` 同口径）。
fn mcp_window_rms(samples: &[f32], start: usize, end: usize) -> f64 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for frame in start..end {
        for channel in 0..2 {
            let value = f64::from(samples[frame * 2 + channel]);
            sum += value * value;
            count += 1;
        }
    }
    assert!(count > 0, "窗口必须非空");
    (sum / count as f64).sqrt()
}

/// 一个字段一条用例；`params[0]` **就是**被测字段（泳道也指向 `param_index = 0`）。
struct McpCompCase {
    name: &'static str,
    params: &'static [(&'static str, f32)],
    from: f32,
    mid: f32,
    to: f32,
    samples: fn() -> Vec<f32>,
    /// 读数窗口（帧，48 kHz）。
    window: (usize, usize),
    /// 字段值从 `from` 增到 `to` 时，窗口 RMS 是否上升（＝ `#305` app 表的方向）。
    rising: bool,
}

/// 1 s 常量素材（L=R）。
fn steady_comp(level: f32) -> Vec<f32> {
    constant(48_000, level)
}

/// ⭐ 7 个字段 / 7 条判据 —— **逐字照搬** `#305` 的 `COMP_CASES`
/// （`crates/yeban-app/tests/compressor_export.rs:662-785`），只把素材换成 MCP 的
/// 「解码后的 24-bit 样本」这一层。
const MCP_COMP_CASES: &[McpCompCase] = &[
    McpCompCase {
        name: "compressor_enabled",
        params: &[("compressor_enabled", 0.0), ("threshold_db", -12.0)],
        from: 0.0,
        mid: 1.0,
        to: 1.0, // 开关：第三个点与第二个点同值（⛔ 不做三点单调）
        samples: || steady_comp(0.5),
        window: (4_800, 43_200),
        rising: false,
    },
    McpCompCase {
        name: "ratio",
        params: &[
            ("ratio", 2.0),
            ("threshold_db", -24.0),
            ("knee_db", 0.0),
            ("detector_s", 0.000_5),
            ("attack_s", 0.000_1),
            ("release_s", 0.05),
            ("makeup_db", 0.0),
        ],
        from: 2.0,
        mid: 4.0,
        to: 8.0,
        samples: || steady_comp(0.5),
        window: (4_800, 43_200),
        rising: false,
    },
    McpCompCase {
        name: "knee_db",
        params: &[
            ("knee_db", 0.0),
            ("threshold_db", -6.0),
            ("ratio", 4.0),
            ("detector_s", 0.000_5),
            ("attack_s", 0.000_1),
            ("release_s", 0.05),
            ("makeup_db", 0.0),
        ],
        from: 0.0,
        mid: 12.0,
        to: 24.0,
        samples: || steady_comp(0.5),
        window: (4_800, 43_200),
        rising: false,
    },
    McpCompCase {
        name: "detector_s",
        params: &[
            ("detector_s", 0.000_5),
            ("threshold_db", -24.0),
            ("ratio", 4.0),
            ("knee_db", 0.0),
            ("attack_s", 0.000_1),
            ("release_s", 0.05),
            ("makeup_db", 0.0),
        ],
        from: 0.000_5,
        mid: 0.005,
        to: 0.05,
        samples: || step_samples(48_000, 0.0, 0.5, COMP_STEP_AT),
        window: (COMP_STEP_AT, COMP_STEP_AT + 96), // 2 ms
        rising: true,
    },
    McpCompCase {
        name: "attack_s",
        params: &[
            ("attack_s", 0.000_1),
            ("threshold_db", -24.0),
            ("ratio", 4.0),
            ("knee_db", 0.0),
            ("detector_s", 0.000_5),
            ("release_s", 0.05),
            ("makeup_db", 0.0),
        ],
        from: 0.000_1,
        mid: 0.01,
        to: 0.1,
        samples: || step_samples(48_000, 0.0, 0.5, COMP_STEP_AT),
        window: (COMP_STEP_AT, COMP_STEP_AT + 960), // 20 ms
        rising: true,
    },
    McpCompCase {
        name: "release_s",
        params: &[
            ("release_s", 0.05),
            ("threshold_db", -24.0),
            ("ratio", 4.0),
            ("knee_db", 0.0),
            ("detector_s", 0.000_5),
            ("attack_s", 0.000_1),
            ("makeup_db", 0.0),
        ],
        from: 0.05,
        mid: 0.2,
        to: 1.0,
        // ⛔ 不是 0：输出 = 0 × gain 恒为 0，release 读不出。
        samples: || step_samples(48_000, 0.5, 0.05, COMP_STEP_AT),
        window: (COMP_STEP_AT, COMP_STEP_AT + 960), // 20 ms
        rising: false,
    },
    McpCompCase {
        name: "makeup_db",
        params: &[
            ("makeup_db", 0.0),
            ("threshold_db", -6.0),
            ("ratio", 4.0),
            ("knee_db", 0.0),
            ("detector_s", 0.000_5),
            ("attack_s", 0.000_1),
            ("release_s", 0.05),
        ],
        from: 0.0,
        mid: 6.0,
        to: 12.0,
        // 电平 −26.02 dBFS 在阈值 −6 以下 ⇒ 压缩增益恒 0，读数只随 makeup 走。
        samples: || steady_comp(0.05),
        window: (4_800, 43_200),
        rising: true,
    },
];

/// 把 case 的 `params[0]` 换成 `value`（其余固定参数一字不改）。
fn comp_params_with(case: &McpCompCase, value: f32) -> Vec<(&'static str, f32)> {
    let mut params = case.params.to_vec();
    params[0].1 = value;
    params
}

/// 一条 `DeviceParam` 泳道的形状：点列 + `read_enabled` + 首点 id 种子。
struct StripLaneSpec<'a> {
    points: &'a [(u64, f32)],
    read_enabled: bool,
    first_point_seed: u32,
}

/// 在夹具的音轨上放一台通道条（`params` 原样写入），可选挂一条
/// `DeviceParam { slot: 0, param: 0 }` 泳道。
///
/// ⚠ 现有 `with_device_param_lane` 只会建**单参数**设备；压缩用例需要「一台设备带全
/// 7 个固定参数 + 泳道指向 `params[0]`」⇒ 本 helper 是那条路的推广，⛔ 不是第二份
/// 工程构造函数（仍用 `fixture` / `pool` / `build_with`）。
fn with_strip(
    mut fixture: Fixture,
    params: &[(&str, f32)],
    lane: Option<StripLaneSpec<'_>>,
) -> Fixture {
    let track_id = id(2);
    let track = fixture
        .project
        .tracks
        .get_mut(&track_id)
        .expect("Lead 音轨必须存在");
    track.devices.push(DeviceDefinition {
        id: id(101),
        name: "strip".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    });
    if let Some(lane) = lane {
        let points = lane.points;
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index: 0,
            param_index: 0,
        };
        let mut map = BTreeMap::new();
        for (index, (tick, value)) in points.iter().enumerate() {
            let point = AutomationPoint {
                id: id(lane.first_point_seed + index as u32),
                tick: *tick,
                value: *value,
                curve: CurveType::Linear,
            };
            map.insert(point.id, point);
        }
        track.automation_lanes.insert(
            target,
            AutomationLane {
                target,
                points: map,
                read_enabled: lane.read_enabled,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
    }
    fixture
        .project
        .validate()
        .expect("带通道条的 MCP 夹具必须合法");
    fixture
}

/// 走 MCP 领域渲染本体（`render::build`），返回产物（不落盘）。
fn render_mcp(fixture: &Fixture, scratch: &Scratch, tag: &str) -> RenderArtifact {
    let out = scratch.join(&format!("{tag}.wav"));
    build_with(&fixture.project, &pool(fixture), &out, args(&out))
        .unwrap_or_else(|error| panic!("{tag}: MCP 渲染必须成功: {error:?}"))
}

/// ⭐ `#306` 判据 1：7 个字段各一条 **MCP** 端到端音频判据。
///
/// 每条断言与 `#305` 同形：24-bit 文件 `sha256` **与**浮点 `masterDigest` 都变；
/// 窗口 RMS（相对干声的 dB）按 app 表的方向严格单调（开关只有两档）。
#[test]
fn each_compressor_field_moves_the_mcp_master_in_the_same_direction_as_the_app_export() {
    let scratch = Scratch::new("compressor-fields");
    for case in MCP_COMP_CASES {
        let samples = (case.samples)();
        let bytes = wav_f32(2, 48_000, &samples);
        let (start, end) = case.window;

        // 干声：同一段素材、根本没有设备。窗口 dB 的分母。
        let dry_fixture = fixture(bytes.clone(), &Tune::default());
        let dry = render_mcp(&dry_fixture, &scratch, &format!("{}-dry", case.name));
        let dry_read = mcp_window_rms(&payload_samples(&dry), start, end);
        assert!(dry_read > 0.0, "{}: 干声窗口必须非零", case.name);

        let base_fixture = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, case.from),
            None,
        );
        let base = render_mcp(&base_fixture, &scratch, &format!("{}-base", case.name));
        let base_read = mcp_window_rms(&payload_samples(&base), start, end);
        let base_gain = 20.0 * (base_read / dry_read).log10();
        println!(
            "### MCP #306 {} base: value={} sha={} digest={} rms={:.9e} gain={base_gain:+.3} dB",
            case.name, case.from, base.sha256, base.master_digest, base_read
        );

        // 开关只取一个非从值（mid == to）；其余字段取 mid、to 两个点。
        let variants: Vec<f32> = if (case.mid - case.to).abs() < f32::EPSILON {
            vec![case.mid]
        } else {
            vec![case.mid, case.to]
        };
        let mut previous = base_read;
        for value in variants {
            let variant_fixture = with_strip(
                fixture(bytes.clone(), &Tune::default()),
                &comp_params_with(case, value),
                None,
            );
            let variant = render_mcp(
                &variant_fixture,
                &scratch,
                &format!("{}-{value}", case.name),
            );
            let read = mcp_window_rms(&payload_samples(&variant), start, end);
            let gain = 20.0 * (read / dry_read).log10();
            println!(
                "### MCP #306 {} variant: value={} sha={} digest={} rms={:.9e} gain={gain:+.3} dB",
                case.name, value, variant.sha256, variant.master_digest, read
            );
            assert_ne!(
                variant.master_digest, base.master_digest,
                "{}={value}: MCP 浮点母带必须真的不同（否则字段没有落地）",
                case.name
            );
            assert_ne!(
                variant.sha256, base.sha256,
                "{}={value}: MCP 24-bit 文件字节必须真的不同（⛔ 只改了一个读数）",
                case.name
            );
            if case.rising {
                assert!(
                    read > previous,
                    "{}={value}: MCP 窗口 RMS 必须严格上升（上一个 {previous:.9e}，本个 {read:.9e}）",
                    case.name
                );
            } else {
                assert!(
                    read < previous,
                    "{}={value}: MCP 窗口 RMS 必须严格下降（上一个 {previous:.9e}，本个 {read:.9e}）",
                    case.name
                );
            }
            // `makeup_db` 是唯一可以手算到 0.001 dB 的字段（阈下 ⇒ GR 恒 0）。
            if case.name == "makeup_db" {
                assert!(
                    (gain - f64::from(value)).abs() < 0.01,
                    "makeup_db={value}: 窗口增益必须精确等于写入值，实得 {gain:+.6} dB"
                );
            }
            previous = read;
        }
    }
}

/// ⭐ `#306` 判据 2：**恒等正对照** —— 7 个字段各一条“泳道处处等于静态值”
/// ⇒ MCP 的 `masterDigest` **与** `sha256` 逐字节等于无泳道；再加一条
/// `readEnabled:false` 的**非恒等**泳道 ⇒ 同样逐字节等于无泳道。
#[test]
fn a_flat_lane_for_every_compressor_field_is_byte_identical_in_the_mcp_master() {
    let scratch = Scratch::new("compressor-flat");
    for case in MCP_COMP_CASES {
        let bytes = wav_f32(2, 48_000, &(case.samples)());

        // 开关的恒等对照取“开”（静态 1）；其余字段取静态 `from`。
        let flat_value = if case.name == "compressor_enabled" {
            1.0
        } else {
            case.from
        };
        let static_flat = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, flat_value),
            None,
        );
        let static_flat_out = render_mcp(
            &static_flat,
            &scratch,
            &format!("{}-static-flat", case.name),
        );
        let flat = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, flat_value),
            Some(StripLaneSpec {
                points: &[
                    (0, flat_value),
                    (960, flat_value),
                    (ONE_SECOND_TICKS, flat_value),
                ],
                read_enabled: true,
                first_point_seed: 900,
            }),
        );
        let flat_out = render_mcp(&flat, &scratch, &format!("{}-flat-lane", case.name));
        println!(
            "### MCP #306 {} flat: value={flat_value} static_sha={} lane_sha={} \
             static_digest={} lane_digest={}",
            case.name,
            static_flat_out.sha256,
            flat_out.sha256,
            static_flat_out.master_digest,
            flat_out.master_digest
        );
        assert_eq!(
            flat_out.master_digest, static_flat_out.master_digest,
            "{}: 恒等泳道必须逐字节等于无泳道（MCP 浮点母带）",
            case.name
        );
        assert_eq!(
            flat_out.sha256, static_flat_out.sha256,
            "{}: 恒等泳道必须逐字节等于无泳道（MCP 文件 sha256）",
            case.name
        );

        // `readEnabled:false`：非恒等泳道（from → to）也必须被整段忽略。
        let static_from = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, case.from),
            None,
        );
        let static_from_out = render_mcp(
            &static_from,
            &scratch,
            &format!("{}-static-from", case.name),
        );
        let disabled = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, case.from),
            Some(StripLaneSpec {
                points: &[(0, case.from), (960, case.to), (ONE_SECOND_TICKS, case.to)],
                read_enabled: false,
                first_point_seed: 920,
            }),
        );
        let disabled_out = render_mcp(&disabled, &scratch, &format!("{}-disabled-lane", case.name));
        println!(
            "### MCP #306 {} readDisabled: static_sha={} lane_sha={} static_digest={} \
             lane_digest={}",
            case.name,
            static_from_out.sha256,
            disabled_out.sha256,
            static_from_out.master_digest,
            disabled_out.master_digest
        );
        assert_eq!(
            disabled_out.master_digest, static_from_out.master_digest,
            "{}: readEnabled:false 必须逐字节等于无泳道（MCP 浮点母带）",
            case.name
        );
        assert_eq!(
            disabled_out.sha256, static_from_out.sha256,
            "{}: readEnabled:false 必须逐字节等于无泳道（MCP 文件 sha256）",
            case.name
        );
    }
}

/// ⭐ `#306` 判据 3：这 7 个 case 就是“压缩 8 字段减去 `threshold_db`”。
///
/// 与 `#305` 同一条机械锚：名字从 [`StripField`] 的 8 个**变体**现读
/// `canonical_name()`，再与 `MCP_COMP_CASES` 互钉。⛔ 不手抄第二张拼写表；
/// 另加一条：每个 case 的 `params[0].0` 必须**逐字等于** `case.name`
/// （否则“基线 vs 变体”改的就不是被测字段）。
#[test]
fn the_seven_mcp_cases_are_the_compressor_fields_minus_threshold() {
    use std::collections::BTreeSet;

    use yeban_render::inserts::StripField;

    const EIGHT: [StripField; 8] = [
        StripField::CompressorEnabled,
        StripField::ThresholdDb,
        StripField::Ratio,
        StripField::KneeDb,
        StripField::DetectorS,
        StripField::AttackS,
        StripField::ReleaseS,
        StripField::MakeupDb,
    ];
    let covered: BTreeSet<&str> = MCP_COMP_CASES.iter().map(|case| case.name).collect();
    let mut expected = BTreeSet::new();
    for field in EIGHT {
        if field != StripField::ThresholdDb {
            expected.insert(field.canonical_name());
        }
    }
    println!("### MCP #306 covered={covered:?}");
    println!("### MCP #306 expected={expected:?}");
    assert_eq!(EIGHT.len(), 8, "压缩字段是 8 个");
    assert_eq!(
        StripField::ALL.len(),
        35,
        "通道条共 35 个字段（17 增益/EQ/滤波 ＋ 8 压缩 ＋ 1 低切 ＋ 5 动态 EQ ＋ 1 宽度 ＋ 1 mono-maker ＋ 2 ms_mid）"
    );
    assert_eq!(MCP_COMP_CASES.len(), 7, "除 threshold_db 外是 7 个");
    assert_eq!(covered, expected, "MCP_COMP_CASES 必须逐字覆盖这 7 个字段");
    assert!(
        !covered.contains("threshold_db"),
        "threshold_db 已由 #304 覆盖"
    );
    for case in MCP_COMP_CASES {
        assert_eq!(
            case.params[0].0, case.name,
            "每个 case 的 params[0] 必须是被测字段本身"
        );
    }
    for name in &covered {
        assert!(
            StripField::from_name(name).is_some(),
            "{name} 必须是名字表认下的规范名"
        );
    }
}

// ===========================================================================
// ⭐ 任务单 `#307`：7 个压缩字段的**非恒等泳道落点**判据（MCP 路径）。
//
// `#306` 只证了「字段的静态值能改 MCP 母带」；泳道落点只证过 `threshold_db`
// （`#304`）。本片照 `#304` 的形状给这 7 个字段各一条，与 app 侧 `#307` 同一口径：
// ① **落点**：泳道 `from → to` ⇒ `masterDigest` 与 `sha256` 都变，窗口读数严格落在
//    静态 `from` 与静态 `to` 之间，且 MCP 泳道 JSON 如实报
//    `resolvedParamName/supported/applied/unresolved`；
// ② **端点**：泳道恒等于端点值 ⇒ 逐字节等于**同值静态**（`from` 与 `to` 各一次）。
//
// ⚠ `compressor_enabled` 用 **hold** 曲线：开关语义是 `> 0` 即开 ⇒ 均匀斜坡下第一个块
// 就开了 ⇒ 泳道读数与 `to` 端点只差 `1.3e-7`（实测 `2.983693409e-1` vs
// `2.983693015e-1`）；hold 0.5 s 才有可观余量（实测 `4.151938749e-1` = −7.635 dB）。
// ===========================================================================

/// 泳道点列：`(0, from) → (0.5 s, mid) → (1 s, to)`；`compressor_enabled` 用 hold
/// （前 0.5 s 保持 `from`，之后才升到 `to`）。
fn mcp_lane_curve(case: &McpCompCase) -> Vec<(u64, f32)> {
    if case.name == "compressor_enabled" {
        vec![
            (0, case.from),
            (960, case.from),
            (ONE_SECOND_TICKS, case.to),
        ]
    } else {
        vec![(0, case.from), (960, case.mid), (ONE_SECOND_TICKS, case.to)]
    }
}

/// ⭐ `#307` 判据 1（MCP）：7 个字段各一条非恒等泳道落点判据。
#[test]
fn each_compressor_lane_lands_strictly_between_its_static_endpoints_in_the_mcp_master() {
    let scratch = Scratch::new("compressor-lane-landing");
    for case in MCP_COMP_CASES {
        let bytes = wav_f32(2, 48_000, &(case.samples)());
        let (start, end) = case.window;

        let dry = render_mcp(
            &fixture(bytes.clone(), &Tune::default()),
            &scratch,
            &format!("{}-dry", case.name),
        );
        let dry_read = mcp_window_rms(&payload_samples(&dry), start, end);
        assert!(dry_read > 0.0, "{}: 干声窗口必须非零", case.name);
        let db = |rms: f64| 20.0 * (rms / dry_read).log10();

        let from_fixture = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, case.from),
            None,
        );
        let from_out = render_mcp(&from_fixture, &scratch, &format!("{}-from", case.name));
        let from_read = mcp_window_rms(&payload_samples(&from_out), start, end);

        let to_fixture = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, case.to),
            None,
        );
        let to_out = render_mcp(&to_fixture, &scratch, &format!("{}-to", case.name));
        let to_read = mcp_window_rms(&payload_samples(&to_out), start, end);

        let lane_fixture = with_strip(
            fixture(bytes.clone(), &Tune::default()),
            &comp_params_with(case, case.from),
            Some(StripLaneSpec {
                points: &mcp_lane_curve(case),
                read_enabled: true,
                first_point_seed: 940,
            }),
        );
        let lane_out = render_mcp(&lane_fixture, &scratch, &format!("{}-lane", case.name));
        let lane_data = lane_out.response_data();
        let lane = &lane_data["automation"]["tracks"][0]["lanes"][0];
        let lane_read = mcp_window_rms(&payload_samples(&lane_out), start, end);

        println!(
            "### #307 MCP {} 泳道 from/mid/to={}/{}/{} | 读数 from={from_read:.9e}({:+.3}dB) \
             lane={lane_read:.9e}({:+.3}dB) to={to_read:.9e}({:+.3}dB) | \
             sha from={} lane={} to={} | digest from={} lane={} to={} | lane={lane}",
            case.name,
            case.from,
            case.mid,
            case.to,
            db(from_read),
            db(lane_read),
            db(to_read),
            from_out.sha256,
            lane_out.sha256,
            to_out.sha256,
            from_out.master_digest,
            lane_out.master_digest,
            to_out.master_digest
        );

        // MCP 的额外一条：泳道必须被**解析**且**应用**（⛔ 报 applied 而静默无效）。
        assert_eq!(
            lane["target"], "DeviceParam",
            "{}: 泳道目标必须是 DeviceParam: {lane_data}",
            case.name
        );
        assert_eq!(lane["resolvedParamName"], case.name, "{lane_data}");
        assert_eq!(lane["supported"], true, "{lane_data}");
        assert_eq!(lane["applied"], true, "{lane_data}");
        assert_eq!(lane["readEnabled"], true, "{lane_data}");
        assert_eq!(lane["unresolved"], Value::Null, "{lane_data}");

        assert_ne!(
            lane_out.master_digest, from_out.master_digest,
            "{}: 泳道必须真的改 MCP 浮点母带（否则字段没有落点）",
            case.name
        );
        assert_ne!(
            lane_out.sha256, from_out.sha256,
            "{}: 泳道必须真的改 MCP 文件字节",
            case.name
        );
        assert_ne!(
            lane_out.master_digest, to_out.master_digest,
            "{}: 泳道不得退化成静态 to",
            case.name
        );
        assert_ne!(
            lane_out.sha256, to_out.sha256,
            "{}: 同上（文件字节）",
            case.name
        );

        let low = from_read.min(to_read);
        let high = from_read.max(to_read);
        assert!(
            lane_read > low && lane_read < high,
            "{}: MCP 泳道读数必须严格落在静态端点之间（from={from_read:.9e} lane={lane_read:.9e} to={to_read:.9e}）",
            case.name
        );
        if case.rising {
            assert!(
                lane_read > from_read && lane_read < to_read,
                "{}: 升方向必须 from < lane < to",
                case.name
            );
        } else {
            assert!(
                lane_read < from_read && lane_read > to_read,
                "{}: 降方向必须 from > lane > to",
                case.name
            );
        }
    }
}

/// ⭐ `#307` 判据 2（MCP）：端点对账 —— 泳道恒等于端点值 ⇒ 逐字节等于同值静态。
///
/// `from` 与 `to` 各一次（`enabled` 的 `to` 是**平泳道@`1`**，⛔ 不是 hold 曲线）。
#[test]
fn each_compressor_lane_endpoint_is_byte_identical_to_the_same_static_value_in_the_mcp_master() {
    let scratch = Scratch::new("compressor-lane-endpoints");
    for case in MCP_COMP_CASES {
        let bytes = wav_f32(2, 48_000, &(case.samples)());
        for (label, value) in [("from", case.from), ("to", case.to)] {
            let static_fixture = with_strip(
                fixture(bytes.clone(), &Tune::default()),
                &comp_params_with(case, value),
                None,
            );
            let static_out = render_mcp(
                &static_fixture,
                &scratch,
                &format!("{}-{label}-static", case.name),
            );
            let flat_points = [(0u64, value), (960, value), (ONE_SECOND_TICKS, value)];
            let flat_fixture = with_strip(
                fixture(bytes.clone(), &Tune::default()),
                &comp_params_with(case, case.from),
                Some(StripLaneSpec {
                    points: &flat_points,
                    read_enabled: true,
                    first_point_seed: 950,
                }),
            );
            let flat_out = render_mcp(
                &flat_fixture,
                &scratch,
                &format!("{}-{label}-flat", case.name),
            );
            println!(
                "### #307 MCP {} 端点 {label}={value}: 平泳道 sha={} digest={} | \
                 静态 sha={} digest={}",
                case.name,
                flat_out.sha256,
                flat_out.master_digest,
                static_out.sha256,
                static_out.master_digest
            );
            assert_eq!(
                flat_out.master_digest, static_out.master_digest,
                "{}: 平泳道@{label} 必须逐字节等于同值静态（MCP 浮点母带）",
                case.name
            );
            assert_eq!(
                flat_out.sha256, static_out.sha256,
                "{}: 平泳道@{label} 必须逐字节等于同值静态（MCP 文件字节）",
                case.name
            );
        }
    }
}

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#308` / `#309`：静态 `compressor_enabled = 0` ＋ 0→1 泳道时，
// **检波点**在声相之前（MCP 路）。
//
// 与 app 侧 `crates/yeban-app/tests/compressor_export.rs` 的判据**同一口径**：
// 检波器是 `max(l², r²)`（`crates/yeban-dsp/src/compressor.rs:735`）⇒
// 插入在声相**之后** ⇒ `GR` 随 pan 变；插入在声相**之前**（pre-pan tap）⇒ `GR` 与 pan 无关。
// ⚠ 任务单 §2.2 的"变⇒前／不变⇒后"是反的；本判据按代码口径（`#303` 判据：不变 ⇒ 声相前）。
//
// ## `#308` 登记的缺陷 / `#309` 的修法
//
// `#308` 实测（修前）：静态关 ⇒ `compressing_nodes()`（`inserts.rs:546-554`）为空 ⇒
// `domain/render.rs` 的 `compressing` 为空 ⇒ 不给源节点挂输出级、`build_source` 的
// `pre_pan = false` ⇒ 声相留在源侧 ⇒ 插入链在声相之后 ⇒ `GR` 随 pan 变
// （`pan=0` `+4.484314`、`pan=±0.5` `+3.968553 dB`，Δ = `+0.515761 dB`）。
// ⭐ `#309` 起 pre-pan 判据 = `compressing_nodes_with_lanes`（`automation.rs`）：
// 静态投影 ∪ **非恒等 `compressor_enabled` 泳道** ⇒ 该轨 `pre_pan = true`
// ⇒ 检波器回到**声相之前**（三档 `GR` 相等，相对差 < 1e-5）。
//
// ## 量法
//
// 干声 = 同 pan、同一台设备、静态关、无泳道（链为空）；湿声 = 同工程 ＋
// `(0,0)(0.5 s,0)(1 s,1)` 泳道。窗口 `0.6–0.9 s`（开关之后的稳态）。
// ⚠ **对 `#307` 的读数口径说明**：`#307` 的窗口 `(4800, 43200)` 混进 0–0.5 s 未压缩段 ⇒
// 读的是**混合平均**（`−7.635 dB`），⛔ 不是稳态 `GR`；它的三档用同一窗口 ⇒ 自洽，不推翻。
// ---------------------------------------------------------------------------

/// `#307` 的 `compressor_enabled` case 的静态参数（`MCP_COMP_CASES[0]`）。
const PRE_PAN_PROBE_PARAMS: &[(&str, f32)] =
    &[("compressor_enabled", 0.0), ("threshold_db", -12.0)];

/// 正对照：静态开（其余同 [`PRE_PAN_PROBE_PARAMS`]）。
const PRE_PAN_STATIC_ON_PARAMS: &[(&str, f32)] =
    &[("compressor_enabled", 1.0), ("threshold_db", -12.0)];

/// 稳态窗口（帧）：0.6–0.9 s @48 kHz。
const PRE_PAN_PROBE_WINDOW: (usize, usize) = (28_800, 43_200);

/// 夹具音轨 `pan` 置成目标值（`fixture` 硬编码 `pan: 0.0`，`render_audio_clips.rs:281`）。
fn probe_fixture(bytes: &[u8], pan: f32) -> Fixture {
    let mut fixture = fixture(bytes.to_vec(), &Tune::default());
    fixture
        .project
        .tracks
        .get_mut(&id(2))
        .expect("Lead 音轨必须存在")
        .pan = pan;
    fixture.project.validate().expect("声相夹具必须合法");
    fixture
}

/// 单声道窗口 RMS（`channel ∈ {0,1}`，MCP 侧 24-bit 解码后的样本）。
fn mcp_window_rms_channel(samples: &[f32], start: usize, end: usize, channel: usize) -> f64 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for frame in start..end {
        let value = f64::from(samples[frame * 2 + channel]);
        sum += value * value;
        count += 1;
    }
    assert!(count > 0, "窗口必须非空");
    (sum / count as f64).sqrt()
}

/// ⭐ `#308`/`#309`（MCP）：静态关 ＋ 0→1 泳道 ⇒ **检波在声相之前**（`GR` 与 pan 无关）。
///
/// `#308` 先把它当**缺陷读数**钉住（`GR` 随 pan 变、Δ = `+0.515761 dB`）；
/// ⭐ `#309` 修了 pre-pan 判据（并集看非恒等 `compressor_enabled` 泳道）后，
/// 本判据改名为 `keeps...before`，断言翻成"三档相等（相对差 < 1e-5）"。
#[test]
fn a_lane_that_switches_a_statically_disabled_compressor_on_keeps_the_mcp_detector_before_the_pan()
{
    let scratch = Scratch::new("compressor-pre-pan-308");
    let bytes = wav_f32(2, 48_000, &constant(48_000, 0.5));
    let (start, end) = PRE_PAN_PROBE_WINDOW;
    let lane_on = [(0u64, 0.0f32), (960, 0.0), (ONE_SECOND_TICKS, 1.0)];

    let mut lane_grs: Vec<(f32, f64)> = Vec::new();
    for pan in [0.0f32, 0.5, -0.5] {
        let dry = render_mcp(
            &with_strip(probe_fixture(&bytes, pan), PRE_PAN_PROBE_PARAMS, None),
            &scratch,
            &format!("pre-pan-{pan:+.1}-dry"),
        );
        let wet = render_mcp(
            &with_strip(
                probe_fixture(&bytes, pan),
                PRE_PAN_PROBE_PARAMS,
                Some(StripLaneSpec {
                    points: &lane_on,
                    read_enabled: true,
                    first_point_seed: 1_300,
                }),
            ),
            &scratch,
            &format!("pre-pan-{pan:+.1}-wet"),
        );
        assert_ne!(
            wet.master_digest, dry.master_digest,
            "pan={pan}: 静态关 ＋ 0→1 泳道必须真的改 MCP 母带（#307 已实测）"
        );
        if pan == 0.0 {
            let data = wet.response_data();
            let lane = &data["automation"]["tracks"][0]["lanes"][0];
            println!("### #308/#309 MCP pan=0 泳道读数: {lane}");
            assert_eq!(
                lane["resolvedParamName"], "compressor_enabled",
                "泳道必须解析到开关字段: {data}"
            );
            assert_eq!(lane["supported"], true, "{data}");
            assert_eq!(lane["applied"], true, "{data}");
        }
        let dry_samples = payload_samples(&dry);
        let wet_samples = payload_samples(&wet);
        let dry_read = mcp_window_rms(&dry_samples, start, end);
        let wet_read = mcp_window_rms(&wet_samples, start, end);
        // GR = −20·log10(wet/dry)（同 pan ⇒ 比值只含压缩增益）。
        let gr = -20.0 * (wet_read / dry_read).log10();
        let gr_l = -20.0
            * (mcp_window_rms_channel(&wet_samples, start, end, 0)
                / mcp_window_rms_channel(&dry_samples, start, end, 0))
            .log10();
        let gr_r = -20.0
            * (mcp_window_rms_channel(&wet_samples, start, end, 1)
                / mcp_window_rms_channel(&dry_samples, start, end, 1))
            .log10();
        println!(
            "### #308/#309 MCP 静态关+泳道 pan={pan:+.1}: dry={dry_read:.9e} wet={wet_read:.9e} \
             GR={gr:+.6} dB (L={gr_l:+.6} R={gr_r:+.6}) | digest wet={} dry={}",
            wet.master_digest, dry.master_digest
        );
        lane_grs.push((pan, gr));
    }

    // 正对照：静态开（无泳道）⇒ `#303` 的 pre-pan tap ⇒ 三档 GR 必须相等。
    let mut static_grs: Vec<(f32, f64)> = Vec::new();
    for pan in [0.0f32, 0.5, -0.5] {
        let dry = render_mcp(
            &with_strip(probe_fixture(&bytes, pan), PRE_PAN_PROBE_PARAMS, None),
            &scratch,
            &format!("pre-pan-static-{pan:+.1}-dry"),
        );
        let wet = render_mcp(
            &with_strip(probe_fixture(&bytes, pan), PRE_PAN_STATIC_ON_PARAMS, None),
            &scratch,
            &format!("pre-pan-static-{pan:+.1}-wet"),
        );
        let dry_samples = payload_samples(&dry);
        let wet_samples = payload_samples(&wet);
        let dry_read = mcp_window_rms(&dry_samples, start, end);
        let wet_read = mcp_window_rms(&wet_samples, start, end);
        let gr = -20.0 * (wet_read / dry_read).log10();
        println!("### #308/#309 MCP 静态开（正对照）pan={pan:+.1}: GR={gr:+.6} dB");
        static_grs.push((pan, gr));
    }

    let gr_at = |pan: f32| {
        lane_grs
            .iter()
            .find(|(value, _)| *value == pan)
            .map(|(_, gr)| *gr)
            .expect("三档 pan 必须都有读数")
    };
    let (gr_0, gr_plus, gr_minus) = (gr_at(0.0), gr_at(0.5), gr_at(-0.5));
    let delta = gr_0 - gr_plus;
    println!(
        "### #308/#309 MCP 汇总: GR(0)={gr_0:+.6} GR(+0.5)={gr_plus:+.6} GR(-0.5)={gr_minus:+.6} dB; \
         Δ(0,+0.5)={delta:+.6} dB; |+0.5 − −0.5|={:.3e}",
        (gr_plus - gr_minus).abs()
    );

    // ⭐ 判据 1（复现 #307 的 −4.484 dB 档）。
    assert!(
        (gr_0 - 4.4846).abs() < 0.02,
        "复现 #307 的 −4.484 dB 档失败：MCP GR(pan=0) = {gr_0:+.6} dB（手算 4.4846）"
    );
    // ⭐ 判据 2（核心读数，`#309`）：静态关 ＋ 泳道开 ⇒ 检波在声相**之前**
    // ⇒ 三档 `GR` 必须相等（相对差 < 1e-5）。`#308` 修前这里读的是
    // Δ(0,+0.5) = `+0.515761 dB`（旧断言把它钉成“检波在声相后”）。
    let lane_base = lane_grs[0].1;
    for (pan, gr) in &lane_grs {
        let relative = (gr - lane_base).abs() / lane_base;
        assert!(
            relative < 1.0e-5,
            "pan={pan}: pre-pan tap 下压缩量必须与 pan 无关（相对差 {relative:.3e}）；\
             GR(0)={gr_0:+.6} GR(+0.5)={gr_plus:+.6} GR(-0.5)={gr_minus:+.6}"
        );
    }
    assert!(
        delta.abs() <= lane_base * 1.0e-5,
        "Δ(0,+0.5) 必须 ≤ 1e-5 相对（#308 修前 +0.515761 dB）：{delta:+.6} dB"
    );
    assert!(
        (gr_plus - gr_minus).abs() < 1.0e-3,
        "±0.5 的 max(|gL|,|gR|) 相同 ⇒ 两档 GR 必须对称：{gr_plus:+.6} vs {gr_minus:+.6}"
    );
    // ⭐ 判据 3（判据有判别力）：静态开的 pre-pan tap 下三档必须相等。
    let static_base = static_grs[0].1;
    for (pan, gr) in &static_grs {
        assert!(
            (gr - 4.4846).abs() < 0.02,
            "静态开 pan={pan}: 手算 4.4846 dB，实测 {gr:+.6}"
        );
        let relative = (gr - static_base).abs() / static_base;
        assert!(
            relative < 1.0e-5,
            "静态开 pan={pan}: pre-pan tap 下压缩量必须与 pan 无关（相对差 {relative:.3e}）"
        );
    }
}

// ---------------------------------------------------------------------------
// 效果器线：宿主效果器包在轨源输出之外
// ---------------------------------------------------------------------------

/// 效果器线 [①]：轨上挂 `stub:gain`（缺省增益 1.0＝直通）时渲染成功、输出与素材
/// 逐样本一致（容差同判据 1 的 2 LSB），且 `externalPlugins` 不再登记它
/// （已被宿主消费）；`sources[].peak` 含效果器输出（恒定 0.5 素材 ⇒ 峰值 0.5）。
///
/// 收据的另一半是 T-FIX-417（ADR-0069）改后的口径：已被宿主的那台外部效果器
/// 不再登记 `externalPlugins` 与 `deviceChainDsp` —— 它被离线路径真的消费了，
/// 不是"未消费"（`track_has_unhandled_dsp` 把宿主槽位排除在未处理之外，
/// `hosted_external_device_indices` 是两条登记共用的同一份事实）。因此本判据
/// 断言收据**恰为** `[]`：效果器被消费（无 `externalPlugins`），且宿主状态
/// 改变了 kind 口径（一期乐器线同样如此）。
///
/// 增益 ≠ 1 的处理本身由宿主层（夹具 TestGain 0.5）与渲染层（`PluginEffectSource`
/// 0.5 包装）各自证明；本层证明“装配接上了、没静默丢、没把效果器当未消费登记”。
#[test]
fn a_hosted_effect_passes_audio_through_and_leaves_the_receipt() {
    let scratch = Scratch::new("effect-passthrough");
    let samples = constant(480, 0.5);
    let tune = Tune {
        effect_stub: true,
        ..Default::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    assert_eq!(
        data["unsupported"],
        json!([]),
        "已宿主的效果器不得登记 externalPlugins，T-FIX-417 起也不再登记 deviceChainDsp: {}",
        data["unsupported"]
    );
    // T-FIX-504：MCP 回执必须点名“哪台插件真的跑了”，⛔ 不能只剩一个计数。
    assert_eq!(
        data["pluginsExecuted"],
        json!(["Lead: stub-gain [效果器]"]),
        "已宿主的效果器必须进 pluginsExecuted: {}",
        data["pluginsExecuted"]
    );
    let peak = data["sources"][0]["peak"].as_f64().expect("峰值读数");
    assert!(
        (peak - 0.5).abs() < 1e-6,
        "sources[].peak 应含效果器输出（恒定 0.5 素材 ⇒ 0.5），实为 {peak}"
    );
    let rendered = payload_samples(&artifact);
    let tolerance = 2.0 / 8_388_608.0;
    let mut worst = 0.0f32;
    for (index, expected) in samples.iter().enumerate() {
        worst = worst.max((rendered[index] - expected).abs());
    }
    assert!(
        worst <= tolerance,
        "直通效果器不得改样本：最大偏差 {worst} > 容差 {tolerance}"
    );
}

/// 效果器线 [③]：⭐ T-FIX-2012324 —— MCP 走 GUI 全链：第一台与第二台
/// `stub:gain` 都被宿主并串联执行，收据与 GUI 导出同口径。
///
/// 夹具：首台增益 1.0（直通）、第二台状态增益 0.5 ⇒ 恒定 0.5 素材应渲染成
/// 0.25（第二台的处理必须在音频里可观测，修前 first-source 下是 0.5）。
/// `unsupported` 必须为空（两台都被消费，不再登记 `deviceChainDsp`／
/// `externalPlugins`）；`pluginsExecuted` 逐台点名两台；`pluginsNotExecuted`
/// 为空；`sources[].peak` 含两台效果器输出（0.25）。
///
/// GUI 侧同款对照是 `export_wav_plugins.rs` 的 `two_bound_effects_are_chained`
/// （0.5 × 0.25 两台串联峰值比 0.125）；本判据是它在 MCP `build` 路径上的
/// 镜像：同一份 `hosted_effect_indices` 链序、同一份 `PluginEffectSource` 串联。
/// 修前钉住旧语义的同名判据已被本单改写（旧断言见 git 历史）。
#[test]
fn a_second_hosted_effect_executes_in_the_chain() {
    let scratch = Scratch::new("effect-second-hosted");
    let samples = constant(480, 0.5);
    let tune = Tune {
        effect_stub: true,
        effect_stub_second: true,
        effect_state_second: plugin_state_bytes(&0.5_f32.to_le_bytes(), &[]),
        ..Default::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    assert_eq!(
        data["unsupported"],
        json!([]),
        "两台绑定效果器都被全链消费，不得登记 deviceChainDsp 与 externalPlugins: {}",
        data["unsupported"]
    );
    // T-FIX-504：两台都执行，必须逐台点名。
    assert_eq!(
        data["pluginsExecuted"],
        json!(["Lead: stub-gain [效果器]", "Lead: stub-gain-2 [效果器]"]),
        "两台绑定效果器都必须进 pluginsExecuted: {}",
        data["pluginsExecuted"]
    );
    assert_eq!(
        data["pluginsNotExecuted"],
        json!([]),
        "全链两台都执行，未执行表必须为空: {}",
        data["pluginsNotExecuted"]
    );
    let peak = data["sources"][0]["peak"].as_f64().expect("峰值读数");
    assert!(
        (peak - 0.25).abs() < 1e-6,
        "sources[].peak 应含两台效果器输出（恒定 0.5 素材 × 1.0 × 0.5 ⇒ 0.25），实为 {peak}"
    );
    let rendered = payload_samples(&artifact);
    let tolerance = 2.0 / 8_388_608.0;
    let mut worst = 0.0f32;
    for (index, expected) in samples.iter().enumerate() {
        worst = worst.max((rendered[index] - expected * 0.5).abs());
    }
    assert!(
        worst <= tolerance,
        "第二台效果器（增益 0.5）必须真的处理音频：最大偏差 {worst} > 容差 {tolerance}"
    );
}

/// ⭐ T-FIX-345：工程里保存的插件状态必须在离线渲染前恢复。
///
/// `stub:gain` 的处理器状态是 4 字节 f32 增益；状态 = 0.5 ⇒ 恒定 0.5 素材
/// 应渲染成 0.25（而不是默认 1.0 的 0.5）。这条同时证明"状态确实进了装载
/// 路径"，而不只是模型里存了一份字节。
#[test]
fn a_saved_plugin_state_is_restored_before_offline_render() {
    let scratch = Scratch::new("effect-state-restored");
    let samples = constant(480, 0.5);
    let tune = Tune {
        effect_stub: true,
        effect_state: plugin_state_bytes(&0.5_f32.to_le_bytes(), &[]),
        ..Default::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact =
        build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染必须成功");
    let rendered = payload_samples(&artifact);
    let tolerance = 2.0 / 8_388_608.0;
    let mut worst = 0.0f32;
    for sample in rendered.iter().take(samples.len()) {
        worst = worst.max((sample - 0.25).abs());
    }
    assert!(
        worst <= tolerance,
        "状态 0.5 必须在渲染前恢复（0.5 素材 × 0.5 增益 = 0.25），最大偏差 {worst}"
    );
}

/// ⭐ T-FIX-345：状态容器损坏 ⇒ 渲染**响亮**拒绝，⛔ 不静默按默认状态出干声。
#[test]
fn a_corrupt_saved_plugin_state_fails_the_render_loudly() {
    let scratch = Scratch::new("effect-state-corrupt");
    let samples = constant(480, 0.5);
    let tune = Tune {
        effect_stub: true,
        effect_state_corrupt: true,
        ..Default::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let fault = build_with(&fixture.project, &pool(&fixture), &out, args(&out))
        .expect_err("损坏的插件状态必须让渲染失败");
    assert_eq!(fault.domain_code(), Some(ErrorCode::RenderFailed));
    let value = fault.into_result().expect("带内");
    assert_eq!(
        value["error"]["data"]["reason"], "pluginState",
        "失败原因必须指向插件状态，实为 {value}"
    );
    assert!(!out.exists(), "失败时不得留下产物");
}

/// 效果器线 [②]：坏绑定（打不开的插件路径）的轨在渲染构造期响亮失败，
/// ⛔ 不静默当静音、⛔ 不把坏效果器登记成 unsupported 蒙混过关。
#[test]
fn a_broken_effect_binding_fails_the_render_loudly() {
    let scratch = Scratch::new("effect-bad-binding");
    let samples = constant(480, 0.5);
    let tune = Tune {
        effect_bad_path: true,
        ..Default::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let error = build_with(&fixture.project, &pool(&fixture), &out, args(&out))
        .expect_err("坏效果器绑定必须让渲染失败");
    let message = format!("{error:?}");
    assert!(
        message.contains("pluginEffectLoad") || message.contains("效果器装载失败"),
        "失败原因应指向效果器装载，实为 {message}"
    );
}

// ---------------------------------------------------------------------------
// OpenTune 真插件线（Job 1c）：渲染直通
// ---------------------------------------------------------------------------

/// 440 Hz 正弦立体声素材（振幅 0.5，交错）。
fn sine_440(frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let value =
            (2.0 * std::f64::consts::PI * 440.0 * index as f64 / 48_000.0).sin() as f32 * 0.5;
        out.push(value);
        out.push(value);
    }
    out
}

/// 自相关估 F0（窗内去均值，滞后取 80–1000 Hz 区间；与宿主层真插件测试同款）。
fn estimate_f0_render(samples: &[f32], sample_rate: f64, from_s: f64, to_s: f64) -> f64 {
    let from = (from_s * sample_rate) as usize;
    let to = (to_s * sample_rate).min(samples.len() as f64) as usize;
    if to <= from + 2 {
        return 0.0;
    }
    let window = &samples[from..to];
    let mean = window.iter().sum::<f32>() / window.len() as f32;
    let centered: Vec<f32> = window.iter().map(|sample| sample - mean).collect();
    let energy: f32 = centered.iter().map(|sample| sample * sample).sum();
    if energy <= 0.0 {
        return 0.0;
    }
    let min_lag = (sample_rate / 1000.0) as usize;
    let max_lag = (sample_rate / 80.0) as usize;
    let mut best_lag = 0_usize;
    let mut best_corr = f32::NEG_INFINITY;
    for lag in min_lag..=max_lag.min(centered.len() - 1) {
        let corr: f32 = centered[..centered.len() - lag]
            .iter()
            .zip(&centered[lag..])
            .map(|(a, b)| a * b)
            .sum();
        let normalized = corr / energy;
        if normalized > best_corr {
            best_corr = normalized;
            best_lag = lag;
        }
    }
    if best_lag == 0 {
        return 0.0;
    }
    sample_rate / best_lag as f64
}

/// OpenTune 真插件线 [①]：440 Hz 正弦人声测试素材经挂 OpenTune 的轨渲染，
/// 输出与素材逐样本一致（容差同既有判据的 2 LSB），`sources[].peak` = 0.5，
/// 收据恰为 `[]`（效果器已被宿主消费，不登记 `externalPlugins`；
/// T-FIX-417 起也不再登记 `deviceChainDsp`）。默认态 OpenTune 是逐位直通（宿主层实测最大偏差
/// 0.0），故本判据钉的是“装配接上了、音频真流过、没静默丢”；纠音本身在默认态
/// 不发生（宿主层 `opentune_real_plugin.rs` 已量：452 Hz 输入末窗仍为
/// 452.8 Hz），不在此断言纠音。
///
/// 默认 `#[ignore]`：依赖本机外的 bundle，不进 CI。跑法（须 `--nocapture`）：
/// `cargo test -p yeban-mcp --test render_audio_clips opentune -- --ignored --nocapture`
#[test]
#[ignore = "依赖本机外的真 OpenTune bundle，不进 CI"]
fn an_opentune_effect_passes_audio_through_and_leaves_the_receipt() {
    let scratch = Scratch::new("effect-opentune");
    let samples = sine_440(48_000);
    let tune = Tune {
        effect_opentune: true,
        ..Default::default()
    };
    let fixture = fixture(wav_f32(2, 48_000, &samples), &tune);
    let out = scratch.join("master.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let data = artifact.response_data();
    assert_eq!(
        data["unsupported"],
        json!([]),
        "已宿主的 OpenTune 不得登记 externalPlugins，T-FIX-417 起也不再登记 deviceChainDsp: {}",
        data["unsupported"]
    );
    let peak = data["sources"][0]["peak"].as_f64().expect("峰值读数");
    assert!(
        (peak - 0.5).abs() < 1e-6,
        "sources[].peak 应含效果器输出（440 Hz 正弦振幅 0.5 ⇒ 0.5），实为 {peak}"
    );
    let rendered = payload_samples(&artifact);
    assert_eq!(
        rendered.len(),
        samples.len(),
        "渲染输出长度须与素材一致（{} vs {}）",
        rendered.len(),
        samples.len()
    );
    let tolerance = 2.0 / 8_388_608.0;
    let mut worst = 0.0f32;
    for (index, expected) in samples.iter().enumerate() {
        worst = worst.max((rendered[index] - expected).abs());
    }
    eprintln!("OpenTune 渲染直通: 最大逐样本偏差 {worst}（容差 {tolerance}）");
    assert!(
        worst <= tolerance,
        "直通效果器不得改样本：最大偏差 {worst} > 容差 {tolerance}"
    );
    // 左声道 F0 实测（0.2–0.8 秒窗）：输出须仍是 440 Hz 的正弦。
    let left: Vec<f32> = rendered.iter().step_by(2).copied().collect();
    let f0 = estimate_f0_render(&left, 48_000.0, 0.2, 0.8);
    eprintln!("OpenTune 渲染直通: 输出 F0 ≈ {f0:.1} Hz（目标 440 Hz）");
    assert!(
        (420.0..460.0).contains(&f0),
        "输出 F0 应 ≈440 Hz，实为 {f0:.1} Hz"
    );
}

// ---------------------------------------------------------------------------
// 判据 16：`addTrack` 新建音频轨已自动接线 ⇒ import_audio 落片段后直接出声
// ---------------------------------------------------------------------------

/// `yeban_edit_notes` 的 `addTrack`（Audio）→ 合并提案 → `yeban_import_audio`
/// 落片段到新轨 → `yeban_render_master`：新轨必须出现在 `sources` 里、
/// 片段真的进母带、且**没有** `unroutedTracks` 预警。
/// 修前（addTrack 只建轨不接线）：新轨不在路由图里，渲染时完全静默。
#[test]
fn an_add_track_audio_track_renders_after_import_without_manual_routing() {
    let scratch = Scratch::new("addtrack-wired");
    let samples = vec![0.5f32; 4_800];
    let bytes = wav_f32(1, 48_000, &samples);
    let fixture = empty_audio_project_around(&bytes);
    let wav = scratch.join("sfx.wav");
    fs::write(&wav, &bytes).expect("写素材文件");
    let out = scratch.join("master.wav");
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("demo.yeban"));
    let new_track = id(7);

    // ---- ① addTrack 建音频轨（只给 addTrack，不手工补任何路由 op） ----
    let proposed = call_named(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": id(2).to_canonical_string(),
            "dryRun": false,
            "ops": [{
                "kind": "addTrack",
                "trackId": new_track.to_canonical_string(),
                "name": "SFX New",
                "trackKind": "Audio",
            }],
        }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_named(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id}),
    );
    assert_eq!(merged["status"], "success", "{merged}");

    // 工程侧：新轨已进路由图，且有一条到主总线的 TrackToBus 边。
    let project = dispatcher.domain().active_project().expect("活跃工程");
    assert!(
        project.routing_graph.nodes.contains(&new_track),
        "addTrack 后新轨必须在 routing_graph.nodes 里"
    );
    assert!(
        project.routing_graph.edges.values().any(|edge| {
            edge.source_node == new_track
                && edge.destination_node == project.master_bus_track_id
                && edge.kind == RoutingKind::TrackToBus
        }),
        "addTrack 后必须有一条新轨 → 主总线的 TrackToBus 边"
    );

    // ---- ② import_audio 把片段落到新轨上 ----
    let imported = call_named(
        &mut dispatcher,
        &auth,
        "yeban_import_audio",
        json!({ "license": "CC0-1.0",
            "name": "Sfx",
            "path": wav.display().to_string(),
            "trackId": new_track.to_canonical_string(),
            "startTick": 0,
            "gainDb": 0.0,
        }),
    );
    assert_eq!(imported["status"], "success", "{imported}");
    assert_eq!(imported["data"]["placement"]["placed"], true, "{imported}");

    // ---- ③ render_master：新轨出声、进 sources、无未入图预警 ----
    let rendered = call_named(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    assert_eq!(data["audio"]["clipsRendered"], 1, "{data}");
    let source = data["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["node"] == new_track.to_canonical_string())
        .expect("新建音频轨必须在 sources 里");
    assert_eq!(source["audioClips"], 1, "{source}");
    let warnings = data["warnings"].as_array().expect("warnings");
    assert_eq!(
        warnings.len(),
        0,
        "已自动接线的新轨渲染应零预警（有界断言：集合规模已钉死，下一行的 .all 不真空）"
    );
    assert!(
        warnings
            .iter()
            .all(|warning| warning["code"] != "unroutedTracks"),
        "已自动接线的新轨不许触发 unroutedTracks 预警: {warnings:?}"
    );
    let produced = fs::read(&out).expect("读产物");
    let parsed = parse_container(&produced).expect("产物必须是合法 WAVE 容器");
    let rendered_samples = decode_i24(&produced[parsed.data.clone()]);
    assert!(
        (peak(&rendered_samples) - 0.5f32).abs() < 1.0e-3,
        "素材电平 0.5 必须出现在母带里: 实测 {}",
        peak(&rendered_samples)
    );
}

// ---------------------------------------------------------------------------
// 判据 14（T-FIX-440）：片段 fade 必须出现在**母带包络**里，并随 offset 平移
// ---------------------------------------------------------------------------

/// 等功率淡入在 `elapsed` 帧处的期望电平（唯一口径来自 `yeban_model::clip_fade`）。
fn fade_in_peak(level: f32, elapsed: usize, length: usize) -> f32 {
    level * (elapsed as f32 / length as f32).sqrt()
}

/// 等功率淡出在窗口内 `elapsed` 帧处的期望电平（T-FIX-441 口径）。
///
/// 与淡入不同，显式淡出是**收尾到静音**的：窗口 `[start, end)` 的最后一帧
/// （`end - 1`）增益必须正好是 0，所以曲线走**闭区间** `len - 1` 而不是
/// 右开的 `len`：`level · √((len - 1 - elapsed) / (len - 1))`。旧口径
/// `level · √((len - elapsed) / len)` 会在末帧留 `level/√len`（5000 帧
/// 时 ≈ 0.007），与下一帧的静音形成台阶；自动交叉淡化的淡出不走这条
/// （见 `yeban_model::clip_fade::ClipFadeWindow::gain_at`）。
fn fade_out_peak(level: f32, elapsed: usize, length: usize) -> f32 {
    if length <= 1 {
        return 0.0;
    }
    level * ((length - 1 - elapsed) as f32 / (length - 1) as f32).sqrt()
}

/// 判据 14 [⑭]：`fade_in_ticks` 真的改变**母带包络**，且 `offset_samples` 把整条
/// 包络平移同一个帧数。
///
/// 为什么这条判据必须存在：T-FIX-374 的 fade 窗口在离线母带（`domain::render` 的
/// `AudioClipSource`）里已经接线，但**没有任何一条判据读过母带包络**——此前所有
/// 夹具都把 `fade_in_ticks` 写成 `None`。于是"fade 在离线母带里到底生效没有"
/// 只能从代码推断，而 `#5198`/`#5201` 三个运行时缺陷正是从这种空白里穿过去的。
///
/// 三段：
///
/// - **(a) 反向腿**：不配 fade ⇒ 第 0 帧就是满值 0.5（证明斜坡不是母带自带的形状）；
/// - **(b) 正腿**：淡入 200 tick（5000 帧）⇒ 第 0 帧 0、第 2500 帧 `0.5·√0.5`、
///   第 5000 帧回到 0.5，且区间内**单调不减**；
/// - **(c) 平移腿**：同一 fade 加 `offset_samples = +2400` ⇒ 前 2400 帧整段静音、
///   第 2400 帧是包络的第 0 帧、第 4900 帧落在曲线上、第 7400 帧满值。
///   （`#5198` 修前，引擎侧窗口不随 offset 平移 ⇒ 淡入整段落在静音里。）
/// - **(d) 尾腿**（T-FIX-439 补的"首/尾"里的尾）：淡出 200 tick（5000 帧）⇒
///   淡出区间之前满值、区间内按闭区间等功率曲线衰减、末帧正好 0
///   （T-FIX-441 收尾到静音口径；旧的右开期望 `LEVEL/√5000` 已随 441 失效）。
#[test]
fn a_clip_fade_ramps_the_master_envelope_and_follows_the_sample_offset() {
    /// 24-bit 量化的容差：抖动 ±1 LSB + 四舍五入 0.5 LSB ⇒ 取 2 LSB。
    const TOLERANCE: f32 = 2.0 / 8_388_608.0;
    const LEVEL: f32 = 0.5;
    /// 200 tick @120BPM/960PPQ/48kHz = 5000 帧。
    const FADE_FRAMES: usize = 5_000;

    let bytes = wav_f32(2, 48_000, &constant(48_000, LEVEL));

    // (a) 反向腿：没有 fade ⇒ 第 0 帧就是满值。
    let scratch = Scratch::new("fade-absent");
    let plain = fixture(bytes.clone(), &Tune::default());
    let out = scratch.join("plain.wav");
    let artifact = build_with(&plain.project, &pool(&plain), &out, args(&out)).expect("渲染");
    let rendered = payload_samples(&artifact);
    assert_eq!(rendered.len(), 48_000 * 2, "1 秒立体声母带");
    assert!(
        (frame_peak(&rendered, 0) - LEVEL).abs() <= TOLERANCE,
        "不配 fade ⇒ 第 0 帧必须是素材满值（实测 {}）",
        frame_peak(&rendered, 0)
    );

    // (b) 正腿：淡入进母带包络。
    let fade_tune = Tune {
        fade_in_ticks: Some(200),
        ..Tune::default()
    };
    let faded = fixture(bytes.clone(), &fade_tune);
    let out = scratch.join("faded.wav");
    let artifact = build_with(&faded.project, &pool(&faded), &out, args(&out)).expect("渲染");
    let rendered = payload_samples(&artifact);
    assert!(
        frame_peak(&rendered, 0) <= TOLERANCE,
        "淡入第 0 帧必须 ≈ 0（实测 {}）",
        frame_peak(&rendered, 0)
    );
    let mut previous = 0.0f32;
    for frame in [1_000usize, 2_500, 4_000, FADE_FRAMES - 1] {
        let actual = frame_peak(&rendered, frame);
        let expected = fade_in_peak(LEVEL, frame, FADE_FRAMES);
        assert!(
            (actual - expected).abs() <= TOLERANCE,
            "第 {frame} 帧必须落在等功率曲线上（期望 {expected}, 实测 {actual}）"
        );
        assert!(
            actual >= previous - TOLERANCE,
            "淡入区间内包络必须单调不减（第 {frame} 帧 {actual} < 前一点 {previous}）"
        );
        previous = actual;
    }
    for frame in [FADE_FRAMES, 6_000, 12_000] {
        assert!(
            (frame_peak(&rendered, frame) - LEVEL).abs() <= TOLERANCE,
            "淡入结束之后必须回到满值（第 {frame} 帧 {}）",
            frame_peak(&rendered, frame)
        );
    }

    // (c) 平移腿：offset 把整条包络后移。
    const SHIFT: usize = 2_400;
    let shifted_tune = Tune {
        fade_in_ticks: Some(200),
        clip_offset_samples: i32::try_from(SHIFT).expect("2400 帧"),
        ..Tune::default()
    };
    let shifted = fixture(bytes, &shifted_tune);
    let out = scratch.join("shifted.wav");
    let artifact = build_with(&shifted.project, &pool(&shifted), &out, args(&out)).expect("渲染");
    let rendered = payload_samples(&artifact);
    for frame in 0..SHIFT {
        assert!(
            frame_peak(&rendered, frame) <= TOLERANCE,
            "偏移 {SHIFT} 帧 ⇒ 第 {frame} 帧必须仍在片段之前（静音）"
        );
    }
    assert!(
        frame_peak(&rendered, SHIFT) <= TOLERANCE,
        "第 {SHIFT} 帧是平移后的包络第 0 帧 ⇒ 增益 0（实测 {}）",
        frame_peak(&rendered, SHIFT)
    );
    for elapsed in [1_000usize, 2_500] {
        let actual = frame_peak(&rendered, SHIFT + elapsed);
        let expected = fade_in_peak(LEVEL, elapsed, FADE_FRAMES);
        assert!(
            (actual - expected).abs() <= TOLERANCE,
            "第 {} 帧必须仍落在曲线上（期望 {expected}, 实测 {actual}）",
            SHIFT + elapsed
        );
    }
    assert!(
        (frame_peak(&rendered, SHIFT + FADE_FRAMES) - LEVEL).abs() <= TOLERANCE,
        "平移后的淡入结束必须回到满值（实测 {}）",
        frame_peak(&rendered, SHIFT + FADE_FRAMES)
    );

    // (d) 尾腿（T-FIX-439 补的"首/尾"里的尾）：淡出 200 tick 也必须落在母带包络上
    //     —— 片段末尾 5000 帧按同一条等功率曲线**衰减**，之前满、末帧收尾到 0
    //     （T-FIX-441 闭区间口径）。为什么必须单独量尾：⑭ 此前只读过
    //     `fade_in_ticks`，淡出窗口在离线母带里"接线了吗"同样只能从代码推断。
    const TOTAL_FRAMES: usize = 48_000;
    let fade_out_tune = Tune {
        fade_out_ticks: Some(200),
        ..Tune::default()
    };
    let faded_out = fixture(wav_f32(2, 48_000, &constant(48_000, LEVEL)), &fade_out_tune);
    let out = scratch.join("faded-out.wav");
    let artifact =
        build_with(&faded_out.project, &pool(&faded_out), &out, args(&out)).expect("渲染");
    let rendered = payload_samples(&artifact);
    assert_eq!(rendered.len(), TOTAL_FRAMES * 2, "1 秒立体声母带");
    for frame in [0usize, 1_000, TOTAL_FRAMES - FADE_FRAMES - 1] {
        assert!(
            (frame_peak(&rendered, frame) - LEVEL).abs() <= TOLERANCE,
            "淡出区间之前必须仍是满值（第 {frame} 帧 {}）",
            frame_peak(&rendered, frame)
        );
    }
    let tail_start = TOTAL_FRAMES - FADE_FRAMES;
    // T-FIX-441 口径：显式淡出**收尾到静音**——窗口最后一帧（elapsed =
    // FADE_FRAMES - 1）增益正好是 0，曲线走闭区间 `len - 1`；旧口径
    // `LEVEL/√5000`（≈0.007）是 441 之前右开公式的残留，末帧留值会与
    // 下一帧的静音形成台阶。倒数第二帧仍是 `LEVEL·√(1/4999)`（≈0.007）。
    let last_expected = 0.0f32;
    assert!(
        (frame_peak(&rendered, TOTAL_FRAMES - 1) - last_expected).abs() <= TOLERANCE,
        "淡出最后一帧必须落在曲线末端（期望 {last_expected}, 实测 {}）",
        frame_peak(&rendered, TOTAL_FRAMES - 1)
    );
    for elapsed in [1_000usize, 2_500, 4_000] {
        let actual = frame_peak(&rendered, tail_start + elapsed);
        let expected = fade_out_peak(LEVEL, elapsed, FADE_FRAMES);
        assert!(
            (actual - expected).abs() <= TOLERANCE,
            "淡出第 {} 帧必须落在等功率曲线上（期望 {expected}, 实测 {actual}）",
            tail_start + elapsed
        );
    }
}

/// T-FIX-728：同 clip 两条 placement，第二条带 `sourceStartSamples` ⇒ 第二段从源的
/// 对应位置继续（不是重放开头）；把同一摆放再改成另一个起点后 `placementId` 不变、
/// 渲染随之改变。两条摆放都经 **MCP 的 `parse_placement` / `parse_placement_edit`**
/// 解析 —— 即工具面真正读到的形状。
#[test]
fn a_second_placement_with_source_start_continues_inside_the_material() {
    let frames = 48_000usize;
    let material = pattern(frames);
    let bytes = wav_f32(2, 48_000, &material);
    let tune = Tune::default();
    let mut fixture = fixture(bytes, &tune);
    let track_id = id(2);
    let clip_id = id(10);

    let mut add_args = serde_json::Map::new();
    add_args.insert(
        "placement".to_owned(),
        json!({
            "kind": "add",
            "startTick": ONE_SECOND_TICKS,
            "durationTicks": ONE_SECOND_TICKS,
            "sourceStartSamples": 24_000
        }),
    );
    let second =
        yeban_mcp::domain::notes::parse_placement(&fixture.project, &track_id, &clip_id, &add_args)
            .expect("工具面解析")
            .expect("placement 在场");
    let second_id = second.id;
    assert_eq!(second.source_start_samples, Some(24_000));
    fixture
        .project
        .tracks
        .get_mut(&track_id)
        .expect("音轨")
        .clips
        .insert(second_id, second);
    fixture.project.validate().expect("两条摆放必须合法");

    let scratch = Scratch::new("source-start-two");
    let out = scratch.join("two.wav");
    let artifact = build_with(&fixture.project, &pool(&fixture), &out, args(&out)).expect("渲染");
    let samples = payload_samples(&artifact);
    // 第一段仍从素材第 0 帧起。
    assert!(
        (frame_value(&samples, 100) - material[200]).abs() < 1e-3,
        "第一段必须从素材第 0 帧起: {}",
        frame_value(&samples, 100)
    );
    // 第二段（1.000 s 起）必须从素材第 24000 帧继续。
    for offset in [0usize, 1, 37, 100] {
        let rendered = frame_value(&samples, 48_000 + offset);
        let expected = material[(24_000 + offset) * 2];
        assert!(
            (rendered - expected).abs() < 1e-3,
            "第二段第 {offset} 帧应读素材第 {} 帧: rendered={rendered} expected={expected}",
            24_000 + offset
        );
    }

    // ---- 改同一摆放的素材内起点：placementId 不变，渲染随之改变 ----
    let mut edit_args = serde_json::Map::new();
    edit_args.insert(
        "placement".to_owned(),
        json!({
            "kind": "sourceStart",
            "placementId": second_id.to_canonical_string(),
            "sourceStartSamples": 12_000
        }),
    );
    let edit = yeban_mcp::domain::notes::parse_placement_edit(
        &fixture.project,
        &track_id,
        &clip_id,
        &edit_args,
    )
    .expect("编辑解析")
    .expect("placement 在场");
    let yeban_mcp::domain::notes::PlacementEdit::SourceStart {
        placement_id,
        previous_placement,
        source_start_samples,
    } = edit
    else {
        panic!("必须是 SourceStart 形态");
    };
    assert_eq!(placement_id, second_id, "编辑不得改变摆放身份");
    assert_eq!(source_start_samples, 12_000);
    let mut updated = previous_placement;
    updated.source_start_samples = Some(source_start_samples);
    {
        let track = fixture.project.tracks.get_mut(&track_id).expect("音轨");
        track.clips.remove(&placement_id);
        track.clips.insert(placement_id, updated);
    }
    fixture.project.validate().expect("改后工程必须合法");

    let out2 = scratch.join("two-edited.wav");
    let artifact2 =
        build_with(&fixture.project, &pool(&fixture), &out2, args(&out2)).expect("再次渲染");
    let samples2 = payload_samples(&artifact2);
    for offset in [0usize, 37, 100] {
        let rendered = frame_value(&samples2, 48_000 + offset);
        let expected = material[(12_000 + offset) * 2];
        assert!(
            (rendered - expected).abs() < 1e-3,
            "改起点后第二段第 {offset} 帧应读素材第 {} 帧: rendered={rendered} expected={expected}",
            12_000 + offset
        );
    }
    assert_eq!(
        fixture.project.tracks[&track_id].clips[&placement_id].id, second_id,
        "工程里的摆放身份必须仍是原来那条"
    );
}
