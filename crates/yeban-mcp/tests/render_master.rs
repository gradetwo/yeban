//! **`yeban_render_master` 的端到端判据**：它真的渲染、真的落盘、真的诚实
//! [MCP-TOOL-008, ROAD-M4-005]。
//!
//! 这个文件是"十个工具全部真做事"的最后一块判决书：上一线唯一未接线的一半就是这里。
//! 每一条判据都按"**能变红**"的方式写 —— 用一个可以被注入破坏的量（文件字节、
//! inode、错误码、峰值、目录条目）而不是"函数返回了 `Ok`"。
//!
//! ## 判据地图
//!
//! | # | 判据 | 可被什么注入破坏 |
//! | :--- | :--- | :--- |
//! | 1 | 1 秒 48k 立体声 ⇒ 文件字节 == 独立算出的头 + 帧×声道×位深/8 | 写错长度/静音文件 |
//! | 2 | 同输入两次渲染 ⇒ 逐字节相同 | 引入熵源/时间戳 |
//! | 3 | `normalize=true` ⇒ 样本峰值命中满量程后真峰值仍 `<= 0 dBTP`（必要时追加 trim）；全零信号是恒等 | 归一化空操作/只按样本峰值归一化 |
//! | 4 | `dryRun` 不产生任何文件、工程字节不变、预览给路径与帧数 | dryRun 真写盘 |
//! | 5 | 同 `idempotencyKey` 不重复渲染（inode 不变 + 删文件后不重建） | 关掉幂等缓存 |
//! | 6 | 输出目录不可写 ⇒ `IO_ERROR`、原文件逐字节不变、无临时残留 | 原地写/不清理 |
//! | 7 | 参数非法与不可实现的组合 ⇒ 契约内错误码（`INVALID_PARAMETER_RANGE` / `RENDER_FAILED`） | 发明新码/假装成功 |
//! | 8 | 输出路径不得是工程文件或锁文件 | 去掉护栏 |
//! | 9 | 母带不是静音且声相真的生效（左右 RMS 不对称） | 静音产物/忽略 pan |
//! | 9b | 经 `yeban_edit_notes` 写的静音真的让源轨不发声（`audible=false`、浮点母带为 0），写回 `false` ⇒ 产物逐字节相同 | 工具面写不了开关 / 渲染器忽略 `mute` |
//! | 9c | 经工具面写的极值起始 tick（`note.startTick` / `placement.startTick` 取到 tick→帧**饱和**的那一个值）⇒ `RENDER_FAILED`（帧数超限），不是整数溢出 panic | 把 `note_frame_span` 的 `start.saturating_add(1)` 写回 `start + 1` |
//! | 9d | 经 `setParam` 的 `DeviceParam` 写的 `output_gain_db` 真的改变 `sha256` / `masterDigest`，写回原值 ⇒ 逐字节相同；白名单外名字与越界下标响亮失败 | 工具面写不进设备参数 / `resolve_device_param` 未被调用 / 渲染器不消费该名字 |
//! | 10 | 延迟表来自 `DeviceDefinition::latency_samples`（含旁通不算） | 自建第二延迟来源 |
//! | 11 | `format` 只改容器字节，不改音频负载 | 在音频路径上按格式分叉 |
//! | 12 | 实测数字自洽：frames/blocks/bytes/header/payload/sha256 | 报估算值 |
//! | 12b | 循环区间短于摆放跨度 ⇒ **真的展开** N 遍；区间终点 `>=` 摆放跨度 ⇒ 与"关循环"逐字节相同 | 只撑长度不复制音符 / 明明不回卷却复制 |
//! | 12c | 循环展开：N=4 的四个分段峰值相等且 > 0，`unsupported` 不含 `clipLoopRepetition` | 用 floor 算遍数 / 尾音跨遍叠加 |
//! | 13a | 音频导出的 `bext` **不含作者字段**（`bwf` **实测键名**里无 `author`/`artist`/`credit`/`copyright`），且 `originatorReference` == 工程 ULID | 往 `bwf` 加一个作者键 |
//! | 13b | 工程作者（`setAuthor` 真的写进去的唯一标记）**不出现在音频产物字节里** | 把 `project.author` 写进 `bext` / `codingHistory` / 任何 chunk |
//! | 13c | 同一标记**不出现在 MIDI 导出字节里**（解回真字节后 `windows(n)` 找） | 把 `project.author` 写进任何 SMF 元事件（轨道名/文本/版权） |
//! | 14 | ⭐ `#315`/`#337` 侧链边的**三个读数**：`sidechainEdgesSummedAsOrdinaryAudio`（真的被当普通音频边求和了几条，取自 `RenderPlan::edge_ids()`；`#337` 起恒 `0`）/ `sidechainEdgesInRoutingGraph`（路由图里声明了几条）/ `sidechainEdgesDeclaredWithoutKeyInput`（声明了但**没有键输入路径**的条数）。A `(0,0,0)`；B 平行侧链 `(0,1,1)` 且母带与 A 逐字节相同；B2 `(0,2,2)`；D 悬挂边 `(0,1,1)` 且 `unsupported` 仍报 `sidechainRouting` | 把侧链边当音频边求和（B 与 A 的字节不再相等，且求和读数变 1）/ 从路由图数求和条数 / 把"没有键输入路径"读数恒写成 0 / 让 `bus_nodes` 把侧链边当成音频入边（推子位置改变 ⇒ 加侧链与去侧链母带不同） |
//! | 15 | ⭐ `ADR-0020`：`contributions: true` 报的逐轨贡献 == **独立**"只静音该轨 + 再渲染"的本地逐样本差（< 1e-9 dB）；开关不改 `sha256` / `masterDigest` / 磁盘字节；渲染前已静音的轨 ⇒ `alreadyMuted: true` + `null`，且不为它渲染 | 读数是估读/常数 / 开关参与母带构建 / 在归一化后的母带上比 |
//! | 16 | ⭐ 部分渲染（`startTick` / `endTick`）：区间内音符的产物负载 == 全程产物同区间**逐字节**（跨起点音符由引擎音源预滚追补、与全程同段逐字节相同）；只给一端时另一端取工程首/尾；非法区间（逆序/零长/负数/与 `contributions` 同给/换算后为空或超长）拒且不落盘；`targetLufs` 施加于**区间**（先切后施加），增益 ≈ 全程与区间的响度差 | 切片后从随机流中段重新抖动（相位错位）/ 响度在全程上施加（区间复测必不达标）/ 非法区间仍落盘 / 跨起点音符被过滤成静音 |
//!
//! ## 临时目录纪律
//!
//! 全部落在 `std::env::temp_dir()/<唯一子目录>`，[`Scratch`] 的 `Drop` 负责恢复
//! 权限并删除 —— **绝不污染仓库**。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::domain::render::MAX_RENDER_FRAMES;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ErrorCode;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, ClipContent,
    ClipPlacement, ClipPoolEntry, CurveType, DeviceDefinition, DeviceKind, EntityId, LaneChainDef,
    LoopConfig, MidiNote, ParameterValue, PluginBinding, RoutingEdge, RoutingKind, SampleRate,
    TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::rf64::{BEXT_FIXED_LEN, parse_container};

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// 一个临时目录，`Drop` 时恢复权限并删除。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-render-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn text(&self, name: &str) -> String {
        self.join(name).display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// 目录里的全部条目名（判"没有临时文件残留"用）。
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// 确定性 ULID（末 4 位是种子），因此同一判据里的工程身份逐字节稳定。
fn id(seed: u32) -> EntityId {
    let text = format!("01J8ZR{:0>16}{seed:04}", 0);
    assert_eq!(text.len(), 26, "ULID 必须 26 字符");
    EntityId::from_str(&text).expect("合法 Crockford Base32 ULID")
}

/// 工程夹具的可调旋钮。
struct Spec {
    /// 120 BPM / 960 PPQ 下 1 秒 = 1920 tick。
    end_tick: u64,
    velocity: u8,
    pan: f32,
    volume_db: f32,
    bpm: f64,
    devices: Vec<DeviceDefinition>,
    loop_config: LoopConfig,
    with_placement: bool,
    /// 音符的**概率触发**取值（`None` = 必然触发，逐字节等于加这个旋钮之前）。
    probability: Option<f32>,
    /// 工程随机种子（`YebanProjectV1::rng_seed`）—— 概率判定的**唯一**熵输入。
    rng_seed: u64,
    /// 音符身份种子（改它 = 换一个音符身份 ⇒ 触发判定可能翻转）。
    note_seed: u32,
    /// 音符的**连击**细分次数（`None` = 不连击）。
    ratchet: Option<u8>,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            end_tick: 1_920,
            velocity: 100,
            pan: 0.0,
            volume_db: 0.0,
            bpm: 120.0,
            devices: Vec::new(),
            loop_config: LoopConfig::default(),
            with_placement: true,
            probability: None,
            rng_seed: DEFAULT_RNG_SEED,
            note_seed: 30,
            ratchet: None,
        }
    }
}

/// 夹具的默认工程种子（沿用改这个旋钮之前的硬编码值）。
const DEFAULT_RNG_SEED: u64 = 0x5945_4241_4E00_0001;

/// 默认夹具（`Spec::default()`：无概率、无连击）的**母带样本**位级摘要 —— 钉死的常量。
///
/// 它是"默认路径逐位不变"的锚：任何改动（连击展开是一例）只要碰了默认路径，
/// 这里就会红。判据见 `two_renders_of_the_same_project_are_byte_identical`。
///
/// ⭐ **`#268` 重钉（基线三件套）**：`ADR-0011` 把 MCP 的 MIDI 音源从内置正弦换成
/// `yeban-engine` 的 `SynthEngine` ⇒ 默认夹具（含 MIDI）的母带样本与文件字节都变了。
/// 旧值 `b242d510…`（母带）/ `6aa33774…`（文件）是正弦音源的读数；新值由判据自己
/// 报出后照抄。BWF 两条戳、容器布局、抖动口径一位未动（差异只来自音源）。
const DEFAULT_MASTER_DIGEST: &str =
    "17e3db373cd2815ae8fa43e0605654be36d37f47e027501174cd9b3c50834997";

/// 同一份默认夹具的 RIFF **文件字节** SHA-256 —— 钉死的常量。
///
/// **`#214` 重钉（基线三件套）**：旧值 `b9472fcd…` 是在"BWF 的
/// `OriginationDate`/`OriginationTime` 取自注入墙钟（`1_760_000_000_000`
/// = 2025-10-09T08:53:20Z）"时测到的；现在两条戳取自**工程创建时刻**
/// [`FIXTURE_CREATED_AT_MS`]（2023-11-14T22:13:20Z）⇒ 文件字节变了、母带样本
/// 一位没变（`DEFAULT_MASTER_DIGEST` 仍是旧值）。判据逻辑、断言条数、`#[ignore]`
/// 一概未动；新值由判据自己报出后照抄。
///
/// **`#255` 重钉（`bext` 奇长度互通修复）**：该夹具的 `CodingHistory` 是奇数长度,
/// 写入器现在把 NUL 终止符计入 `bext` 负载（chunk 外不再有补位）⇒ 长度字段 +1。
/// 母带样本摘要（`DEFAULT_MASTER_DIGEST`）**逐位未变**；文件总长与补位位置也未变。
const DEFAULT_MASTER_SHA256: &str =
    "837db980db0866f8da53b968a124f1b45494e55b20c3ba86e5697b1e1e99d3b8";

/// 夹具工程的创建时刻 —— BWF 两条 ASCII 戳（`OriginationDate` / `OriginationTime`）
/// 的**唯一**来源（`#214`）。
///
/// 刻意**不等于**注入的墙钟（`1_760_000_000_000`）：若两者相等，"戳来自工程还是
/// 来自墙钟"在读数上不可区分，判据就没有牙。`1_700_000_000_000` = 2023-11-14T22:13:20Z。
const FIXTURE_CREATED_AT_MS: u64 = 1_700_000_000_000;

/// 设备夹具。
fn device(seed: u32, latency_samples: u32, bypassed: bool) -> DeviceDefinition {
    DeviceDefinition {
        id: id(seed),
        name: format!("dev{seed}"),
        kind: DeviceKind::InternalInstrument,
        bypassed,
        params: Vec::new(),
        latency_samples,
        plugin: None,
    }
}

/// 一台**内置效果器** + 参数表（`#303` 的压缩判据用；⛔ 与逐测试的局部闭包无关）。
fn effect(seed: u32, params: &[(&str, f32)]) -> DeviceDefinition {
    let mut device = device(seed, 0, false);
    device.kind = DeviceKind::InternalEffect;
    for (name, value) in params {
        device.params.push(yeban_model::ParameterValue {
            name: (*name).to_owned(),
            value: *value,
            unit: None,
        });
    }
    device
}

/// "Master + 一条 MIDI 轨 → Master"的工程（判据全部建立在它上面）。
fn project(spec: &Spec) -> YebanProjectV1 {
    let master = id(1);
    let lead = id(2);
    let clip = id(10);
    let placement = id(20);
    let note = id(spec.note_seed);
    let edge = id(40);
    let mut project = YebanProjectV1 {
        id: id(999),
        title: "render fixture".to_owned(),
        bpm: spec.bpm,
        rng_seed: spec.rng_seed,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    // `#214`：BWF 的两条 ASCII 戳取自工程创建时刻，不是墙钟 ⇒ 夹具必须显式给它，
    // 否则默认的 `0`（未知）会写成 1970-01-01，与"戳来自工程"这条判据混在一起。
    project.metadata.created_at_unix_ms = FIXTURE_CREATED_AT_MS;
    project.metadata.modified_at_unix_ms = FIXTURE_CREATED_AT_MS;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let mut track = TrackV3 {
        id: lead,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        pan: spec.pan,
        volume_db: spec.volume_db,
        devices: spec.devices.clone(),
        ..TrackV3::default()
    };
    if spec.with_placement {
        track.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: spec.end_tick,
                loop_config: spec.loop_config,
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let mut notes = BTreeMap::new();
        notes.insert(
            note,
            MidiNote {
                velocity: spec.velocity,
                probability: spec.probability,
                ratchet: spec.ratchet,
                ..MidiNote::new(note, 0, 69, spec.end_tick)
            },
        );
        project.clip_pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: "Clip".to_owned(),
                content: ClipContent::Midi { notes },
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
    project
}

/// 注入夹具工程的分发器（`open_in_memory` 不碰文件系统）。
fn dispatcher_with(project: &YebanProjectV1, path: &Path) -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(path.to_path_buf(), project.clone(), false)
        .expect("注入夹具工程");
    (dispatcher, auth)
}

/// 一个**空**的分发器（不注入工程）—— 供 `#225` 复跑 `#224` 那条
/// "`open_project create` ⇒ `propose_section` ⇒ `merge` ⇒ `render_master`"的调用序列。
fn fresh_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

/// ⭐ `#225` 判据夹具：**两条**源轨（`Lead` 与 `Pad`）汇入 Master，音量不同。
///
/// 用途：证明 `sources[].peak` / `loudestSource` 真的按**每一条源**量、而不是
/// 单源工程里"反正只有它"。两条轨的音符起点/时值完全相同，只有音高与轨音量不同。
fn two_track_clip_project(lead_volume_db: f32, pad_volume_db: f32) -> YebanProjectV1 {
    let mut project = project(&Spec {
        volume_db: lead_volume_db,
        ..Spec::default()
    });
    let pad = id(3);
    let clip = id(11);
    let placement = id(21);
    let note = id(31);
    let mut track = TrackV3 {
        id: pad,
        name: "Pad".to_owned(),
        kind: TrackKind::Midi,
        volume_db: pad_volume_db,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: Spec::default().end_tick,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(note, MidiNote::new(note, 0, 57, Spec::default().end_tick));
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "PadClip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    project.tracks.insert(pad, track);
    project.routing_graph.nodes.push(pad);
    let edge = id(41);
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: pad,
            destination_node: id(1),
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
        .validate()
        .unwrap_or_else(|error| panic!("两轨夹具必须合法: {error}"));
    project
}

/// ⭐ G1 判据夹具：`tracks` 条 MIDI 源轨汇入 Master，每条各一个 480-tick 音符。
///
/// 轨道身份按 `id(100 + index)` 升序 ⇒ 快照 / 槽位分配序 = 声明序；第 17 条起
/// 落在旧的 16 槽上限之外（缺陷复现的最小结构）。
fn many_track_clip_project(tracks: usize) -> YebanProjectV1 {
    let mut project = project(&Spec::default());
    let master = id(1);
    for index in 0..tracks {
        let seed = u32::try_from(index).expect("夹具规模必须放得进 u32");
        let track = id(100 + seed);
        let clip = id(1_000 + seed);
        let placement = id(2_000 + seed);
        let note = id(3_000 + seed);
        let edge = id(4_000 + seed);
        let mut params = TrackV3 {
            id: track,
            name: format!("Track {}", index + 1),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        params.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: 480,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let mut notes = BTreeMap::new();
        notes.insert(
            note,
            MidiNote::new(note, 0, 48 + u8::try_from(index % 24).expect("取模"), 480),
        );
        project.clip_pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: format!("Clip {}", index + 1),
                content: ClipContent::Midi { notes },
            },
        );
        project.tracks.insert(track, params);
        project.routing_graph.nodes.push(track);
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
    }
    project
        .validate()
        .unwrap_or_else(|error| panic!("多源夹具必须合法: {error}"));
    project
}

/// 磁盘上这份文件的 SHA-256（**从字节读**，不是回抄响应）。
fn file_sha256(path: &Path) -> String {
    let bytes = fs::read(path).expect("读产物");
    yeban_model::AssetHash::of_bytes(&bytes).as_str().to_owned()
}

/// 走真实 `tools/call` 管线；工具路径上**不允许**任何 JSON-RPC 层错误。
fn call(dispatcher: &mut Dispatcher, auth: &str, arguments: Value) -> Value {
    call_tool(dispatcher, auth, "yeban_render_master", arguments)
}

/// 与 [`call`] 同一条管线，但返回 JSON-RPC 层错误 —— 供 schema 层先于域校验
/// 拒掉的类型非法输入使用（域内拒绝走 [`assert_domain_error`]，不要混用）。
/// 返回的第二项是 `data.detail`（点名参数的那句），没有 detail 时退回 message ——
/// ⛔ 不要断言 message 点名：schema 层 message 只有笼统的「参数非法」，点名在 detail 里。
fn call_raw_error(dispatcher: &mut Dispatcher, auth: &str, arguments: Value) -> (i64, String) {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": "yeban_render_master", "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    match (response.result, response.error) {
        (None, Some(error)) => {
            let detail = error
                .data
                .as_ref()
                .and_then(|data| data.get("detail"))
                .and_then(|detail| detail.as_str())
                .unwrap_or(&error.message)
                .to_string();
            (error.code, detail)
        }
        other => panic!("期望 JSON-RPC 层错误，实际: {other:?}"),
    }
}

/// 与 [`call`] 同一条管线，但**点名**工具（供"先经 `yeban_edit_notes` 写、再渲染"这类
/// 跨工具判据使用；本文件绝大多数判据只调 `yeban_render_master`，因此 [`call`] 不变）。
fn call_tool(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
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

/// 断言带内失败并检查错误码落在契约 enum 内。
fn assert_domain_error(value: &Value, expected: &str, context: &str) {
    assert_eq!(value["status"], "error", "{context}: {value}");
    assert_eq!(value["error"]["code"], expected, "{context}: {value}");
    assert!(
        ErrorCode::SCHEMA_CONTRACT
            .iter()
            .any(|code| code.as_str() == expected),
        "{context}: {expected} 不在契约联集里"
    );
}

/// 24-bit 小端负载 → `[-1, 1)` 浮点样本（独立解码器，不用生产代码）。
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

/// 峰值（独立实现）。
fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |acc, sample| acc.max(sample.abs()))
}

/// 两次母带样本的逐样本差（RMS / 峰值，dBFS）；逐样本全等 ⇒ `(None, None)`。
///
/// **独立实现**：`ADR-0020` 的判据用它当"工具内读数"的 oracle ——
/// 与 `domain::render::delta_levels` 同一量纲（`20·log10`，满量程 = 0 dBFS），
/// 但代码路径隔着一次真实的"静音 + 再渲染"。
fn sample_delta_dbfs(reference: &[f32], other: &[f32]) -> (Option<f64>, Option<f64>) {
    assert_eq!(reference.len(), other.len(), "两次渲染必须同样长");
    let mut sum_squares = 0.0f64;
    let mut peak = 0.0f64;
    for (baseline, other) in reference.iter().zip(other) {
        let delta = f64::from(*baseline) - f64::from(*other);
        sum_squares += delta * delta;
        peak = peak.max(delta.abs());
    }
    let to_db = |amplitude: f64| (amplitude > 0.0).then(|| 20.0 * amplitude.log10());
    if reference.is_empty() {
        return (None, None);
    }
    (
        to_db((sum_squares / reference.len() as f64).sqrt()),
        to_db(peak),
    )
}

/// 每声道 RMS（独立实现）。
fn channel_rms(samples: &[f32], channels: usize, channel: usize) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0u64;
    for (index, sample) in samples.iter().enumerate() {
        if index % channels == channel {
            sum += f64::from(*sample) * f64::from(*sample);
            count += 1;
        }
    }
    if count == 0 {
        return 0.0;
    }
    (sum / count as f64).sqrt() as f32
}

/// 判据用的**独立**时间换算：1 tick 等于多少母带帧。
///
/// 夹具固定 120 BPM / 960 PPQ / 48 kHz ⇒ `48000 * 60 / (120 * 960) = 25`。
/// 这里显式算出来（不是抄一个 25），这样换了夹具参数这条换算会跟着变。
fn frames_per_tick() -> usize {
    const SAMPLE_RATE: usize = 48_000;
    const BPM: usize = 120;
    const PPQ: usize = 960;
    SAMPLE_RATE * 60 / (BPM * PPQ)
}

/// 左声道 `[start, start + frames)` 的 RMS（帧号是**母带帧**，不是 tick）。
fn window_rms(samples: &[f32], channels: usize, start: usize, frames: usize) -> f64 {
    let available = samples.len() / channels;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for index in start..(start + frames).min(available) {
        let value = f64::from(samples[index * channels]);
        sum += value * value;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    (sum / count as f64).sqrt()
}

/// 左声道 `[start, start + frames)` 的峰值（帧号是**母带帧**）。
fn window_peak(samples: &[f32], channels: usize, start: usize, frames: usize) -> f32 {
    let available = samples.len() / channels;
    let mut peak = 0.0f32;
    for index in start..(start + frames).min(available) {
        peak = peak.max(samples[index * channels].abs());
    }
    peak
}

/// **独立**的头部长度预言（规范常量手算，不用生产代码的 `header_bytes()`）。
///
/// `RIFF`/`RF64`/`BW64` 前缀 12 字节（fourcc + 长度 + `WAVE`）；
/// RF64/BW64 多一个 `ds64`（8 + 28）；双声道 24-bit 用 16 字节 `fmt `（8 + 16）；
/// `bext` = 8 + 602 + coding history；`data` chunk 头 8 字节。
fn expected_header_bytes(container: &str, coding_history_len: usize) -> usize {
    let prefix = 12;
    let ds64 = if container == "RIFF" { 0 } else { 8 + 28 };
    let fmt = 8 + 16;
    let bext_payload = BEXT_FIXED_LEN + coding_history_len;
    let bext = 8 + bext_payload + (bext_payload % 2);
    let data_header = 8;
    prefix + ds64 + fmt + bext + data_header
}

/// 读回产物并核对"头 + 帧×声道×位深/8"的自洽性，返回解码后的样本。
fn verify_file_shape(result: &Value, path: &Path) -> Vec<f32> {
    let data = &result["data"];
    let bytes = fs::read(path).expect("产物必须存在");
    assert_eq!(
        bytes.len(),
        usize::try_from(data["bytes"].as_u64().expect("bytes")).expect("合理尺寸"),
        "响应里的 bytes 必须等于磁盘字节数"
    );
    let parsed = parse_container(&bytes).expect("产物必须是合法 WAVE 容器");
    let payload_len = parsed.data.len();
    let frames = usize::try_from(data["frames"].as_u64().expect("frames")).expect("合理帧数");
    let channels = usize::try_from(data["channels"].as_u64().expect("channels")).expect("声道");
    let bits = usize::try_from(data["bitDepth"].as_u64().expect("bitDepth")).expect("位深");
    assert_eq!(
        payload_len,
        frames * channels * bits / 8,
        "负载长度必须自洽"
    );
    assert_eq!(
        payload_len,
        usize::try_from(data["payloadBytes"].as_u64().expect("payloadBytes")).expect("尺寸")
    );
    assert_eq!(parsed.sizes.sample_count, frames as u64, "ds64/RF64 帧数");
    assert_eq!(usize::from(parsed.format.channels), channels);
    assert_eq!(
        parsed.format.sample_rate,
        data["sampleRate"].as_u64().unwrap_or(0) as u32
    );
    assert_eq!(usize::from(parsed.format.bits_per_sample), bits);
    assert!(!parsed.format.is_float, "母带是整数 PCM");
    // 文件总长度 == 独立算出的头 + 负载(+偶数补位)。
    let container = data["container"].as_str().expect("container");
    let coding_history = data["bwf"]["codingHistory"]
        .as_str()
        .expect("codingHistory");
    let header = expected_header_bytes(container, coding_history.len());
    assert_eq!(
        header,
        usize::try_from(data["headerBytes"].as_u64().expect("headerBytes")).expect("尺寸"),
        "响应的 headerBytes 必须等于独立手算的头部长度"
    );
    assert_eq!(
        bytes.len(),
        header + payload_len + (payload_len % 2),
        "文件字节数必须 == 头 + 帧×声道×位深/8 (+补位)"
    );
    // bext 必须携带工程 ULID（ARCH-FMT-001 的映射）。
    let bext = parsed.bext.expect("必须写 bext");
    assert_eq!(bext.originator_reference, id(999).to_canonical_string());
    assert_eq!(bext.originator, "Yeban DAW");
    assert_eq!(bext.coding_history, coding_history);
    decode_i24(&bytes[parsed.data.clone()])
}

// ---------------------------------------------------------------------------
// 判据 1 / 12：尺寸自洽 + 实测数字
// ---------------------------------------------------------------------------

#[test]
fn one_second_of_stereo_master_is_header_plus_frames_times_channels_times_depth() {
    let scratch = Scratch::new("size");
    let spec = Spec::default();
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(result["status"], "success", "{result}");
    let data = &result["data"];
    // 120 BPM / 960 PPQ / 1920 tick == 恰好 1 秒 @ 48 kHz。
    assert_eq!(data["frames"], 48_000);
    assert_eq!(data["channels"], 2);
    assert_eq!(data["bitDepth"], 24);
    assert_eq!(data["container"], "RIFF");
    assert_eq!(data["blocks"], 375, "48000 / 128");
    assert_eq!(data["durationSeconds"], 1.0);
    assert_eq!(
        data["latencySource"],
        "DeviceDefinition::latency_samples (track_latencies)"
    );
    assert_eq!(data["atomic"], true);
    let samples = verify_file_shape(&result, &out);
    assert_eq!(samples.len(), 48_000 * 2);
    assert_eq!(
        data["sha256"].as_str().expect("sha256").len(),
        64,
        "整份文件的 SHA-256 (十六进制)"
    );
    assert_eq!(
        data["masterDigest"].as_str().expect("masterDigest").len(),
        64,
        "母带样本的位级 SHA-256"
    );
    assert_eq!(entries(&scratch.dir), vec!["master.wav"], "不许有临时残留");
}

// ---------------------------------------------------------------------------
// 判据 2：确定性
// ---------------------------------------------------------------------------

#[test]
fn two_renders_of_the_same_project_are_byte_identical() {
    let scratch = Scratch::new("determinism");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let first_path = scratch.join("a.wav");
    let second_path = scratch.join("b.wav");
    let first = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": first_path.display().to_string()}),
    );
    let second = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": second_path.display().to_string()}),
    );
    assert_eq!(first["status"], "success", "{first}");
    assert_eq!(second["status"], "success", "{second}");
    let a = fs::read(&first_path).expect("产物 a");
    let b = fs::read(&second_path).expect("产物 b");
    assert_eq!(a, b, "同一工程两次渲染必须逐字节相同");
    assert_eq!(first["data"]["sha256"], second["data"]["sha256"]);
    assert_eq!(
        first["data"]["masterDigest"],
        second["data"]["masterDigest"]
    );
    assert_eq!(first["data"]["frames"], second["data"]["frames"]);

    // **交叉机位对齐（钉死的常量）**: 夹具完全确定（固定 ULID、固定 `rng_seed`、
    // 固定注入时钟、无熵源），因此母带样本摘要与文件摘要都必须是**固定常量**。
    // 这条判据同时是 L1 位级一致 [ARCH-DET-002] 的可比形式:
    // 若它变红, 要么夹具漂了, 要么合成/抖动路径引入了平台相关行为 —— 两种都必须查。
    assert_eq!(
        first["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "母带样本的位级摘要必须逐位固定"
    );
    assert_eq!(
        first["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "RIFF 文件字节的 SHA-256 必须逐位固定"
    );
}

// ---------------------------------------------------------------------------
// ⭐ 判据 2c（`#252`）：显式帧数 / 时长
// ---------------------------------------------------------------------------

/// ⭐ `#252` 判据 1（**缺省不变**）：先不给新实参（按工程末端推导 = 48 000 帧），
/// 再显式给 `frames: 48000` ⇒ 整文件 `sha256` 与 `masterDigest` **逐位相同**，且
/// 两者都等于**加这个实参之前**钉死的常量。
///
/// 为什么这是"零默认改动"的硬证据：常量 [`DEFAULT_MASTER_DIGEST`] /
/// [`DEFAULT_MASTER_SHA256`] 是修改前就存在的；本判据同时证明"缺省路径没变"与
/// "显式帧数只改长度、不改算出来的样本"。
#[test]
fn the_default_rendering_path_stays_bit_identical_with_an_explicit_frame_count() {
    let scratch = Scratch::new("explicit-frames-default");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let legacy = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(legacy["status"], "success", "{legacy}");
    assert_eq!(legacy["data"]["frames"], 48_000);
    assert_eq!(legacy["data"]["request"]["frames"], Value::Null);
    assert_eq!(legacy["data"]["request"]["framesSource"], "projectEnd");
    assert_eq!(legacy["data"]["masterDigest"], DEFAULT_MASTER_DIGEST);
    assert_eq!(legacy["data"]["sha256"], DEFAULT_MASTER_SHA256);

    // 同一个输出路径 + 显式帧数 = 工程末端推导出的同一个数。
    let explicit = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "frames": 48_000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(explicit["status"], "success", "{explicit}");
    assert_eq!(explicit["data"]["frames"], 48_000);
    assert_eq!(explicit["data"]["request"]["frames"], 48_000);
    assert_eq!(explicit["data"]["request"]["framesSource"], "frames");
    assert_eq!(
        explicit["data"]["sha256"], legacy["data"]["sha256"],
        "显式帧数等于工程末端时, 整文件必须逐字节相同"
    );
    assert_eq!(
        explicit["data"]["masterDigest"], legacy["data"]["masterDigest"],
        "显式帧数等于工程末端时, 母带样本必须逐位相同"
    );
    assert_eq!(entries(&scratch.dir), vec!["master.wav"]);
}

/// ⭐ `#252` 判据 3（**帧数真的生效**）：不同 `frames` ⇒ 输出长度不同、摘要不同；
/// `durationSeconds` 与 `frames` 两条入口在同一个采样率下**等价**（同一份摘要）。
#[test]
fn an_explicit_frame_count_really_sets_the_output_length() {
    let scratch = Scratch::new("explicit-frames-effect");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let short_path = scratch.join("short.wav");
    let short = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "frames": 24_000,
            "path": short_path.display().to_string(),
        }),
    );
    assert_eq!(short["status"], "success", "{short}");
    assert_eq!(short["data"]["frames"], 24_000, "显式帧数必须真的生效");
    assert_eq!(short["data"]["durationSeconds"], 0.5);
    let samples = verify_file_shape(&short, &short_path);
    assert_eq!(samples.len(), 24_000 * 2, "负载必须缩短到 24 000 帧");

    // 秒数入口：0.5 s × 48 kHz = 24 000 帧 ⇒ 与上面**同一份**母带样本。
    let seconds_path = scratch.join("seconds.wav");
    let by_seconds = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "durationSeconds": 0.5,
            "path": seconds_path.display().to_string(),
        }),
    );
    assert_eq!(by_seconds["status"], "success", "{by_seconds}");
    assert_eq!(by_seconds["data"]["frames"], 24_000);
    assert_eq!(by_seconds["data"]["request"]["durationSeconds"], 0.5);
    assert_eq!(
        by_seconds["data"]["request"]["framesSource"],
        "durationSeconds"
    );
    assert_eq!(
        by_seconds["data"]["masterDigest"], short["data"]["masterDigest"],
        "两条入口指向同一个帧数时必须产出同一份母带样本"
    );
    assert_eq!(by_seconds["data"]["sha256"], short["data"]["sha256"]);

    // 与缺省（48 000 帧）比：长度、字节数、摘要都必须不同。
    let default = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "dryRun": true}),
    );
    assert_eq!(default["data"]["preview"]["wouldWrite"]["frames"], 48_000);
    assert_ne!(default["data"]["frames"], short["data"]["frames"]);
    assert_ne!(default["data"]["bytes"], short["data"]["bytes"]);
    assert_ne!(
        default["data"]["masterDigest"], short["data"]["masterDigest"],
        "长度不同 ⇒ 样本流不同 ⇒ 摘要必须不同"
    );
}

/// ⭐ `#252` 判据 4（**非法输入被拒**）：0 帧 / 超上限 / 两个都给且冲突 ⇒ 显式错误，
/// 且**一个文件都不写**（连临时文件都没有）。`dryRun` 也走同一条校验。
#[test]
fn illegal_explicit_frames_are_refused_without_writing_a_file() {
    let scratch = Scratch::new("explicit-frames-illegal");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let path = out.display().to_string();

    let zero = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "frames": 0, "path": path}),
    );
    assert_domain_error(&zero, "INVALID_PARAMETER_RANGE", "frames = 0");
    assert!(
        format!("{zero}").contains("`frames` 必须是 > 0 的整数"),
        "报文必须点名 `frames`: {zero}"
    );

    let over = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "frames": MAX_RENDER_FRAMES + 1,
            "path": path,
        }),
    );
    assert_domain_error(&over, "RENDER_FAILED", "frames 超上限");
    assert_eq!(over["error"]["data"]["maxFrames"], 172_800_000);

    let conflict = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "frames": 48_000,
            "durationSeconds": 0.5,
            "path": path,
        }),
    );
    assert_domain_error(&conflict, "INVALID_PARAMETER_RANGE", "两个都给且冲突");
    assert_eq!(conflict["error"]["data"]["durationFrames"], 24_000.0);
    assert_eq!(conflict["error"]["data"]["frames"], 48_000);

    // `dryRun` 也拒绝（同一条 `validate`），且同样不落盘。
    let dry = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "frames": 0,
            "dryRun": true,
        }),
    );
    assert_domain_error(&dry, "INVALID_PARAMETER_RANGE", "dryRun + frames = 0");
    assert!(
        entries(&scratch.dir).is_empty(),
        "被拒绝的渲染不得留下任何文件: {:?}",
        entries(&scratch.dir)
    );
}

// ---------------------------------------------------------------------------
// 部分渲染（render_range：`startTick` / `endTick`）
//
// 帧换算锚点：默认夹具 120 BPM / 960 PPQ / 48 kHz ⇒ 25 帧/tick，
// 工程总长 1920 tick = 48 000 帧。
// ---------------------------------------------------------------------------

/// ⭐ 第五份报告 B-1 夹具：缺省工程（单音符从 tick 0 贯穿全程）改成
/// 音符从 `start_tick` 起、长 `duration_ticks` —— 让音符**整个落在**
/// 待测区间内（冷启动与切片在本夹具里等价，差异只可能来自定位算错）。
fn project_with_note_at(start_tick: u64, duration_ticks: u64) -> YebanProjectV1 {
    let mut proj = project(&Spec::default());
    let entry = proj.clip_pool.get_mut(&id(10)).expect("夹具片段必须在池里");
    let ClipContent::Midi { notes } = &mut entry.content else {
        panic!("夹具片段必须是 MIDI");
    };
    let note = notes.values_mut().next().expect("夹具恰好一颗音符");
    note.start_tick = start_tick;
    note.duration_ticks = duration_ticks;
    proj
}

/// ⭐ 部分渲染判据 1（**真区间渲染**，第五份报告 B-1 改版）：
/// 音符整个落在区间内时，区间产物与全程产物同区间**逐字节相同**
/// （TPDF 抖动同相位）；音符**跨过区间起点**时由内置引擎音源
/// **预滚追补** —— 区间与全程同段逐字节相同（本夹具无图内效果
/// 状态，源层一致即端到端一致），⛔ 不再是 B-1 的冷启动静音，
/// 也不是旧"先渲全程再切"的切片（成本仍是区间渲染的成本）。
/// 回执 `renderRange` 回显请求的 tick 与换算后的实际帧区间；缺省调用
/// 没有 `renderRange` 键、`request` 回显的两个 tick 是 `null`。
#[test]
fn a_middle_range_is_the_full_render_sliced_byte_for_byte() {
    let scratch = Scratch::new("render-range-middle");
    let (mut dispatcher, auth) =
        dispatcher_with(&project_with_note_at(480, 960), &scratch.join("demo.yeban"));
    let full_path = scratch.join("full.wav");
    let range_path = scratch.join("range.wav");

    let full = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": full_path.display().to_string()}),
    );
    assert_eq!(full["status"], "success", "{full}");
    assert_eq!(full["data"]["frames"], 48_000);
    assert!(
        full["data"].get("renderRange").is_none(),
        "缺省响应不得出现 renderRange: {full}"
    );
    assert_eq!(full["data"]["request"]["startTick"], Value::Null);
    assert_eq!(full["data"]["request"]["endTick"], Value::Null);
    let full_samples = verify_file_shape(&full, &full_path);
    let full_bytes = fs::read(&full_path).expect("全程产物");
    let full_header =
        usize::try_from(full["data"]["headerBytes"].as_u64().expect("headerBytes")).expect("尺寸");
    let full_payload = &full_bytes[full_header..full_header + 48_000 * 6];

    let ranged = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000,
            "startTick": 480, "endTick": 1440,
            "path": range_path.display().to_string(),
        }),
    );
    assert_eq!(ranged["status"], "success", "{ranged}");
    assert_eq!(ranged["data"]["frames"], 24_000);
    assert_eq!(ranged["data"]["durationSeconds"], 0.5);
    let range = &ranged["data"]["renderRange"];
    assert_eq!(range["startTick"], 480);
    assert_eq!(range["endTick"], 1440);
    assert_eq!(range["startFrame"], 12_000);
    assert_eq!(range["endFrame"], 36_000);
    assert_eq!(range["frames"], 24_000);
    assert_eq!(range["fullFrames"], 48_000);
    assert_eq!(ranged["data"]["request"]["startTick"], 480);
    assert_eq!(ranged["data"]["request"]["endTick"], 1440);
    let range_samples = verify_file_shape(&ranged, &range_path);
    // 解码样本逐个相同：区间 = 全程的帧 [12000, 36000) = 交错样本 [24000, 72000)。
    assert_eq!(range_samples, full_samples[24_000..72_000]);
    // 负载字节逐字节相同（24-bit 立体声 = 6 字节/帧；两份文件的头长相同）。
    let range_bytes = fs::read(&range_path).expect("区间产物");
    let header = usize::try_from(ranged["data"]["headerBytes"].as_u64().expect("headerBytes"))
        .expect("尺寸");
    assert_eq!(header, full_header, "区间产物的头长必须与全程相同");
    let payload = usize::try_from(
        ranged["data"]["payloadBytes"]
            .as_u64()
            .expect("payloadBytes"),
    )
    .expect("尺寸");
    assert_eq!(payload, 24_000 * 6);
    assert_eq!(
        &range_bytes[header..header + payload],
        &full_payload[12_000 * 6..36_000 * 6],
        "区间负载必须与全程产物同区间逐字节相同（抖动同相位）"
    );
    // 统计只算区间：区间峰值（浮点域）≈ 全程解码样本在该窗口的峰值（量化误差内），
    // 且小于全程峰值（起始处的起音不在窗口内）。
    let window = window_peak(&full_samples, 2, 12_000, 24_000);
    let ranged_peak = ranged["data"]["peak"]["after"].as_f64().expect("区间峰值");
    assert!(
        (ranged_peak - f64::from(window)).abs() < 1e-5,
        "区间峰值 {ranged_peak} 必须 ≈ 窗口峰值 {window}"
    );
    // `dryRun` 预览同一口径：帧数与 renderRange 都是区间的。
    let preview = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000,
            "startTick": 480, "endTick": 1440, "dryRun": true,
        }),
    );
    let preview = &preview["data"]["preview"];
    assert_eq!(preview["frames"], 24_000);
    assert_eq!(preview["wouldWrite"]["frames"], 24_000);
    assert_eq!(preview["renderRange"]["frames"], 24_000);

    // ⭐ 跨起点追补：缺省夹具的音符从 tick 0 贯穿全程（跨过区间起点
    // 480）⇒ 内置引擎音源预滚追补，区间产物与全程同段逐样本相同。
    // 修复前这条钉的是相反语义（音符被过滤 ⇒ 区间浮点域峰值 = 0、
    // 整段静音，试听与成品不是同一个声音）；现在钉追补后的等值。
    let (mut cold_dispatcher, cold_auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("cold.yeban"));
    let cold_full_path = scratch.join("cold-full.wav");
    let cold_full = call(
        &mut cold_dispatcher,
        &cold_auth,
        json!({"format": "wav", "sampleRate": 48000, "path": cold_full_path.display().to_string()}),
    );
    assert_eq!(cold_full["status"], "success", "{cold_full}");
    let cold_full_samples = verify_file_shape(&cold_full, &cold_full_path);
    let cold_path = scratch.join("cold.wav");
    let cold = call(
        &mut cold_dispatcher,
        &cold_auth,
        json!({
            "format": "wav", "sampleRate": 48000,
            "startTick": 480, "endTick": 1440,
            "path": cold_path.display().to_string(),
        }),
    );
    assert_eq!(cold["status"], "success", "{cold}");
    assert_eq!(cold["data"]["frames"], 24_000);
    let cold_samples = verify_file_shape(&cold, &cold_path);
    assert_eq!(
        cold_samples,
        cold_full_samples[24_000..72_000],
        "跨起点的音符经预滚追补后, 区间必须与全程同段逐样本相同"
    );
    assert!(
        cold["data"]["peak"]["after"].as_f64().expect("区间峰值") > 0.0,
        "追补后区间不得为静音（浮点域）: {cold}"
    );
    assert!(
        cold["data"]["renderRange"]["coldStart"]
            .as_str()
            .expect("coldStart 必须是字符串")
            .contains("预滚追补"),
        "回执必须写明跨起点音符的追补语义: {}",
        cold["data"]["renderRange"]
    );
}

/// ⭐ 部分渲染判据 2（**只给一端**）：另一端取工程首/尾；音符落在区间内时产物是全程的原样切片。
#[test]
fn a_range_with_only_one_end_uses_the_project_edge_for_the_other() {
    let scratch = Scratch::new("render-range-one-end");
    // ⭐ B-1：尾段夹具的音符整个落在 [960, 1920) 内（冷启动与切片等价）。
    let (mut dispatcher, auth) =
        dispatcher_with(&project_with_note_at(960, 960), &scratch.join("demo.yeban"));
    let full_path = scratch.join("full.wav");
    let full = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": full_path.display().to_string()}),
    );
    assert_eq!(full["status"], "success", "{full}");
    let full_samples = verify_file_shape(&full, &full_path);

    // 只给起点 ⇒ 渲到工程尾。
    let tail_path = scratch.join("tail.wav");
    let tail = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000, "startTick": 960,
            "path": tail_path.display().to_string(),
        }),
    );
    assert_eq!(tail["status"], "success", "{tail}");
    assert_eq!(tail["data"]["frames"], 24_000);
    let range = &tail["data"]["renderRange"];
    assert_eq!(range["startTick"], 960);
    assert_eq!(range["endTick"], Value::Null);
    assert_eq!(range["startFrame"], 24_000);
    assert_eq!(range["endFrame"], 48_000);
    let tail_samples = verify_file_shape(&tail, &tail_path);
    assert_eq!(tail_samples, full_samples[48_000..96_000]);

    // 只给终点 ⇒ 从 0 渲（起点 0 ⇒ 不 seek，与全程切片逐字节相同）。
    let (mut head_dispatcher, head_auth) =
        dispatcher_with(&project_with_note_at(0, 960), &scratch.join("head.yeban"));
    let head_full_path = scratch.join("head-full.wav");
    let head_full = call(
        &mut head_dispatcher,
        &head_auth,
        json!({"format": "wav", "sampleRate": 48000, "path": head_full_path.display().to_string()}),
    );
    assert_eq!(head_full["status"], "success", "{head_full}");
    let head_full_samples = verify_file_shape(&head_full, &head_full_path);
    let head_path = scratch.join("head.wav");
    let head = call(
        &mut head_dispatcher,
        &head_auth,
        json!({
            "format": "wav", "sampleRate": 48000, "endTick": 960,
            "path": head_path.display().to_string(),
        }),
    );
    assert_eq!(head["status"], "success", "{head}");
    assert_eq!(head["data"]["frames"], 24_000);
    let range = &head["data"]["renderRange"];
    assert_eq!(range["startTick"], Value::Null);
    assert_eq!(range["endTick"], 960);
    assert_eq!(range["startFrame"], 0);
    assert_eq!(range["endFrame"], 24_000);
    let head_samples = verify_file_shape(&head, &head_path);
    assert_eq!(head_samples, head_full_samples[..48_000]);
}

/// ⭐ 部分渲染判据 3（**非法区间被拒且不落盘**）：参数层拒形状与顺序错误，
/// 渲染层拒换算后为空 / 超出全程；任何一种都不得留下文件。
#[test]
fn illegal_ranges_are_refused_without_writing_a_file() {
    let scratch = Scratch::new("render-range-illegal");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let path = out.display().to_string();

    // 参数层：起点不小于终点（逆序与零长）。
    for (arguments, label) in [
        (
            json!({"startTick": 1440, "endTick": 480}),
            "startTick > endTick",
        ),
        (
            json!({"startTick": 960, "endTick": 960}),
            "startTick == endTick",
        ),
        (json!({"startTick": -1}), "负数 startTick"),
        (
            json!({"contributions": true, "startTick": 480}),
            "与 contributions 同给",
        ),
    ] {
        let mut full_arguments = json!({"format": "wav", "sampleRate": 48000, "path": path});
        full_arguments
            .as_object_mut()
            .expect("对象")
            .extend(arguments.as_object().expect("对象").clone());
        let refused = call(&mut dispatcher, &auth, full_arguments);
        assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", label);
    }

    // 渲染层：终点换算成帧后超出工程总长（1921 tick ⇒ 48 025 帧 > 48 000）。
    let beyond = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000, "endTick": 1921, "path": path,
        }),
    );
    assert_domain_error(&beyond, "RENDER_FAILED", "endTick 超出工程总长");
    assert_eq!(beyond["error"]["data"]["endFrame"], 48_025);
    assert_eq!(beyond["error"]["data"]["fullFrames"], 48_000);
    assert_eq!(beyond["error"]["data"]["endTick"], 1921);

    // 渲染层：起点恰好落在工程末端 ⇒ 换算后区间为空。
    let empty = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000, "startTick": 1920, "path": path,
        }),
    );
    assert_domain_error(&empty, "RENDER_FAILED", "起点在工程末端");

    assert!(
        entries(&scratch.dir).is_empty(),
        "被拒绝的区间渲染不得留下任何文件: {:?}",
        entries(&scratch.dir)
    );
}

/// 前半静、后半响的工程（响度顺序判据专用）：轨 B（音量 −10 dB）在 0..1920
/// tick 放一个力度 100 的音符；轨 A（音量 0 dB）在 1920..3840 tick 放同一个
/// 音符。区间取**前半** [0, 1920)。工程总长 3840 tick = 96 000 帧。
///
/// 两条实测教训决定了这个形状：
/// - 用**轨音量**造响度差而不用力度：合成器的力度→真峰值几乎平坦（力度 16
///   的音符真峰值仍有 −5.3 dBTP），靠力度差造出的区间需要 +14.9 dB 增益、
///   必然被 −1 dBTP 真峰值上限绑定 —— 判据就测成了上限让步而不是施加顺序。
///   轨音量是纯增益：两半的响度差 ≈ 峰值差 ≈ 10 dB，区间需要的增益
///   （≈ 10 − 3.01 ≈ 7 dB）小于上限放行量（≈ 10 + 1.2 ≈ 11 dB），不绑定；
/// - 静半段必须在**前**：响音符的释放尾音不随轨音量缩放（实测尾音在后半段
///   仍有 −5.24 dBTP），若静半段在后，它的真峰值会被尾音顶住、增益照样被
///   上限绑定。区间在响音符开始之前 ⇒ 尾音一帧都进不了区间。
fn loud_then_quiet_project() -> YebanProjectV1 {
    let mut project = project(&Spec {
        end_tick: 1_920,
        velocity: 100,
        ..Spec::default()
    });
    // 轨 A（夹具自带，0 dB）：把它的摆放从 0..1920 挪到 1920..3840（响半段）。
    let lead = id(2);
    let lead_placement = id(20);
    project
        .tracks
        .get_mut(&lead)
        .expect("夹具轨必须在")
        .clips
        .get_mut(&lead_placement)
        .expect("夹具摆放必须在")
        .start_tick = 1_920;
    let quiet_track = id(3);
    let quiet_clip = id(11);
    let quiet_placement = id(21);
    let quiet_note = id(31);
    let quiet_edge = id(41);
    let master = project.master_bus_track_id;
    let mut notes = BTreeMap::new();
    notes.insert(
        quiet_note,
        MidiNote {
            velocity: 100,
            // 音符时间是片段本地坐标：起点 0、时长 1920（摆放负责挪到后半段）。
            ..MidiNote::new(quiet_note, 0, 69, 1_920)
        },
    );
    project.clip_pool.insert(
        quiet_clip,
        ClipPoolEntry {
            id: quiet_clip,
            name: "QuietClip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let mut track = TrackV3 {
        id: quiet_track,
        name: "Quiet".to_owned(),
        kind: TrackKind::Midi,
        volume_db: -10.0,
        ..TrackV3::default()
    };
    track.clips.insert(
        quiet_placement,
        ClipPlacement {
            id: quiet_placement,
            clip_id: quiet_clip,
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.insert(quiet_track, track);
    project.routing_graph.nodes.push(quiet_track);
    project.routing_graph.edges.insert(
        quiet_edge,
        RoutingEdge {
            id: quiet_edge,
            source_node: quiet_track,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.validate().expect("夹具工程必须合法");
    project
}

/// ⭐ 部分渲染判据 4（**响度施加于区间：先切后施加**）：目标取全程实测响度。
/// 若增益施加于全程（增益 ≈ 0），静半段的区间复测必不达标 ⇒ 本判据变红；
/// 施加于区间 ⇒ `pass`，且增益 ≈ 全程与区间的响度差、施加前读数 == 区间自测。
#[test]
fn the_loudness_target_applies_to_the_slice_not_the_full_mix() {
    let scratch = Scratch::new("render-range-loudness");
    let (mut dispatcher, auth) =
        dispatcher_with(&loud_then_quiet_project(), &scratch.join("demo.yeban"));
    let path = |name: &str| scratch.join(name).display().to_string();

    // 全程实测响度（无目标，只测）。
    let full = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": path("full.wav")}),
    );
    assert_eq!(full["status"], "success", "{full}");
    assert_eq!(full["data"]["frames"], 96_000);
    let full_lufs = full["data"]["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("全程响度可测");

    // 前半（静的那半）单独渲：响度必须明显低于全程（夹具的前提，先验明）。
    let quiet = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000,
            "startTick": 0, "endTick": 1920, "path": path("quiet.wav"),
        }),
    );
    assert_eq!(quiet["status"], "success", "{quiet}");
    assert_eq!(quiet["data"]["frames"], 48_000);
    let quiet_lufs = quiet["data"]["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("区间响度可测");
    assert!(
        quiet_lufs < full_lufs - 2.0,
        "静半段响度 {quiet_lufs} 必须明显低于全程 {full_lufs}（夹具前提）"
    );

    // 对照：全程 + targetLufs = 全程实测 ⇒ 已达标，增益 ≈ 0。
    let control = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000,
            "targetLufs": full_lufs, "path": path("control.wav"),
        }),
    );
    assert_eq!(control["status"], "success", "{control}");
    let control_gain = control["data"]["loudness"]["appliedGainDb"]
        .as_f64()
        .expect("对照增益");
    assert!(
        control_gain.abs() < 0.05,
        "全程已达标时增益应 ≈ 0, 实际 {control_gain}"
    );

    // 区间 + 同一个目标：施加于区间才可能达标。
    let ranged = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000,
            "startTick": 0, "endTick": 1920,
            "targetLufs": full_lufs, "path": path("ranged.wav"),
        }),
    );
    assert_eq!(
        ranged["status"], "success",
        "区间响度施加必须达标: {ranged}"
    );
    assert_eq!(ranged["data"]["frames"], 48_000);
    assert_eq!(ranged["data"]["loudness"]["verdict"], "pass");
    let gain = ranged["data"]["loudness"]["appliedGainDb"]
        .as_f64()
        .expect("区间施加增益");
    let expected = full_lufs - quiet_lufs;
    assert!(
        (gain - expected).abs() < 0.6,
        "区间增益 {gain} 必须 ≈ 全程与区间的响度差 {expected}（施加于区间，不是全程）"
    );
    let before = ranged["data"]["loudness"]["beforeGainLufs"]
        .as_f64()
        .expect("施加前读数");
    assert!(
        (before - quiet_lufs).abs() < 0.3,
        "施加前测的必须是区间本身: {before} vs 区间自测 {quiet_lufs}"
    );
}

/// 审评 2026-10-31（P1-1）判据：`threads` 的值域护栏与逐字节等价 ——
/// 0 / 负数 / 字符串 / 非整数 ⇒ `INVALID_PARAMETER_RANGE` 且不落盘；
/// `threads: 4` 的产物摘要与文件字节与缺省渲染逐位相同，且 `data.request.threads` 如实回显。
#[test]
fn threads_param_is_guarded_and_changes_only_time_not_bytes() {
    let scratch = Scratch::new("threads-param");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let out = scratch.join("never.wav");
    let path = out.display().to_string();

    // 整数越界（0 / 负数）走域校验：带内 INVALID_PARAMETER_RANGE。
    for (threads, label) in [(json!(0), "threads = 0"), (json!(-1), "threads = -1")] {
        let refused = call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "threads": threads, "path": path}),
        );
        assert_domain_error(&refused, "INVALID_PARAMETER_RANGE", label);
        assert!(
            format!("{refused}").contains("`threads`"),
            "报文必须点名 `threads`: {refused}"
        );
    }
    // 类型非法（字符串 / 非整数）走 schema 层，先于域校验被拒：JSON-RPC -32602。
    // ⛔ 不要把这两类也断言成带内 INVALID_PARAMETER_RANGE —— 层级不同，混写必红。
    for (threads, label) in [
        (json!("4"), "threads 是字符串"),
        (json!(1.5), "threads 是非整数"),
    ] {
        let (code, detail) = call_raw_error(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "threads": threads, "path": path}),
        );
        assert_eq!(code, -32602, "{label}: 类型非法必须走 schema 层 -32602");
        assert!(
            detail.contains("`threads`"),
            "{label}: detail 必须点名 `threads`: {detail}"
        );
    }
    assert!(
        entries(&scratch.dir).is_empty(),
        "被拒绝的渲染不得留下任何文件: {:?}",
        entries(&scratch.dir)
    );

    // 缺省 vs threads = 4：摘要与文件字节逐位相同；回显如实（null vs 4）。
    let default_out = scratch.join("default.wav");
    let default_path = default_out.display().to_string();
    let default = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": default_path}),
    );
    assert!(
        default.get("error").is_none(),
        "缺省渲染必须成功: {default}"
    );
    assert_eq!(
        default["data"]["request"]["threads"],
        Value::Null,
        "缺省的 `data.request.threads` 回显必须是 null"
    );
    let threaded_out = scratch.join("threaded.wav");
    let threaded_path = threaded_out.display().to_string();
    let threaded = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "threads": 4, "path": threaded_path}),
    );
    assert!(
        threaded.get("error").is_none(),
        "threads = 4 渲染必须成功: {threaded}"
    );
    assert_eq!(
        threaded["data"]["request"]["threads"], 4,
        "`data.request.threads` 必须回显请求值 4"
    );
    assert_eq!(
        threaded["data"]["masterDigest"], default["data"]["masterDigest"],
        "threads = 4 的母带摘要必须与缺省渲染相同"
    );
    assert_eq!(
        std::fs::read(&threaded_out).expect("读并行档"),
        std::fs::read(&default_out).expect("读缺省档"),
        "threads = 4 的文件字节必须与缺省渲染逐位相同"
    );
}

// ---------------------------------------------------------------------------
// 判据 2b：墙钟只进报文（`renderedAtUnixMs`），⛔ 不进文件字节（#214）
// ---------------------------------------------------------------------------

/// `#214` 的**结论判据**：换注入时钟（`Domain::set_now_ms`；夹具固定注入
/// `1_760_000_000_000`）⇒ 报文 `renderedAtUnixMs` 跟着变，**文件字节一位不变**。
///
/// 修前行为（`#209` 实测）：BWF 的 `OriginationDate` / `OriginationTime` 取自这个
/// 墙钟 ⇒ 同一命令跑两次、两次落在不同的秒 ⇒ 整文件 `sha256` 不同（`masterDigest`
/// 却相同，因为 PCM 没变）。修后两条戳取自工程创建时刻
/// （[`FIXTURE_CREATED_AT_MS`]），墙钟只进报文。
///
/// 为什么单列：`renderedAtUnixMs` **不进文件字节** ⇒ 把它写死成 `0` 全仓没有一条
/// 判据会红；而 BWF 的两条戳现在由工程夹具 + `DEFAULT_MASTER_SHA256` 共同钉住。
#[test]
fn the_wall_clock_reaches_the_report_but_not_the_file() {
    const INJECTED_MS: u64 = 1_760_000_000_000; // 2025-10-09T08:53:20Z
    let scratch = Scratch::new("injected-clock");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    // **同一个**输出路径跑两轮：`data.request.path` 属于报文，换路径会让"只差墙钟"
    // 这条枚举变成"差在路径上"。
    let out = scratch.join("clock.wav");
    let arguments = json!({
        "format": "wav",
        "sampleRate": 48000,
        "path": out.display().to_string(),
    });

    let first = call(&mut dispatcher, &auth, arguments.clone());
    assert_eq!(first["status"], "success", "{first}");
    assert_eq!(
        first["data"]["renderedAtUnixMs"], INJECTED_MS,
        "报文必须带上注入时钟: {first}"
    );
    // 两条 ASCII 戳来自**工程**（`1_700_000_000_000` = 2023-11-14T22:13:20Z），
    // 与注入的墙钟（2025-10-09T08:53:20Z）刻意不同 ⇒ 来源可区分。
    assert_eq!(first["data"]["bwf"]["originationDate"], "2023-11-14");
    assert_eq!(first["data"]["bwf"]["originationTime"], "22:13:20");
    let first_bytes = fs::read(&out).expect("第一轮产物");

    // 换一个注入时钟（+1 天 +1 秒 ⇒ 修前这会让两条 BWF 戳都变）。
    const SHIFTED_MS: u64 = INJECTED_MS + 86_401_000; // 2025-10-10T08:53:21Z
    dispatcher.domain_mut().set_now_ms(SHIFTED_MS);
    let second = call(&mut dispatcher, &auth, arguments);
    assert_eq!(second["status"], "success", "{second}");
    assert_eq!(second["data"]["renderedAtUnixMs"], SHIFTED_MS);
    assert_eq!(second["data"]["bwf"]["originationDate"], "2023-11-14");
    assert_eq!(second["data"]["bwf"]["originationTime"], "22:13:20");

    /// 两份 JSON 对象里**取值不同**的键（排序后）。
    fn changed_keys(left: &Value, right: &Value) -> Vec<String> {
        let left = left.as_object().expect("左值是对象");
        let right = right.as_object().expect("右值是对象");
        let mut keys: Vec<String> = left
            .keys()
            .chain(right.keys())
            .filter(|key| left.get(*key) != right.get(*key))
            .cloned()
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    // 机械枚举: `data` 里**恰好**一个顶层键随注入时钟变 —— `renderedAtUnixMs`。
    // 修前 `sha256` 与 `bwf` 也会出现在这里（`#214` 的缺陷本体）。
    let top_changed = changed_keys(&first["data"], &second["data"]);
    assert_eq!(
        top_changed,
        vec!["renderedAtUnixMs".to_owned()],
        "换注入时钟只许改报文里的墙钟读数, 实际 {top_changed:?}"
    );
    // BWF 的两条 ASCII 戳**不**随墙钟变。
    assert_eq!(
        changed_keys(&first["data"]["bwf"], &second["data"]["bwf"]),
        Vec::<String>::new(),
        "BWF 的两条戳不许跟着墙钟走"
    );
    // 墙钟**不许**碰音频，也不许碰文件字节：母带摘要、帧数、容器长度、整文件都相同。
    assert_eq!(
        second["data"]["masterDigest"],
        first["data"]["masterDigest"]
    );
    assert_eq!(second["data"]["frames"], first["data"]["frames"]);
    assert_eq!(second["data"]["bytes"], first["data"]["bytes"]);
    assert_eq!(second["data"]["sha256"], first["data"]["sha256"]);
    let second_bytes = fs::read(&out).expect("第二轮产物");
    assert_eq!(
        second_bytes, first_bytes,
        "换墙钟不许改动产物的任何一个字节（#214 的缺陷就是这一条为假）"
    );
}

// ---------------------------------------------------------------------------
// 判据 2c：分离读数 —— chunk 表（#214 判据 1 / 2 / 3）
// ---------------------------------------------------------------------------

/// 两次渲染（墙钟相差一天一秒）的 **chunk 表**逐项相同、`data` 载荷逐字节相同、
/// 整文件 `sha256` 相同。
///
/// 为什么先分离再修：`#209` 的读数只有"整文件 `sha256` 不同 + `masterDigest` 相同"，
/// 这留下两种可能 —— ① PCM 真的变了（抖动 / 未初始化缓冲），② 只有封装里的时间戳
/// 变了。逐 chunk 的读数把两者分开。**修前实测**（同一条命令、两次进程）：
/// `fmt ` 16 B 相同；`data` 540000 B 相同（`sha256 = 73092e20ada70c6f…`）；
/// `bext` 641 B **不同**，且只有负载偏移 337（= `OriginationTime` 的秒个位）
/// 这 1 个字节在动（`'4'` → `'7'`）。⇒ PCM 没有差异，缺陷只在封装。
///
/// 本判据钉住修后的读数：**三个 chunk 全部逐项相同**。
#[test]
fn two_renders_under_different_wall_clocks_are_byte_identical_chunk_by_chunk() {
    const INJECTED_MS: u64 = 1_760_000_000_000; // 2025-10-09T08:53:20Z
    let scratch = Scratch::new("chunk-table");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let first_path = scratch.join("a.wav");
    let second_path = scratch.join("b.wav");
    let first = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": first_path.display().to_string()}),
    );
    assert_eq!(first["status"], "success", "{first}");
    // 墙钟跨秒（修前 `bext` 的秒个位必变）。
    dispatcher.domain_mut().set_now_ms(INJECTED_MS + 86_401_000);
    let second = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": second_path.display().to_string()}),
    );
    assert_eq!(second["status"], "success", "{second}");

    /// `(fourcc, 负载长度, 负载 SHA-256)`，按文件顺序。
    fn chunk_table(path: &Path) -> Vec<(String, usize, String)> {
        let bytes = fs::read(path).expect("读产物");
        let parsed = parse_container(&bytes).expect("产物必须是合法容器");
        parsed
            .chunks
            .iter()
            .map(|chunk| {
                let payload =
                    &bytes[chunk.payload_offset..chunk.payload_offset + chunk.payload_len];
                (
                    String::from_utf8_lossy(&chunk.fourcc).into_owned(),
                    chunk.payload_len,
                    yeban_model::AssetHash::of_bytes(payload)
                        .as_str()
                        .to_owned(),
                )
            })
            .collect()
    }

    let a = chunk_table(&first_path);
    let b = chunk_table(&second_path);
    // chunk 名字与长度：RIFF + `fmt ` + `bext` + `data`。
    assert_eq!(
        a.iter()
            .map(|(name, len, _)| (name.as_str(), *len))
            .collect::<Vec<_>>(),
        vec![
            ("fmt ", 16),
            // 39 字节 CodingHistory 是奇数 ⇒ 写入器补 1 字节 NUL 终止符并计入负载
            // （chunk 外不再有补位; 文件总长与补位位置都不变）。
            ("bext", BEXT_FIXED_LEN + 40),
            // 夹具：1 秒 @ 48 kHz × 2 声道 × 3 字节 = 288000。
            ("data", 288_000)
        ],
        "chunk 表: {a:?}"
    );
    // 整表逐项相同（名字、长度、负载摘要）⇒ `data` 相同、`bext` 也相同。
    assert_eq!(a, b, "两次渲染（墙钟不同）的 chunk 表必须逐项相同");
    assert_eq!(a[2].2, b[2].2, "`data` 载荷必须逐字节相同");
    assert_eq!(first["data"]["sha256"], second["data"]["sha256"]);
    assert_eq!(
        first["data"]["masterDigest"],
        second["data"]["masterDigest"]
    );
    // 而墙钟确实不同 —— 否则这条判据可能只是因为两次落在同一秒而假绿。
    assert_ne!(
        first["data"]["renderedAtUnixMs"], second["data"]["renderedAtUnixMs"],
        "两次渲染的注入墙钟必须不同, 判据才有牙"
    );
}

// ---------------------------------------------------------------------------
// 判据 2d：判据不是恒真 —— 改一个音符，文件必须变
// ---------------------------------------------------------------------------

/// 同一份工程、只把**一个音符的力度**从 100 改成 101 ⇒ 文件 `sha256` 与母带
/// `masterDigest` **都必须变**，而 BWF 元数据不变（差异在 PCM 里，不在戳里）。
///
/// 为什么需要它：判据 2 / 2b / 2c 断言的是"两次渲染相同"。若文件写入被换成写常量
/// （或渲染被短路成静音），那些判据**全部仍然绿**。本判据是它们的反向对照。
#[test]
fn a_one_note_change_moves_the_file_hash() {
    let scratch = Scratch::new("one-note-change");
    let (mut base, auth) = dispatcher_with(&project(&Spec::default()), &scratch.join("base.yeban"));
    let base_path = scratch.join("base.wav");
    let plain = call(
        &mut base,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": base_path.display().to_string()}),
    );
    assert_eq!(plain["status"], "success", "{plain}");

    let varied_spec = Spec {
        velocity: 101,
        ..Spec::default()
    };
    let (mut varied, varied_auth) =
        dispatcher_with(&project(&varied_spec), &scratch.join("varied.yeban"));
    let varied_path = scratch.join("varied.wav");
    let changed = call(
        &mut varied,
        &varied_auth,
        json!({"format": "wav", "sampleRate": 48000, "path": varied_path.display().to_string()}),
    );
    assert_eq!(changed["status"], "success", "{changed}");

    assert_ne!(
        plain["data"]["sha256"], changed["data"]["sha256"],
        "改一个音符力度必须改变整文件 sha256"
    );
    assert_ne!(
        plain["data"]["masterDigest"], changed["data"]["masterDigest"],
        "改一个音符力度必须改变母带样本摘要"
    );
    assert_eq!(
        plain["data"]["bwf"], changed["data"]["bwf"],
        "差异必须在 PCM 里, 不在 BWF 元数据里"
    );
    assert_eq!(
        fs::read(&base_path).expect("base").len(),
        fs::read(&varied_path).expect("varied").len(),
        "改力度只改样本值, 不改文件长度"
    );
}

// ---------------------------------------------------------------------------
// 判据 3：归一化（含全零信号边界）
// ---------------------------------------------------------------------------

#[test]
fn normalize_hits_full_scale_and_leaves_all_zero_signal_alone() {
    let scratch = Scratch::new("normalize");
    // 低音量工程: 不归一化时峰值远小于满量程。
    let quiet = Spec {
        velocity: 8,
        volume_db: -18.0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&quiet), &scratch.join("demo.yeban"));
    let plain_path = scratch.join("plain.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": plain_path.display().to_string()}),
    );
    let before = plain["data"]["peak"]["before"]
        .as_f64()
        .expect("peak.before");
    assert!(
        before < 0.5 && before > 0.0,
        "夹具必须真的低音量, 实测 {before}"
    );
    assert_eq!(plain["data"]["normalize"]["requested"], false);
    assert_eq!(plain["data"]["normalize"]["applied"], false);

    let normalized_path = scratch.join("normalized.wav");
    let normalized = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "normalize": true,
            "path": normalized_path.display().to_string(),
        }),
    );
    assert_eq!(normalized["status"], "success", "{normalized}");
    assert_eq!(normalized["data"]["normalize"]["applied"], true);
    let after = normalized["data"]["peak"]["after"]
        .as_f64()
        .expect("peak.after");
    // 目标满量程；过采样真峰值若过冲，仍会追加 trim 把最终真峰值压回 0 dBTP。
    // ⇒ 样本峰值只保证 **≤ 1.0 + 舍入**，不保证仍精确等于 1.0。
    assert!(
        after <= 1.0 + 1.0e-6,
        "归一化后样本峰值不得超过满量程，实测 {after}"
    );
    assert!(
        after >= 0.99,
        "归一化后样本峰值必须仍贴近满量程（否则夹具/归一化失效），实测 {after}"
    );
    // 文件里的样本也真的被放大了（不是只改响应数字）。
    let samples = verify_file_shape(&normalized, &normalized_path);
    assert!(peak(&samples) > 0.99, "归一化后的产物必须接近满量程");
    assert_ne!(
        fs::read(&plain_path).expect("plain"),
        fs::read(&normalized_path).expect("normalized"),
        "归一化必须改变音频字节"
    );

    // 全零信号（力度 0）: 归一化是**恒等**, 且如实说明, 而不是"成功"。
    let silent = Spec {
        velocity: 0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&silent), &scratch.join("silent.yeban"));
    let silent_path = scratch.join("silent.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "normalize": true,
            "path": silent_path.display().to_string(),
        }),
    );
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["data"]["normalize"]["requested"], true);
    assert_eq!(
        result["data"]["normalize"]["applied"], false,
        "全零信号不归一化"
    );
    assert!(
        result["data"]["normalize"]["note"].is_string(),
        "必须给出边界说明: {result}"
    );
    assert_eq!(result["data"]["peak"]["before"], 0.0);
    assert_eq!(result["data"]["peak"]["after"], 0.0);
    let samples = verify_file_shape(&result, &silent_path);
    // 抖动是"降位深"这一步的伴生 [ARCH-FMT-001]: 全零的**浮点**母带经 TPDF 抖动后
    // 会出现 ±1 LSB 的量化噪声。这是正确的 dither 行为而不是"信号" —— 因此这里断言
    // "≤ 2 LSB", 而不是"逐样本为 0"（后者会把正确的抖动判成缺陷）。
    let lsb = 1.0f32 / 8_388_608.0;
    assert!(
        !samples.is_empty(),
        "母带必须真的有样本（否则下面那条恒真）"
    );
    assert!(
        samples
            .iter()
            .all(|sample| sample.is_finite() && sample.abs() <= 2.0 * lsb),
        "全零信号只允许出现 ≤ 1 LSB 的抖动噪声"
    );
    assert!(peak(&samples) <= 2.0 * lsb);
}

// ---------------------------------------------------------------------------
// 判据 3a：`normalize` 后的**真峰值**必须落在 0 dBTP 天花板内
// ---------------------------------------------------------------------------

/// 低音量工程把**样本峰值**推到 1.0 后，过采样真峰值会因样本间过冲大于 0 dBTP。
/// `normalize` 已主动改增益 ⇒ 它必须继续按真峰值天花板收口；⛔ 不能出现
/// `truePeakDbtp > 0`、`clippedSamples == 0`、`warnings == []` 的成功回执。
#[test]
fn normalize_caps_the_true_peak_at_or_below_zero() {
    let scratch = Scratch::new("normalize-true-peak");
    let quiet = Spec {
        velocity: 8,
        volume_db: -18.0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&quiet), &scratch.join("demo.yeban"));
    let path = scratch.join("normalized.wav");
    let normalized = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "normalize": true,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(normalized["status"], "success", "{normalized}");
    let data = &normalized["data"];
    println!(
        "### normalize 真峰值（逐字）: peak.before={} peak.after={} truePeakDbtp={} headroomDb={} clippedSamples={} warnings={}",
        data["peak"]["before"],
        data["peak"]["after"],
        data["truePeakDbtp"],
        data["headroomDb"],
        data["clippedSamples"],
        data["warnings"],
    );
    assert_eq!(
        data["normalize"]["applied"], true,
        "夹具必须真的执行归一化: {data}"
    );
    let true_peak = data["truePeakDbtp"].as_f64().expect("真峰值必须可测");
    assert!(
        true_peak <= 0.0,
        "normalize 后的真峰值必须 <= 0 dBTP，实测 {true_peak}"
    );
    assert_eq!(
        data["normalize"]["truePeakCeilingDbtp"], 0.0,
        "回执必须回显真峰值天花板: {data}"
    );
    let trim_db = data["normalize"]["truePeakTrimDb"]
        .as_f64()
        .expect("夹具必然触发追加 trim，回执必须报出");
    assert!(
        trim_db < 0.0,
        "真峰值过冲后追加的是负增益，实测 {trim_db}: {data}"
    );
    assert_eq!(
        data["clippedSamples"], 0,
        "真峰值收口后不得留下被 24-bit 量化器钳住的样本: {data}"
    );
    assert_eq!(
        data["warnings"],
        json!([]),
        "真峰值已 <= 0 时不得误报削波/真峰值警告: {data}"
    );
}

// ---------------------------------------------------------------------------
// 判据 3b：响度目标（`targetLufs`）—— 读数必须真、目标必须有牙、默认路径必须不变
// ---------------------------------------------------------------------------

/// 判据 3b-i：**不给** `targetLufs` 时也报**实测**读数，且判定是 `noTarget`。
///
/// 这是"新字段的默认路径"判据：默认响应必须已经带着响度块（否则默认路径的读数
/// 就没人测了），但**不许**有判定（`deltaLu == null`）。
#[test]
fn loudness_reading_is_reported_on_the_default_path_without_a_target() {
    let scratch = Scratch::new("loudness-default");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "dryRun": true}),
    );
    assert_eq!(result["status"], "success", "{result}");
    let loudness = &result["data"]["preview"]["loudness"];
    assert_eq!(loudness["verdict"], "noTarget", "{result}");
    assert_eq!(loudness["targetLufs"], Value::Null);
    assert_eq!(loudness["deltaLu"], Value::Null);
    assert_eq!(loudness["measured"], true, "夹具母带不是静音: {result}");
    let measured = loudness["measuredIntegratedLufs"]
        .as_f64()
        .unwrap_or_else(|| panic!("必须有实测读数: {result}"));
    // 门限积分的读数必须落在 LS.1770 的绝对门限之上、满量程之下。
    assert!(
        measured.is_finite() && measured > -70.0 && measured <= 0.0,
        "实测读数是合法 LUFS 才会在这里: {measured}"
    );
    assert_eq!(loudness["toleranceLu"], 0.5);
    // 洞：默认路径的读数**不是** 0，也不是某个常数 —— 它必须来自母带信号。
    assert!(
        (measured - 0.0).abs() > 1.0,
        "读数不许是个用来占位的 0: {measured}"
    );
}

/// 判据 3b-ii：**目标必须有牙** —— 目标被忽略时本判据变红。
///
/// 2026-11-13 起 `targetLufs` 是**施加**语义（清单 #17，与 CLI
/// `--loudness-target` 同一台增益伺服）：不再是"量一量报个数"，而是
/// "先按伺服把母带拉到目标、再复测判定"。三件事一起钉：
/// 1. 目标 = 实测 ⇒ `pass`、`deltaLu ≈ 0`、施加增益 ≈ 0、产物逐字节不变；
/// 2. 目标 = 实测 − 6 LU ⇒ 伺服**足额施加** −6 dB 后 `pass`（回执带
///    `appliedGainDb` / `beforeGainLufs`，产物字节与探测不同）—— 只测不调的
///    旧实现在这一步判 `fail`，本步就是新旧语义的分界；
/// 3. 目标高出真峰值余量 ⇒ 增益被 −1.0 dBTP 上限截断、复测仍偏离 ⇒
///    `fail` + `RENDER_FAILED`，诊断带 `reasonKind = truePeakCeilingBound`
///    与可执行的 `suggestedTrimDb`，且不落盘。
///
/// 注入：把 `build` 里的施加级换回 `LoudnessTarget::measure`（只测不调）
/// ⇒ 第 2 步增益变回 `null`、第 3 步判定翻转 ⇒ 本判据红。
#[test]
fn the_loudness_target_has_teeth() {
    let scratch = Scratch::new("loudness-teeth");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    // 1) 先拿到实测值（不给目标）。
    let probe_path = scratch.join("probe.wav");
    let probe = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": probe_path.display().to_string()}),
    );
    assert_eq!(probe["status"], "success", "{probe}");
    let measured = probe["data"]["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("实测读数");
    assert!(measured.is_finite());

    // 2) 目标 = 实测 ⇒ 达标。
    let hit_path = scratch.join("hit.wav");
    let hit = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": measured,
            "path": hit_path.display().to_string(),
        }),
    );
    assert_eq!(hit["status"], "success", "{hit}");
    let verdict = &hit["data"]["loudness"];
    assert_eq!(verdict["verdict"], "pass", "{hit}");
    // 目标值是 **f32**（契约里 `targetLufs` 是 `number`，实现按 f32 收窄）。
    // 把响应里的 f64 写回 JSON 再读回 f32 会经过一次十进制往返，因此这里比**数值**：
    // 往返误差必须小于 1e-6 LU（比容差小五个数量级）。
    let echoed = verdict["targetLufs"].as_f64().expect("targetLufs");
    assert!(
        (echoed - measured).abs() < 1.0e-6,
        "回显的目标 {echoed} 必须等于实测值 {measured} 的 f32 表示"
    );
    let delta = verdict["deltaLu"].as_f64().expect("deltaLu");
    assert!(
        delta.abs() < 1.0e-4,
        "目标 = 实测时差值必须是数值噪声: {delta}"
    );
    // 已达标时判定**不改音频**：产物与不给目标时逐字节相同。
    assert_eq!(
        fs::read(&probe_path).expect("probe"),
        fs::read(&hit_path).expect("hit"),
        "加一个已经达标的 targetLufs 不许改动一个字节"
    );
    // 施加回执：施加级跑过了（增益不是 `null`），且增益 ≈ 0 ——
    // 约束方是响度目标本身，施加前读数就是探测值，上限回显 −1.0 dBTP。
    let applied = verdict["appliedGainDb"].as_f64().expect("施加增益必须回执");
    assert!(applied.abs() < 0.01, "已达标时增益必须 ≈ 0: {applied}");
    assert_eq!(verdict["gainBound"], "loudnessTarget", "{hit}");
    let before = verdict["beforeGainLufs"].as_f64().expect("施加前读数");
    assert!(
        (before - measured).abs() < 1.0e-4,
        "施加前读数 {before} 必须等于探测值 {measured}"
    );
    assert_eq!(verdict["truePeakCeilingDbtp"], -1.0, "{hit}");

    // 3) 目标 = 实测 − 6 LU ⇒ 伺服足额施加 −6 dB 后**达标**
    //    （只测不调的旧语义在这一步判 fail —— 新旧语义的分界线）。
    let pulled_path = scratch.join("pulled.wav");
    let pulled = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": measured - 6.0,
            "path": pulled_path.display().to_string(),
        }),
    );
    assert_eq!(pulled["status"], "success", "{pulled}");
    let verdict = &pulled["data"]["loudness"];
    assert_eq!(verdict["verdict"], "pass", "{pulled}");
    let applied = verdict["appliedGainDb"].as_f64().expect("施加增益必须回执");
    assert!(
        (applied + 6.0).abs() < 0.05,
        "向下 6 LU 必须足额施加: 实测增益 {applied}"
    );
    assert_eq!(verdict["gainBound"], "loudnessTarget", "{pulled}");
    let before = verdict["beforeGainLufs"].as_f64().expect("施加前读数");
    assert!(
        (before - measured).abs() < 1.0e-4,
        "施加前读数 {before} 必须等于探测值 {measured}"
    );
    let after = verdict["measuredIntegratedLufs"]
        .as_f64()
        .expect("施加后读数");
    assert!(
        (after - (measured - 6.0)).abs() < 0.05,
        "施加后读数 {after} 必须落在目标上 ({} ± 0.05)",
        measured - 6.0
    );
    // 增益真施加的物证：产物字节与未施加的探测产物不同。
    assert_ne!(
        fs::read(&probe_path).expect("probe"),
        fs::read(&pulled_path).expect("pulled"),
        "施加了 −6 dB 的产物不许与未施加时逐字节相同"
    );

    // 4) 目标高出真峰值余量 ⇒ 上限绑定不可达：`fail` + 可执行诊断 + 不落盘。
    //    余量按探测响应的真峰值现算（上限 −1.0 dBTP），再故意多要 6 LU。
    let true_peak = probe["data"]["truePeakDbtp"].as_f64().expect("真峰值读数");
    let headroom = -1.0 - true_peak;
    let unreachable_target = (measured + headroom + 6.0).min(0.0);
    let miss_path = scratch.join("miss.wav");
    let miss = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": unreachable_target,
            "path": miss_path.display().to_string(),
        }),
    );
    assert_eq!(miss["status"], "error", "{miss}");
    assert_eq!(miss["error"]["code"], "RENDER_FAILED", "{miss}");
    assert_eq!(miss["error"]["data"]["reason"], "loudnessTargetMissed");
    // 第五节第 3 条：未达原因必须成文到可执行 —— 哪一类、被什么约束、怎么补救。
    assert_eq!(
        miss["error"]["data"]["reasonKind"], "truePeakCeilingBound",
        "{miss}"
    );
    assert_eq!(
        miss["error"]["data"]["gainBound"], "truePeakCeiling",
        "{miss}"
    );
    let echoed_target = miss["error"]["data"]["targetLufs"]
        .as_f64()
        .expect("失败报文里必须给目标");
    assert!(
        (echoed_target - unreachable_target).abs() < 1.0e-6,
        "失败报文里的目标 {echoed_target} 必须是请求的那个 (f32 往返)"
    );
    let trim = miss["error"]["data"]["suggestedTrimDb"]
        .as_f64()
        .expect("上限绑定时必须给建议削减量");
    assert!(trim < 0.0, "建议削减量必须是负的（减增益方向）: {trim}");
    // 失败报文的 `measuredIntegratedLufs` 保持施加**前**语义（与旧报文同名同义），
    // 施加后的复测另走 `achievedIntegratedLufs`。
    let reported = miss["error"]["data"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("失败报文里必须给施加前实测值");
    assert!(
        (reported - measured).abs() < 1.0e-4,
        "失败报文里的施加前读数 {reported} 必须等于探测值 {measured}"
    );
    let achieved = miss["error"]["data"]["achievedIntegratedLufs"]
        .as_f64()
        .expect("失败报文里必须给施加后复测值");
    assert!(
        (achieved - (measured + headroom)).abs() < 0.35,
        "复测 {achieved} 必须停在上限放行的位置 ({} ± 0.35)",
        measured + headroom
    );
    assert_eq!(miss["error"]["data"]["toleranceLu"], 0.5);
    // ⭐ T-FIX-2003909：未给 masteringClipper 的上限绑定，补救文案必须点名该参数。
    // 红对照：改动前 message 只有"(如用限制器)"，不含 masteringClipper ⇒ 本断言红。
    let miss_message = miss["error"]["message"].as_str().expect("失败报文");
    assert!(
        miss_message.contains("masteringClipper"),
        "未给 clipper 的失败报文必须点名 masteringClipper: {miss_message}"
    );
    // **失败时不许落盘**：未达标的母带不是可交付物。
    assert!(
        !miss_path.exists(),
        "未达标时不许写出产品: {:?}",
        entries(&scratch.dir)
    );
}

/// 判据 3b-v：`masteringClipper` —— 削波段真的进了施加级（C-1 遗留入口）。
///
/// 配方与 3b-ii 第 4 步同源（目标按真峰值余量现算），只把超出量从 +6 收紧
/// 到 +1.0：纯增益够不到（残差 1.0 > 容差 0.5 ⇒ `fail`、上限绑定）；同一个
/// 目标挂上削波段（重驱动）⇒ clipper 先把 crest 削掉 > 1 dB，伺服再补
/// ⇒ `pass`。两边都开 `normalize` 把峰值钉在满量程附近，保证驱动必然咬住
/// 膝点（与夹具本身的电平无关）；normalize 在响度施加级之前，对两边同等
/// 生效。回执三处一起钉：`crestReductionDb` 是实测正数、响度块与请求回显
/// 的 `masteringClipper` 都等于请求参数（未给的子键回显缺省值）。
///
/// 注入：把施加级的 `with_clipper` 摘掉 ⇒ 带 clipper 的调用退回纯增益行为
/// （`fail` + `crestReductionDb` 归 0）⇒ 本判据红。
#[test]
fn mastering_clipper_turns_a_ceiling_bound_miss_into_a_pass() {
    let scratch = Scratch::new("loudness-clipper");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    // 探测（带 normalize，与下面两边同一前级）。
    let probe = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "normalize": true, "path": scratch.text("probe.wav")}),
    );
    assert_eq!(probe["status"], "success", "{probe}");
    let measured = probe["data"]["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("实测读数");
    let true_peak = probe["data"]["truePeakDbtp"].as_f64().expect("真峰值读数");
    let headroom = -1.0 - true_peak;
    // 纯增益可达点之上 1.0 LU：残差 1.0 > 容差 0.5 ⇒ 纯增益必败。
    let target = (measured + headroom + 1.0).min(0.0);

    // 对照：只给目标 ⇒ 上限绑定未达标、不落盘。
    let plain_path = scratch.join("plain.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000, "normalize": true,
            "targetLufs": target, "path": plain_path.display().to_string(),
        }),
    );
    assert_eq!(plain["status"], "error", "{plain}");
    assert_eq!(plain["error"]["code"], "RENDER_FAILED", "{plain}");
    assert_eq!(
        plain["error"]["data"]["reasonKind"], "truePeakCeilingBound",
        "{plain}"
    );
    assert!(!plain_path.exists(), "未达标时不许写出产品");

    // 实验组：同目标 + 削波段（只给 driveDb / kneeDb / mix，其余子键走缺省）。
    let clipped_path = scratch.join("clipped.wav");
    let clipped = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav", "sampleRate": 48000, "normalize": true,
            "targetLufs": target,
            "masteringClipper": {"driveDb": 24.0, "kneeDb": 6.0, "mix": 1.0},
            "path": clipped_path.display().to_string(),
        }),
    );
    assert_eq!(
        clipped["status"], "success",
        "削波段必须把上限绑定的目标拉达标: {clipped}"
    );
    let loudness = &clipped["data"]["loudness"];
    assert_eq!(loudness["verdict"], "pass", "{clipped}");
    let crest = loudness["crestReductionDb"]
        .as_f64()
        .expect("crest 削减量必须回执");
    assert!(crest > 1.0, "削波段必须实测削掉 > 1 dB 的 crest: {crest}");
    // 回显 = 请求参数 + 缺省补齐（ceilingDb −1 / oversample 4）。
    let expected =
        json!({"driveDb": 24.0, "ceilingDb": -1.0, "kneeDb": 6.0, "mix": 1.0, "oversample": 4.0});
    assert_eq!(loudness["masteringClipper"], expected, "{clipped}");
    assert_eq!(
        clipped["data"]["request"]["masteringClipper"], expected,
        "{clipped}"
    );
    assert!(clipped_path.exists(), "达标产物必须落盘");
}

/// 判据 3b-vi：`masteringClipper` 的护栏 —— 五种坏形态全部响亮拒绝。
///
/// 施加级的入口纪律与 `targetLufs` 同一条：不与目标同给、子字段越界、
/// 过采样不在 {1,2,4,8}、未知子键 —— 全部 `INVALID_PARAMETER_RANGE`；
/// 非对象一只脚先踩到注册表类型校验，协议层 `-32602`（「参数问题有两个
/// 合法的落点」，见 `export_stems` 判据 7）。五例全部不落盘。
/// ⛔ 不许静默钳制或忽略：`ClipperParams::sanitised()` 的钳制只作兜底，
/// 不是参数面。
#[test]
fn mastering_clipper_rejects_detached_and_malformed_values() {
    let scratch = Scratch::new("loudness-clipper-guards");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let path = scratch.text("guarded.wav");
    // 域内四例：对象形态正确、进领域层才被拒（`INVALID_PARAMETER_RANGE`）。
    let cases: [serde_json::Value; 4] = [
        // 没给 targetLufs：没有施加级可挂。
        json!({"format": "wav", "sampleRate": 48000, "masteringClipper": {"driveDb": 6.0}, "path": path}),
        // driveDb 越界（合法域 0..=24）。
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": -14.0, "masteringClipper": {"driveDb": 30.0}, "path": path}),
        // oversample 不在 {1,2,4,8}。
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": -14.0, "masteringClipper": {"oversample": 3}, "path": path}),
        // 未知子键。
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": -14.0, "masteringClipper": {"bogus": 1}, "path": path}),
    ];
    for (index, args) in cases.iter().enumerate() {
        let result = call(&mut dispatcher, &auth, args.clone());
        assert_domain_error(
            &result,
            "INVALID_PARAMETER_RANGE",
            &format!("masteringClipper 坏形态 #{index}"),
        );
    }
    // 第五例：非对象 —— 注册表类型校验先于领域层，协议层 `-32602`（口径先例：
    // `compare_song_snapshots` 判据 ⑥；「参数问题有两个合法的落点」见
    // `export_stems` 判据 7）。⛔ 不要断言 message 点名：点名在 `data.detail` 里。
    let (code, detail) = call_raw_error(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": -14.0, "masteringClipper": 42, "path": path}),
    );
    assert_eq!(
        code, -32602,
        "非对象 masteringClipper 必须是 INVALID_PARAMS: {detail}"
    );
    assert!(
        detail.contains("masteringClipper"),
        "detail 必须点名参数: {detail}"
    );
    assert!(!scratch.join("guarded.wav").exists(), "参数被拒时不许落盘");
}

/// 判据 3b-iv：容差边界在施加语义下的新位置 —— **上限可达点 ± 容差**。
///
/// 只测语义下边界摆在自然读数旁（目标 = 实测 − 0.5 恰达标、− 0.6 未达标）；
/// 施加语义下伺服总把母带拉到"能到的最远处"，自然读数旁的目标恒被足额
/// 拉达标，残差只在真峰值上限绑定时非零。于是边界搬到了上限可达点
/// （实测 + 真峰值余量，本夹具约 −2.67 LUFS）旁边：
/// 目标 = 可达点 + 0.4（增益被上限截断、残差 0.4 < 容差 0.5）⇒ `pass`，
/// 且回执如实写 `gainBound = truePeakCeiling`（不许把让步藏掉）；
/// 目标 = 可达点 + 0.6（残差 0.6 > 0.5）⇒ `fail`。
/// 两边各留 0.1 LU 边距：可达点由两套同为 16× 的真峰值读数决定，
/// 读数差远小于边距。
///
/// "恰好等于容差必须 pass"的闭区间性质不在集成层测（集成层凑不出逐位
/// 恰好）；它由 `domain::render` 的单元判据
/// `the_applied_loudness_tolerance_boundary_is_inclusive` 用手造读数钉死
/// （after 恰偏 0.5 ⇒ pass，偏 0.6 ⇒ fail）。容差本身是固定常量
/// 0.5 LU（规范未给输入参数，请求回显里的 `targetToleranceLu` 只是回显）。
#[test]
fn the_loudness_tolerance_boundary_sits_at_the_ceiling_reach() {
    let scratch = Scratch::new("loudness-boundary");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    let probe = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": scratch.text("probe.wav")}),
    );
    assert_eq!(probe["status"], "success", "{probe}");
    let measured = probe["data"]["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("实测读数");
    let true_peak = probe["data"]["truePeakDbtp"].as_f64().expect("真峰值读数");
    let headroom = -1.0 - true_peak;
    let reachable = measured + headroom;

    // 可达点 + 0.4：增益被上限截断，但残差 0.4 在容差内 ⇒ pass。
    let inside = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": reachable + 0.4,
            "path": scratch.text("inside.wav"),
        }),
    );
    assert_eq!(
        inside["status"], "success",
        "容差内的上限让步必须放行: {inside}"
    );
    let loudness = &inside["data"]["loudness"];
    assert_eq!(loudness["verdict"], "pass", "{inside}");
    assert_eq!(loudness["toleranceLu"], 0.5, "{inside}");
    assert_eq!(loudness["gainBound"], "truePeakCeiling", "{inside}");
    let delta = loudness["deltaLu"].as_f64().expect("残差");
    assert!(
        (delta + 0.4).abs() < 0.15,
        "残差 {delta} 必须 ≈ −0.4（`deltaLu` 是带符号的施加后 − 目标，\
         上限绑定够不到目标时为负；目标摆位错了本条测的就不是边界）"
    );
    let applied = loudness["appliedGainDb"].as_f64().expect("施加增益");
    assert!(
        (applied - headroom).abs() < 0.15,
        "施加增益 {applied} 必须停在真峰值余量 {headroom} 处"
    );

    // 可达点 + 0.6：残差 0.6 超出容差 ⇒ fail，原因仍是上限绑定。
    let outside = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": reachable + 0.6,
            "path": scratch.text("outside.wav"),
        }),
    );
    assert_eq!(outside["error"]["code"], "RENDER_FAILED", "{outside}");
    assert_eq!(outside["error"]["data"]["reason"], "loudnessTargetMissed");
    assert_eq!(
        outside["error"]["data"]["reasonKind"], "truePeakCeilingBound",
        "{outside}"
    );
}

/// 判据 3b-iii：**目标被忽略时本判据变红**（"报告是常量"的负向测量）。
///
/// 三个请求打在同一工程上：`无目标` / `可达目标` / `上限绑定不可达目标`。
/// 若实现忽略 `targetLufs`，三个 `verdict` 会相同（都 `noTarget`）⇒ 红。
/// 若实测读数是硬编码常量，三者的 `measuredIntegratedLufs` 会与母带无关 ——
/// 用"改工程音量后读数必须跟着走"再钉一次（见下一条判据）。
///
/// 第三个目标不再用"实测 − 36 LU"这类深渊值：施加语义下向下多远都可达
/// （伺服足额拉到、判 pass），真正的不可达只剩真峰值上限一侧 —— 目标按
/// 第一个响应的真峰值余量现算（余量 + 6 LU，夹回合法区间上端 0.0）。
#[test]
fn the_target_changes_the_verdict_so_it_cannot_be_ignored() {
    let scratch = Scratch::new("loudness-ignored");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let mut verdicts = Vec::new();
    // 第三个目标要等第一个响应的读数才能算出，先占位、在循环里回填。
    let mut targets: Vec<Option<f64>> = vec![None, Some(-4.0), None];
    // ⭐ `#268`：音源换成引擎音色之后母带的实测积分响度从 ≈ −3.0 LUFS 变成
    // ≈ −3.87 LUFS ⇒ "恰好达标"的目标值跟着改到 −4.0（|−3.87 − (−4.0)| < 0.5）。
    for index in 0..targets.len() {
        let target = targets[index];
        let path = scratch.join(&format!("v{index}.wav"));
        let mut arguments = json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        });
        if let Some(target) = target {
            arguments["targetLufs"] = json!(target);
        }
        let result = call(&mut dispatcher, &auth, arguments);
        if index == 0 {
            // 用无目标响应的读数现算第三个（上限绑定不可达）目标。
            let measured = result["data"]["loudness"]["measuredIntegratedLufs"]
                .as_f64()
                .expect("实测读数");
            let true_peak = result["data"]["truePeakDbtp"].as_f64().expect("真峰值读数");
            targets[2] = Some((measured + (-1.0 - true_peak) + 6.0).min(0.0));
        }
        let verdict = match result["status"].as_str().expect("status") {
            "success" => result["data"]["loudness"]["verdict"]
                .as_str()
                .expect("verdict")
                .to_owned(),
            "error" => {
                assert_eq!(result["error"]["code"], "RENDER_FAILED", "{result}");
                if index == 2 {
                    assert_eq!(
                        result["error"]["data"]["reasonKind"], "truePeakCeilingBound",
                        "{result}"
                    );
                }
                String::from("fail")
            }
            other => panic!("非法的 status: {other}"),
        };
        verdicts.push(verdict);
    }
    assert_eq!(verdicts[0], "noTarget", "{verdicts:?}");
    assert_eq!(verdicts[1], "pass", "{verdicts:?}");
    assert_eq!(verdicts[2], "fail", "{verdicts:?}");
    assert_ne!(verdicts[0], verdicts[1]);
    assert_ne!(verdicts[1], verdicts[2]);
    assert_ne!(verdicts[0], verdicts[2]);
}

/// 判据 3b-iv：读数是**测出来的**（不是常量）—— 改母带电平 ⇒ 读数跟着走。
///
/// 同一工程，只改 `volume_db`（0 dB → −12 dB）⇒ 门限积分读数必须下降约 12 LU。
/// 若有人把读数写死成常量，本判据红。
#[test]
fn the_loudness_reading_follows_the_master_level() {
    let scratch = Scratch::new("loudness-levels");
    let mut readings = Vec::new();
    for (tag, volume_db) in [("loud", 0.0f32), ("quiet", -12.0)] {
        let spec = Spec {
            volume_db,
            ..Spec::default()
        };
        let path = scratch.join(&format!("{tag}.wav"));
        let (mut dispatcher, auth) =
            dispatcher_with(&project(&spec), &scratch.join(&format!("{tag}.yeban")));
        let result = call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "path": path.display().to_string()}),
        );
        assert_eq!(result["status"], "success", "{result}");
        readings.push(
            result["data"]["loudness"]["measuredIntegratedLufs"]
                .as_f64()
                .expect("读数"),
        );
    }
    let drop = readings[0] - readings[1];
    assert!(
        (drop - 12.0).abs() < 0.6,
        "母带电平降 12 dB ⇒ 读数必须降 ≈12 LU, 实测降了 {drop} ({readings:?})"
    );
}

/// 判据 3b-v：非法目标只用契约内的错误码，且**没有**任何文件被写出。
///
/// 三个输入形状各走一条出口：
/// - 数字越出 `[-70, 0]` ⇒ 领域 `INVALID_PARAMETER_RANGE`（带区间）；
/// - 字符串 ⇒ **JSON-RPC 层** `-32602`（`ToolSpec::validate_arguments` 的类型闸门,
///   它比领域校验更早 —— 这与既有 `normalize`/`path` 的处置完全一致）；
/// - 端点 `-70.0` / `0.0` **合法**（闭区间）：都进入判定、都不报参数错；
///   结论由施加语义决定 —— `-70.0` 被伺服足额拉到、复测达标判 `pass`，
///   `0.0` 撞真峰值上限不可达，以 `RENDER_FAILED` 收尾。
#[test]
fn an_impossible_loudness_target_is_an_invalid_parameter() {
    let scratch = Scratch::new("loudness-bad");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    for (index, target) in [-70.001f64, 0.001, -1000.0, 12.0].into_iter().enumerate() {
        let result = call(
            &mut dispatcher,
            &auth,
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "targetLufs": target,
                "path": scratch.join(&format!("bad{index}.wav")).display().to_string(),
            }),
        );
        assert_domain_error(
            &result,
            "INVALID_PARAMETER_RANGE",
            &format!("targetLufs = {target}"),
        );
        assert!(
            result["error"]["data"]["reason"].as_str().is_some(),
            "参数错必须带结构化原因: {result}"
        );
        assert!(
            !scratch.join(&format!("bad{index}.wav")).exists(),
            "参数错不许写出任何产品"
        );
    }
    // 边界值本身是**接受**的（闭区间）：两个端点都进入判定、都不报参数错，
    // 结论由施加语义决定（2026-11-13 前两者都判"未达标"，那是只测语义）。
    let low = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": -70.0, "dryRun": true}),
    );
    assert_eq!(
        low["status"], "success",
        "端点 −70 必须合法且可达（伺服拉到 −69.9 一带仍在门限之上）: {low}"
    );
    assert_eq!(
        low["data"]["preview"]["loudness"]["verdict"], "pass",
        "{low}"
    );
    let high = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": 0.0, "dryRun": true}),
    );
    assert_eq!(
        high["status"], "error",
        "端点 0.0 必须合法到能进入判定: {high}"
    );
    assert_eq!(high["error"]["code"], "RENDER_FAILED", "{high}");
    assert_eq!(high["error"]["data"]["reason"], "loudnessTargetMissed");
    assert_eq!(
        high["error"]["data"]["reasonKind"], "truePeakCeilingBound",
        "{high}"
    );
    // 非数字形状走 **JSON-RPC 层**的类型闸门（`-32602`），与 `normalize` / `path` 同一条。
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {
            "name": "yeban_render_master",
            "arguments": {"format": "wav", "sampleRate": 48000, "targetLufs": "loud"}
        }
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    let response = outcome.response.expect("必须有响应");
    assert!(response.result.is_none(), "{response:?}");
    let error = response.error.expect("字符串目标必须被类型闸门拦下");
    assert_eq!(error.code, -32602, "{error:?}");
    assert!(
        format!("{error:?}").contains("targetLufs"),
        "报文必须点名 `targetLufs`: {error:?}"
    );
}

/// 判据 3b-vi：**纯静音母带 + 目标** ⇒ `measured = null` 且不达标，但**不许**是 NaN/Infinity。
///
/// 边界口径：门限积分的静音读数是负无穷，而负无穷不是合法 JSON。实现把它写成
/// `measuredIntegratedLufs: null` + `measurementNote`，然后按"测不出 ⇒ 无法判定"处理。
#[test]
fn a_silent_master_cannot_meet_a_loudness_target_and_never_reports_infinity() {
    let scratch = Scratch::new("loudness-silent");
    let silent = Spec {
        velocity: 0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&silent), &scratch.join("silent.yeban"));
    // 不给目标：读数缺席，但**必须**有原因，且没有任何非有限数字流进响应。
    let plain_path = scratch.join("plain.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": plain_path.display().to_string()}),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    let loudness = &plain["data"]["loudness"];
    assert_eq!(loudness["verdict"], "noTarget");
    assert_eq!(loudness["measured"], false);
    assert_eq!(loudness["measuredIntegratedLufs"], Value::Null);
    assert_eq!(loudness["deltaLu"], Value::Null);
    assert!(
        loudness["measurementNote"].is_string(),
        "缺席必须带原因: {plain}"
    );
    // 给目标：测不出 ⇒ 未达标（不是"假装达标"）。
    let targeted = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": -14.0,
            "path": scratch.join("targeted.wav").display().to_string(),
        }),
    );
    assert_eq!(targeted["status"], "error", "{targeted}");
    assert_eq!(targeted["error"]["code"], "RENDER_FAILED", "{targeted}");
    assert_eq!(
        targeted["error"]["data"]["reason"], "loudnessTargetMissed",
        "测不出就是未达标: {targeted}"
    );
    assert_eq!(
        targeted["error"]["data"]["measuredIntegratedLufs"],
        Value::Null,
        "测不出时不许编一个读数: {targeted}"
    );
    assert!(
        targeted["error"]["data"]["measurementNote"].is_string(),
        "失败报文必须带原因: {targeted}"
    );
    // 全响应的文本里不许出现 Infinity / NaN（那会让契约样本非法）。
    let text = plain.to_string() + &targeted.to_string();
    assert!(!text.contains("Infinity"), "{text}");
    assert!(!text.contains("NaN"), "{text}");
}

/// 判据 3b-vii：**默认路径逐字节不变**（`MUST-GATE-002` 的同平台位级 L1 渲染）。
///
/// 交付形态：**同一份工程**渲染两次，一次不带 `targetLufs`、一次带一个已达标的目标，
/// 两份产物逐字节相同；且**不带目标的那一份**与仓库钉死的两个常量
/// （`masterDigest` / 文件 `sha256`，见
/// [`two_renders_of_the_same_project_are_byte_identical`]）**仍然**相同。
/// 后者才是"本切片没有改动默认渲染路径"的强形式：它不是自比自。
#[test]
fn the_default_rendering_path_stays_bit_identical_with_a_loudness_target_attached() {
    let scratch = Scratch::new("loudness-determinism");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let plain_path = scratch.join("plain.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": plain_path.display().to_string()}),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    // **钉死的常量**（与判据 2 同一对数字）：默认路径的位级身份没有漂。
    assert_eq!(
        plain["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "默认路径的母带样本摘要必须与判据 2 钉死的那一个逐位相同"
    );
    assert_eq!(
        plain["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "默认路径的文件摘要必须与判据 2 钉死的那一个逐位相同"
    );

    let measured = plain["data"]["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("实测读数");
    let targeted_path = scratch.join("targeted.wav");
    let targeted = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": measured,
            "path": targeted_path.display().to_string(),
        }),
    );
    assert_eq!(targeted["status"], "success", "{targeted}");
    assert_eq!(
        targeted["data"]["loudness"]["verdict"], "pass",
        "{targeted}"
    );
    let a = fs::read(&plain_path).expect("plain");
    let b = fs::read(&targeted_path).expect("targeted");
    assert_eq!(a, b, "挂一个已达标的目标不许改动产物的任何一个字节");
    assert_eq!(plain["data"]["sha256"], targeted["data"]["sha256"]);
    assert_eq!(
        plain["data"]["masterDigest"],
        targeted["data"]["masterDigest"]
    );
    assert_eq!(plain["data"]["frames"], targeted["data"]["frames"]);
    assert_eq!(
        plain["data"]["peak"]["after"],
        targeted["data"]["peak"]["after"]
    );
}

/// 判据 3b-viii：`dryRun` 与真调用给**同一份**判定（`targetLufs` 也不例外）。
#[test]
fn dry_run_preview_and_the_real_call_agree_on_the_loudness_verdict() {
    let scratch = Scratch::new("loudness-dryrun");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let preview = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "targetLufs": -4.0, "dryRun": true}),
    );
    assert_eq!(preview["status"], "success", "{preview}");
    let preview_loudness = preview["data"]["preview"]["loudness"].clone();
    let real = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "targetLufs": -4.0,
            "path": scratch.join("real.wav").display().to_string(),
        }),
    );
    assert_eq!(real["status"], "success", "{real}");
    let real_loudness = real["data"]["loudness"].clone();
    assert_eq!(
        preview_loudness, real_loudness,
        "预览与真做的响度块必须逐字段相同"
    );
    assert_eq!(preview_loudness["verdict"], "pass");
}

// ---------------------------------------------------------------------------
// 判据 4：dryRun 不落盘
// ---------------------------------------------------------------------------

#[test]
fn dry_run_writes_nothing_and_says_where_it_would_write() {
    let scratch = Scratch::new("dryrun");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let before =
        serde_json::to_string(dispatcher.domain().active_project().expect("工程")).expect("序列化");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "dryRun": true}),
    );
    assert_eq!(result["status"], "success", "{result}");
    let preview = &result["data"]["preview"];
    assert_eq!(preview["wired"], true);
    assert_eq!(preview["writesFile"], true);
    assert_eq!(
        preview["wouldWrite"]["path"],
        scratch.text("demo.master.wav"),
        "缺省路径规则: <工程 stem>.master.<format> 与工程同目录"
    );
    assert_eq!(preview["wouldWrite"]["frames"], 48_000);
    assert_eq!(preview["wouldWrite"]["bytes"], preview["bytes"]);
    assert_eq!(
        preview["wouldWrite"]["sha256"].as_str().expect("sha").len(),
        64,
        "dryRun 也能给出**实测**的文件摘要 (确定性渲染)"
    );
    assert_eq!(preview["normalize"]["applied"], false);
    // 磁盘上什么都不能有（连临时文件都没有）。
    assert!(
        entries(&scratch.dir).is_empty(),
        "dryRun 不许产生任何文件: {:?}",
        entries(&scratch.dir)
    );
    // 工程字节与提交数不变。
    let after =
        serde_json::to_string(dispatcher.domain().active_project().expect("工程")).expect("序列化");
    assert_eq!(before, after, "dryRun 不得改工程字节");
}

// ---------------------------------------------------------------------------
// 判据 5：幂等（不重复渲染）
// ---------------------------------------------------------------------------

#[test]
fn the_same_idempotency_key_does_not_render_twice() {
    let scratch = Scratch::new("idempotency");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let arguments = json!({
        "format": "wav",
        "sampleRate": 48000,
        "path": out.display().to_string(),
        "idempotencyKey": "render-once",
    });
    let first = call(&mut dispatcher, &auth, arguments.clone());
    assert_eq!(first["status"], "success", "{first}");
    assert!(out.is_file(), "第一次必须真的落盘");
    let modified = fs::metadata(&out)
        .expect("元数据")
        .modified()
        .expect("mtime");
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt as _;
        fs::metadata(&out).expect("元数据").ino()
    };

    let second = call(&mut dispatcher, &auth, arguments.clone());
    assert_eq!(second["replayed"], true, "第二次必须命中幂等缓存");
    assert_eq!(
        second["response"]["result"], first,
        "重放的主体必须与首次逐字节相同"
    );
    assert_eq!(
        fs::metadata(&out)
            .expect("元数据")
            .modified()
            .expect("mtime"),
        modified,
        "命中缓存 ⇒ 产物不得被重写"
    );
    #[cfg(unix)]
    assert_eq!(
        {
            use std::os::unix::fs::MetadataExt as _;
            fs::metadata(&out).expect("元数据").ino()
        },
        inode,
        "命中缓存 ⇒ 产物 inode 不得改变 (原子替换会换 inode)"
    );
    assert_eq!(dispatcher.replayed(), 1);

    // 最强的一条: 删掉产物再重放同键 —— 文件**不会**被重建,
    // 因此第二次调用确实没有进入渲染路径, 而不是"渲染出一样的字节"。
    fs::remove_file(&out).expect("删掉产物");
    let third = call(&mut dispatcher, &auth, arguments);
    assert_eq!(third["replayed"], true);
    assert!(!out.exists(), "同键重放不得重新渲染");
    // 不同键 ⇒ 真渲染（幂等不是"永远不渲"）。
    let other = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
            "idempotencyKey": "render-again",
        }),
    );
    assert!(other.get("replayed").is_none(), "不同键必须真执行");
    assert!(out.is_file(), "不同键必须真的重新渲染并落盘");
}

// ---------------------------------------------------------------------------
// 判据 6：不可写目录 ⇒ IO_ERROR 且不留半个文件
// ---------------------------------------------------------------------------

// ⚠ **本平台不可构造"只读目录"**（父目录权限位是 POSIX 语义）⇒ 本判据在
// Windows 侧**未验证**：目录的 `read-only` 属性**不阻止**在其中创建/写文件。
// ⛔ 这里**没有** `#[cfg(not(unix))]` 平行臂 —— 造不出来，硬写只能得到一条
// "在 Windows 上永远为真"的**装饰判据**（看起来测过了，实际零验证力）。
// 要补真覆盖必须换一个**失败发生在旧文件被碰之前**的失败源（见 `store.rs` 的
// `write_project_atomic`：唯一写目标是临时文件，旧文件只在最后一步 `rename`
// 才被替换）—— 那是**新增判据**，不是平行臂。
#[cfg(unix)]
#[test]
fn read_only_output_directory_is_an_io_error_and_keeps_the_previous_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = Scratch::new("readonly");
    let locked_dir = scratch.join("locked");
    fs::create_dir_all(&locked_dir).expect("建只读目录");
    let out = locked_dir.join("master.wav");
    // 预先存在一份**旧产物**: 原子写必须保住它, 原地写会把它截断。
    fs::write(&out, b"PREVIOUS-MASTER").expect("占位产物");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o555)).expect("改成只读");
    // ⭐ 前提自检：进程若绕过权限位（root / CAP_DAC_OVERRIDE），0o555 只读化无效 ⇒
    // 「导出必须 IO_ERROR」的夹具无法搭建 —— 红是环境前提失效而非产品缺陷，响亮跳过。
    let permission_bypassed = {
        let probe = locked_dir.join(".readonly-probe");
        let writable = fs::write(&probe, b"p").is_ok();
        if writable {
            fs::remove_file(&probe).ok();
        }
        writable
    };
    if permission_bypassed {
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).expect("恢复权限");
        eprintln!(
            "SKIP(unix-permission-bypass): 本进程写得动 chmod 555 的目录（root/CAP_DAC_OVERRIDE）\
             ⇒ 只读导出失败夹具前提不成立，本判据跳过（非产品缺陷）"
        );
        return;
    }
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).expect("恢复权限");

    assert_domain_error(&result, "IO_ERROR", "只读目录");
    assert_eq!(
        fs::read(&out).expect("读旧产物"),
        b"PREVIOUS-MASTER",
        "失败时旧产物必须逐字节不变 (原地写会截断它)"
    );
    let leftovers: Vec<String> = entries(&locked_dir)
        .into_iter()
        .filter(|name| name.contains(".tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "失败时必须清理临时文件: {leftovers:?}"
    );
}

// ---------------------------------------------------------------------------
// 判据 7：参数非法 / 不可实现的组合 ⇒ 契约内错误码
// ---------------------------------------------------------------------------

#[test]
fn every_impossible_request_returns_a_contract_error_code() {
    let scratch = Scratch::new("errors");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    // 注意: **缺少必填参数**与**参数类型不符**（如 `normalize: "yes"`、`path: 7`）
    // 由契约层（`ToolCall::validate_arguments`）在进入领域之前拦成 JSON-RPC `-32602`，
    // 不属于领域错误码映射；领域层的那道兜底由 `domain/render.rs` 的单元判据钉住。
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "不支持的格式",
            json!({"format": "flac", "sampleRate": 48000}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "采样率不在模型集合",
            json!({"format": "wav", "sampleRate": 12345}),
            "INVALID_PARAMETER_RANGE",
        ),
    ];
    for (context, arguments, expected) in cases {
        let result = call(&mut dispatcher, &auth, arguments);
        assert_domain_error(&result, expected, context);
        assert!(!out.exists(), "{context} 失败时不许留下半成品");
    }
    // 采样率 ≠ 工程采样率**不再是错误**: rubato sinc 重采样已接线
    // (ARCH-DSP-002 / ADR-0001 D26, 见 `line/audio-render`)。
    // 这里断言它真的产出一份 44.1 kHz 母带, 并如实报告重采样口径 ——
    // 上一版的 `data.unwired = "resampler"` 拒绝必须**退役**。
    let mismatched = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 44100}),
    );
    assert_eq!(mismatched["status"], "success", "{mismatched}");
    assert_eq!(mismatched["data"]["sampleRate"], 44100);
    assert_eq!(
        mismatched["data"]["frames"], 44100,
        "120 BPM / 960 PPQ / 1920 tick == 1 秒 @ 44.1 kHz"
    );
    assert_eq!(mismatched["data"]["durationSeconds"], 1.0);
    assert_eq!(mismatched["data"]["audio"]["wired"], true);
    let method = mismatched["data"]["audio"]["resampler"]["method"]
        .as_str()
        .expect("resampler.method");
    assert!(
        method.contains("rubato"),
        "必须写清用的是哪种重采样: {method}"
    );
    assert!(
        mismatched["data"].get("unwired").is_none(),
        "重采样已接线, 不该再出现 `unwired`: {mismatched}"
    );

    // 没有任何内容 ⇒ 0 帧 ⇒ RENDER_FAILED（而不是写一个 0 帧文件冒充成功）。
    let empty = Spec {
        with_placement: false,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&empty), &scratch.join("empty.yeban"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_domain_error(&result, "RENDER_FAILED", "0 帧");
    assert!(!out.exists());

    // 没有活跃工程 ⇒ NO_ACTIVE_PROJECT（会话前提先于参数校验）。
    let token = BearerToken::generate().token;
    let fresh_auth = format!("Bearer {}", token.expose());
    let mut fresh = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let result = call(
        &mut fresh,
        &fresh_auth,
        json!({"format": "wav", "sampleRate": 48000}),
    );
    assert_domain_error(&result, "NO_ACTIVE_PROJECT", "没有工程");
}

// ---------------------------------------------------------------------------
// 判据 8：输出路径护栏
// ---------------------------------------------------------------------------

#[test]
fn output_path_may_not_be_the_project_or_the_lock_file() {
    let scratch = Scratch::new("guard");
    let project_path = scratch.join("demo.yeban");
    let (mut dispatcher, auth) = dispatcher_with(&project(&Spec::default()), &project_path);
    let cases = [
        project_path.clone(),
        PathBuf::from(format!("{}.lock", project_path.display())),
    ];
    for bad in cases {
        let result = call(
            &mut dispatcher,
            &auth,
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "path": bad.display().to_string(),
            }),
        );
        assert_domain_error(&result, "INVALID_PARAMETER_RANGE", "输出路径护栏");
        assert!(!bad.exists(), "护栏必须在写盘之前生效: {bad:?}");
    }
}

// ---------------------------------------------------------------------------
// 判据 9：母带不是静音 + 声相真的生效
// ---------------------------------------------------------------------------

#[test]
fn the_master_is_not_silent_and_panning_moves_the_image() {
    let scratch = Scratch::new("content");
    // 全左声相: 左声道能量必须显著大于右声道。
    let spec = Spec {
        pan: -1.0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{result}");
    let samples = verify_file_shape(&result, &out);
    let left = channel_rms(&samples, 2, 0);
    let right = channel_rms(&samples, 2, 1);
    assert!(left > 0.05, "母带不能是静音, 左声道 RMS = {left}");
    assert!(
        left > right * 50.0,
        "全左声相必须让左右严重不对称: L={left} R={right}"
    );
    assert_eq!(result["data"]["sources"][0]["kind"], "engine-instrument");
    assert_eq!(result["data"]["sources"][0]["audible"], true);
    assert_eq!(result["data"]["sources"][0]["notes"], 1);

    // ⭐ `#251`（S0）：MIDI 音源必须**显式**说明是内置正弦振荡器，⛔ 不是引擎音色。
    let midi_source = &result["data"]["midiSource"];
    assert_eq!(midi_source["kind"], "engine-instrument", "{midi_source}");
    assert_eq!(midi_source["engineTimbre"], true, "{midi_source}");
    assert_eq!(midi_source["adr"], "ADR-0011", "{midi_source}");
    let note = midi_source["note"]
        .as_str()
        .unwrap_or_else(|| panic!("`midiSource.note` 必须是字符串: {midi_source}"));
    assert!(
        note.contains("同一个音色") && note.contains("不再使用内置正弦振荡器"),
        "文案必须逐字说明音源与边界: {note}"
    );
    assert!(
        note.contains("SynthEngine"),
        "文案必须点名引擎的合成器: {note}"
    );

    // 居中时左右对称。
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("c.yeban"));
    let centered_path = scratch.join("centered.wav");
    let centered = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": centered_path.display().to_string()}),
    );
    let samples = verify_file_shape(&centered, &centered_path);
    let left = channel_rms(&samples, 2, 0);
    let right = channel_rms(&samples, 2, 1);
    assert!(
        (left - right).abs() < 1.0e-4,
        "居中的声相必须左右对称: L={left} R={right}"
    );
}

// ---------------------------------------------------------------------------
// 判据 9b：工具面写进去的静音**真的**在母带里生效（不是只写进了工程 JSON）
// ---------------------------------------------------------------------------

/// 经 `yeban_edit_notes` 的 `ops[].kind == "setTrackMute"` 写静音 ⇒ 母带里那条源轨
/// `audible == false`、浮点母带严格为 0、解码样本只剩 TPDF 抖动；再写回 `false`
/// ⇒ 产物与写之前**逐字节相同**。
///
/// 这条判据把"开关可达"与"渲染器真的读它"接在一起：`render` 的 `audible` 判定读
/// `TrackV3::mute`，而在这个 `kind` 之前整个 `crates/yeban-mcp` **没有**任何 `Op` 写者
/// （`Op::SetTrackMute` / `Op::SetTrackSolo` 的构造点数为 0）⇒ 已实现的静音能力在工具面
/// 不可达。它是 `setParam` 那一票的同一族缺口。
///
/// 可被什么注入破坏：删掉 `parse_one` 的开关分支（工具调用红）、把撤销载荷写死成
/// 常量（`old_mute` 断言红）、或让渲染器忽略 `mute`（`audible` / 峰值红 —— 那条注入
/// 落在另一个 crate，本判据仍会如实变红）。
#[test]
fn a_mute_written_through_the_tool_face_silences_the_source_in_the_master() {
    let scratch = Scratch::new("mute-tool-face");
    let spec = Spec::default();
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
    let lead = id(2).to_canonical_string();
    let clip = id(10).to_canonical_string();

    // 基线：未静音时那条源轨真的发声（判据必须有"能区分"的一侧）。
    let plain_path = scratch.join("plain.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": plain_path.display().to_string()}),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    assert_eq!(
        plain["data"]["sources"][0]["audible"], true,
        "未静音时源轨必须发声: {plain}"
    );
    let plain_samples = verify_file_shape(&plain, &plain_path);
    assert!(
        peak(&plain_samples) > DITHER_ONLY_PEAK,
        "基线母带不能只是抖动: 实测峰值 {}",
        peak(&plain_samples)
    );

    // 经工具面写静音（提案 → 合并），撤销载荷必须来自当前文档。
    let written = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead, "clipId": clip, "includeOps": true,
            "ops": [{"kind": "setTrackMute", "value": true}]
        }),
    );
    assert_eq!(written["status"], "success", "{written}");
    assert_eq!(
        written["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["old_mute"], false,
        "撤销载荷必须等于文档现值: {written}"
    );
    let proposal_id = written["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "mute"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");

    // 母带说这一轨不发声，且浮点母带严格为 0（文件里只剩 TPDF 抖动）。
    let muted_path = scratch.join("muted.wav");
    let muted = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": muted_path.display().to_string()}),
    );
    assert_eq!(muted["status"], "success", "{muted}");
    assert_eq!(
        muted["data"]["sources"][0]["audible"], false,
        "静音后源轨必须被渲染器判为不发声: {muted}"
    );
    assert_eq!(
        muted["data"]["peak"]["after"], 0.0,
        "抖动前的浮点母带必须严格为 0: {muted}"
    );
    let muted_samples = verify_file_shape(&muted, &muted_path);
    assert!(
        peak(&muted_samples) <= DITHER_ONLY_PEAK,
        "静音后只允许 TPDF 抖动: 实测峰值 {}",
        peak(&muted_samples)
    );

    // 写回 `false` ⇒ 产物与写之前**逐字节相同**（开关完全可逆，音频层面也逐字节）。
    let restored = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead, "clipId": clip, "includeOps": true,
            "ops": [{"kind": "setTrackMute", "value": false}]
        }),
    );
    assert_eq!(restored["status"], "success", "{restored}");
    assert_eq!(
        restored["data"]["proposal"]["ops"][0]["op"]["SetTrackMute"]["old_mute"], true,
        "第二次写入的撤销载荷必须是上一次真的落盘的那个 true: {restored}"
    );
    let restored_id = restored["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": restored_id, "commitMessage": "unmute"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let unmuted_path = scratch.join("unmuted.wav");
    let unmuted = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": unmuted_path.display().to_string()}),
    );
    assert_eq!(unmuted["status"], "success", "{unmuted}");
    assert_eq!(
        unmuted["data"]["sources"][0]["audible"], true,
        "取消静音后源轨必须重新发声: {unmuted}"
    );
    assert_eq!(
        fs::read(&unmuted_path).expect("产物"),
        fs::read(&plain_path).expect("基线产物"),
        "静音写回 false 之后, 母带产物必须与写之前逐字节相同"
    );
}

// ---------------------------------------------------------------------------
// 判据 9d：经工具面写的**设备参数**真的改变母带（`#265`）
// ---------------------------------------------------------------------------

/// 一台**内部效果器**：`params[0] = output_gain_db`（渲染器消费），
/// `params[1] = reverb_mix`（渲染器**刻意不认**，用来钉 `paramNotSupported`）。
///
/// ⚠ 名字都取自 `yeban_render/src/inserts.rs` 的白名单/黑名单口径，不是随便编的。
fn strip_effect(seed: u32) -> DeviceDefinition {
    DeviceDefinition {
        id: id(seed),
        name: "Strip".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "output_gain_db".to_owned(),
                value: 0.0,
                unit: Some("dB".to_owned()),
            },
            ParameterValue {
                name: "reverb_mix".to_owned(),
                value: 0.5,
                unit: None,
            },
        ],
        latency_samples: 0,
        plugin: None,
    }
}

/// ⭐ `#265`：`ops[].kind == "setParam"` + `lane:"DeviceParam"` 走完
/// `tools/call` → 提案 → 合并 → 渲染，且：
///
/// 1. `query_project` 读回的参数值**真的变了**（`0.0` → `-12.0` → `0.0`）；
/// 2. 写进去之后母带的 `sha256` / `masterDigest` **必须变化**（不是"写进去但不响"）；
/// 3. 写回原值 ⇒ 产物与基线**逐字节相同**；
/// 4. 白名单外的名字 / 越界的两个下标**响亮失败**，`data.reason` 逐字来自 render
///    （`paramNotSupported` / `slotOutOfRange` / `paramIndexOutOfRange`）。
///
/// 可被什么注入破坏：`compile` 不调用 `resolve_device_param`（不支持的名字也接受）、
/// `Op::SetParam` 的 `target` 没有落进模型（`query_project` 读数不变）、或渲染器不消费
/// `output_gain_db`（两个 `sha256` 相等 ⇒ 本判据当场红）。
#[test]
fn a_device_parameter_written_through_the_tool_face_changes_the_master() {
    let scratch = Scratch::new("device-param-tool-face");
    let spec = Spec {
        devices: vec![strip_effect(50)],
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
    let lead = id(2).to_canonical_string();
    let clip = id(10).to_canonical_string();

    // ---- 基线：参数 0.0 dB（链为空 ⇒ 不做任何插入处理）----
    let plain_path = scratch.join("plain-device.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": plain_path.display().to_string()}),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    let plain_sha = plain["data"]["sha256"].as_str().expect("sha256").to_owned();
    let plain_digest = plain["data"]["masterDigest"]
        .as_str()
        .expect("masterDigest")
        .to_owned();
    let plain_peak = plain["data"]["peak"]["before"].as_f64().expect("peak");
    let before = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["tracks"]}),
    );
    assert_eq!(before["status"], "success", "{before}");
    assert_eq!(
        before["data"]["project"]["tracks"][&lead]["devices"][0]["params"][0]["value"],
        json!(0.0),
        "基线参数必须是 0.0 dB: {before}"
    );

    // ---- 白名单外 / 越界：三种响亮失败，reason 逐字来自 render ----
    let unsupported = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead, "clipId": clip,
            "ops": [{"kind": "setParam", "lane": "DeviceParam",
                     "slotIndex": 0, "paramIndex": 1, "value": 0.2}]
        }),
    );
    assert_domain_error(&unsupported, "INVALID_PARAMETER_RANGE", "白名单外参数名");
    assert_eq!(
        unsupported["error"]["data"]["reason"], "paramNotSupported",
        "{unsupported}"
    );
    assert_eq!(
        unsupported["error"]["data"]["paramName"], "reverb_mix",
        "{unsupported}"
    );
    println!("### #265 paramNotSupported => {unsupported}");

    for (slot, param, reason) in [
        (99_u64, 0_u64, "slotOutOfRange"),
        (0, 99, "paramIndexOutOfRange"),
    ] {
        let out = call_tool(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": lead, "clipId": clip,
                "ops": [{"kind": "setParam", "lane": "DeviceParam",
                         "slotIndex": slot, "paramIndex": param, "value": 0.2}]
            }),
        );
        assert_domain_error(&out, "OUT_OF_RANGE", "设备参数下标越界");
        assert_eq!(out["error"]["data"]["reason"], reason, "{out}");
        println!("### #265 {reason} => {out}");
    }

    // ---- 真的写进去：提案的撤销载荷来自当前文档，合并后 query_project 读得回 ----
    let written = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead, "clipId": clip, "includeOps": true,
            "ops": [{"kind": "setParam", "lane": "DeviceParam",
                     "slotIndex": 0, "paramIndex": 0, "value": -12.0}]
        }),
    );
    assert_eq!(written["status"], "success", "{written}");
    assert_eq!(
        written["data"]["proposal"]["ops"][0]["op"]["SetParam"]["old_val"],
        json!(0.0),
        "撤销载荷必须等于文档现值: {written}"
    );
    let proposal_id = written["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "设备参数 -12 dB"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");

    let after = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["tracks"]}),
    );
    println!(
        "### #265 query_project tracks[lead].devices[0].params[0] = {}",
        after["data"]["project"]["tracks"][&lead]["devices"][0]["params"][0]
    );
    assert_eq!(
        after["data"]["project"]["tracks"][&lead]["devices"][0]["params"][0]["value"],
        json!(-12.0),
        "合并后 query_project 必须读回 -12.0: {after}"
    );

    // ---- 它真的响吗：导出哈希与母带摘要必须变化 ----
    let changed_path = scratch.join("changed-device.wav");
    let changed = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": changed_path.display().to_string()}),
    );
    assert_eq!(changed["status"], "success", "{changed}");
    let changed_sha = changed["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let changed_digest = changed["data"]["masterDigest"]
        .as_str()
        .expect("masterDigest")
        .to_owned();
    let changed_peak = changed["data"]["peak"]["before"].as_f64().expect("peak");
    println!(
        "### #265 device param: plain sha256={plain_sha} masterDigest={plain_digest} peak={plain_peak}"
    );
    println!(
        "### #265 device param: -12dB sha256={changed_sha} masterDigest={changed_digest} peak={changed_peak}"
    );
    assert_ne!(plain_sha, changed_sha, "写设备参数后导出 sha256 必须变化");
    assert_ne!(
        plain_digest, changed_digest,
        "写设备参数后 masterDigest 必须变化"
    );
    assert!(
        changed_peak < plain_peak,
        "output_gain_db=-12 后峰值必须更低: plain={plain_peak} changed={changed_peak}"
    );

    // ---- 写回 0.0 ⇒ 产物与基线逐字节相同（链重新变为空）----
    let restored = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead, "clipId": clip,
            "ops": [{"kind": "setParam", "lane": "DeviceParam",
                     "slotIndex": 0, "paramIndex": 0, "value": 0.0}]
        }),
    );
    assert_eq!(restored["status"], "success", "{restored}");
    let proposal_id = restored["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "设备参数回 0 dB"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let restored_path = scratch.join("restored-device.wav");
    let again = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": restored_path.display().to_string()}),
    );
    assert_eq!(again["status"], "success", "{again}");
    println!(
        "### #265 device param: restored sha256={} masterDigest={}",
        again["data"]["sha256"].as_str().unwrap_or("?"),
        again["data"]["masterDigest"].as_str().unwrap_or("?")
    );
    assert_eq!(
        fs::read(&restored_path).expect("产物"),
        fs::read(&plain_path).expect("基线产物"),
        "写回 0.0 dB 之后, 母带产物必须与写之前逐字节相同"
    );
    assert_eq!(again["data"]["sha256"], plain["data"]["sha256"]);
    assert_eq!(again["data"]["masterDigest"], plain["data"]["masterDigest"]);
}

// ---------------------------------------------------------------------------
// 判据 9c：经工具面写进来的**极值 tick** 只能换来 RENDER_FAILED, 不能打死进程
// ---------------------------------------------------------------------------

/// `ticks_to_frames` 在 960 PPQ / 120 BPM / 48 kHz 下是 `frames == tick * 25`；
/// 它的 `frames >= u64::MAX as f64` 分支返回 `u64::MAX`，**第一个**命中的 tick 就是
/// 这个常量（`note_frame_span` 的单元判据 7b 机械复核它）。
const SATURATING_START_TICK: u64 = 737_869_762_948_382_017;

/// 工具面能把 `note.startTick` / `placement.startTick` 写到让 tick→帧**饱和**的取值
/// （实数轴上界由 `u64` 决定，工具面没有更小的上界）。这条判据钉住：那种工程再渲染
/// 一次，得到的是契约内的 `RENDER_FAILED`（帧数超上限），**不是**整数溢出 panic。
///
/// 两个极值都测：`SATURATING_START_TICK`（`ticks_to_frames` 的饱和分支**第一个**
/// 触发点，钉住 `start.saturating_add(1)`）与 `u64::MAX` 本身（把 `clamped` 顶到
/// `u64::MAX`，钉住终点那一次 `clamped.saturating_add(duration_ticks.max(1))` ——
/// 元组里两次加法是**两条**算术，`render_math` 的单元判据 7b / 7c 分别覆盖它们）。
///
/// 可以变红的方式：把 `render_math::note_frame_span` 的任一次 `saturating_add`
/// 写回 `+` ⇒ 本判据在 `yeban_render_master` 那一步
/// `attempt to add with overflow`。这条判据走的是**真 `tools/call` 管线 + 真渲染**，
/// 因此它同时钉住"工具面可达"。
#[test]
fn a_saturated_start_tick_from_the_tool_face_is_a_contract_error_not_a_panic() {
    for (label, extreme) in [("saturating", SATURATING_START_TICK), ("maximal", u64::MAX)] {
        // 两条可达路径各自一条: 音符自己的起点, 与摆放的起点。
        for (shape, extra) in [
            (
                "note",
                json!({"ops": [{
                    "kind": "add",
                    "note": {
                        "startTick": extreme,
                        "pitch": 72,
                        "durationTicks": 480
                    }
                }]}),
            ),
            (
                "placement",
                json!({
                    "ops": [],
                    "placement": {"startTick": extreme, "durationTicks": 480}
                }),
            ),
        ] {
            let tag = format!("{label}-{shape}");
            let scratch = Scratch::new(&tag);
            let spec = Spec::default();
            let (mut dispatcher, auth) =
                dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
            let lead = id(2).to_canonical_string();
            let clip = id(10).to_canonical_string();

            // 写入提案并合并 —— 这一半此前就已经通过（规划期只看 `u64` 的非负性）。
            let mut arguments = json!({"trackId": lead, "clipId": clip});
            for (key, value) in extra.as_object().expect("对象") {
                arguments[key] = value.clone();
            }
            let written = call_tool(&mut dispatcher, &auth, "yeban_edit_notes", arguments);
            assert_eq!(written["status"], "success", "{tag}: {written}");
            let proposal_id = written["data"]["proposal"]["proposalId"]
                .as_str()
                .expect("proposalId")
                .to_owned();
            let merged = call_tool(
                &mut dispatcher,
                &auth,
                "yeban_merge_proposal",
                json!({"proposalId": proposal_id, "commitMessage": "saturating"}),
            );
            assert_eq!(merged["status"], "success", "{tag}: {merged}");

            // 断言极值**真的**落进了文档（否则这条判据测不到那条算术）。
            let view = call_tool(
                &mut dispatcher,
                &auth,
                "yeban_query_project",
                json!({"fields": ["clip_pool.full", "tracks"]}),
            );
            assert_eq!(view["status"], "success", "{tag}: {view}");
            let project_json = &view["data"]["project"];
            let at_extreme = |value: &Value| value.as_u64() == Some(extreme);
            match shape {
                "note" => {
                    let notes = &project_json["clip_pool"][&clip]["content"]["Midi"]["notes"];
                    assert!(
                        notes
                            .as_object()
                            .expect("notes")
                            .values()
                            .any(|note| at_extreme(&note["start_tick"])),
                        "{tag}: 极值起点必须真的写进文档: {notes}"
                    );
                }
                _ => {
                    let clips = &project_json["tracks"][&lead]["clips"];
                    assert!(
                        clips
                            .as_object()
                            .expect("clips")
                            .values()
                            .any(|placement| at_extreme(&placement["start_tick"])),
                        "{tag}: 极值摆放起点必须真的写进文档: {clips}"
                    );
                }
            }

            // 真渲染: 必须是契约内的 RENDER_FAILED（帧数超出 1 小时上限），不是 panic。
            let out = scratch.join(&format!("{tag}.wav"));
            let rendered = call(
                &mut dispatcher,
                &auth,
                json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
            );
            assert_domain_error(&rendered, "RENDER_FAILED", &tag);
            assert!(
                rendered["error"]["data"]["frames"]
                    .as_u64()
                    .is_some_and(|frames| frames > 172_800_000),
                "{tag}: 必须报出真实的超限帧数: {rendered}"
            );
            assert!(
                !out.exists(),
                "{tag}: 被拒绝的渲染不得留下任何文件: {out:?}"
            );
        }
    }
}

/// 判据 9d：单次渲染的帧数上限是**发布的那一条**（1 小时 @ 48 kHz），并且真的以
/// `maxFrames` 出现在拒绝报文里。
///
/// 既有判据（9c）断的是 `frames > 172_800_000`（**字面量**，只比大小）
/// ⇒ 把常量改成两小时（`48_000 * 7_200`）一样全绿：上限**本身**从来没有进过判据。
#[test]
fn the_render_frame_ceiling_is_the_published_hour() {
    const PUBLISHED_MAX_FRAMES: u64 = 48_000 * 3_600; // 172_800_000
    assert_eq!(
        MAX_RENDER_FRAMES, PUBLISHED_MAX_FRAMES,
        "上限 = 1 小时 @ 48 kHz（规范那一条）"
    );

    let scratch = Scratch::new("frame-ceiling");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let lead = id(2).to_canonical_string();
    let clip = id(10).to_canonical_string();
    // 与判据 9c 同一个极值工程：`placement.startTick` 取到 tick→帧饱和的那一格。
    let written = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [],
            "placement": {"startTick": SATURATING_START_TICK, "durationTicks": 480},
        }),
    );
    assert_eq!(written["status"], "success", "{written}");
    let proposal_id = written["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "frame-ceiling"}),
    );
    assert_eq!(merged["status"], "success", "{merged}");

    let out = scratch.join("over.wav");
    let over = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_domain_error(&over, "RENDER_FAILED", "帧数超限");
    assert_eq!(
        over["error"]["data"]["maxFrames"], PUBLISHED_MAX_FRAMES,
        "拒绝报文必须报出**发布的那条**上限: {over}"
    );
    assert!(!out.exists(), "被拒绝的渲染不得留下文件: {out:?}");
}

/// 判据 9e：帧数闸门的**写形**必须紧贴上限（源码级判据）。
///
/// 为什么是源码级而不是行为级：区分 `frames > MAX_RENDER_FRAMES` 与
/// `frames > MAX_RENDER_FRAMES * 2` 的输入是一个帧数落在 `(1 小时, 2 小时]` 的工程，
/// 而**通过闸门之后**的实现会真的合成那一段（1.7e8 帧 ⇒ 约 1.0 GB 容器字节 +
/// 1.4 GB 浮点母带）。让一条常驻判据带上"回归时会吃 2~3 GB 内存、跑几分钟"的代价
/// 不可接受 ⇒ 这里钉**写形**，与 `contract.rs` 里
/// `only_the_loopback_and_dynamic_port_are_used_for_binding` 同一手法。
///
/// 上限常量在 `render.rs` 全文只许出现七次，落点登记如下——多一处或少一处
/// 都要先逐处定性再改数（T-FIX-779：T-FIX-512 引入单元测试模块后由三处涨到
/// 七处，判据计数与落点登记同步更新）：
/// 1. 定义 `pub const MAX_RENDER_FRAMES`；
/// 2. 闸门比较 `if frames > MAX_RENDER_FRAMES`（`frame_ceiling`）；
/// 3. 报文 `maxFrames`（`frame_ceiling`）；
/// 4. 单元测试模块 `master_cap_tests` 的 `use super::MAX_RENDER_FRAMES`；
/// 5. 同模块数值钉 `assert_eq!(MAX_RENDER_FRAMES, 172_800_000)`；
/// 6. 同模块派生钉 `assert_eq!(MAX_RENDER_FRAMES, (48_000.0 * …) as u64)`；
/// 7. 同模块红对照 `assert_ne!(drifted, MAX_RENDER_FRAMES)`。
///    其中 4–7 是合规引用（钉住常量取值与派生关系）；`render.rs` 自身单元测试
///    里校验报文 `maxFrames` 的一处仍故意用字面量 `172_800_000`，不计入。
#[test]
fn the_frame_ceiling_gate_uses_the_constant_itself() {
    let text =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/domain/render.rs"))
            .expect("读 render.rs");
    assert!(
        text.contains("if frames > MAX_RENDER_FRAMES {"),
        "帧数闸门必须写成 `frames > MAX_RENDER_FRAMES`（放宽成系数会被这条判据抓住）"
    );
    assert_eq!(
        text.matches("MAX_RENDER_FRAMES").count(),
        7,
        "上限常量只许出现七次: 定义 + 比较 + 报文里的 maxFrames + 单元测试模块的 4 处引用（落点见上方登记）"
    );
}

// ---------------------------------------------------------------------------
// 判据 10：延迟表来自 DeviceDefinition::latency_samples
// ---------------------------------------------------------------------------

#[test]
fn longest_path_latency_comes_from_the_device_definitions() {
    let scratch = Scratch::new("latency");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": scratch.text("plain.wav")}),
    );
    assert_eq!(
        plain["data"]["longestPathFrames"], 0,
        "没有设备 ⇒ 没有补偿延迟"
    );

    // 32 + 16 = 48 帧（未旁通设备相加）；旁通设备**完全不计入**。
    let spec = Spec {
        devices: vec![
            device(101, 32, false),
            device(102, 16, false),
            device(103, 999, true),
        ],
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("dev.yeban"));
    let out = scratch.join("dev.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(
        result["data"]["longestPathFrames"], 48,
        "延迟只能来自 DeviceDefinition::latency_samples (跳过旁通设备)"
    );
    // ⭐ `G5`（`ADR-0027`）改口径：**非采样器轨**上的**空参数**内置乐器设备没有
    // "离线路径不消费的参数" ⇒ **不再**登记 `deviceChainDsp`（登记才是假话）。
    // 该键的如实登记仍由未知旋钮（`effect(...)` 组）与采样器轨（
    // `sampler_drops_instrument_params`）与本文件 `an_instrument_wave_choice_changes_the_master_and_stops_registering_device_chain_dsp`
    // 的正/负对照判据覆盖。
    assert!(
        !result["data"]["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|key| key == "deviceChainDsp"),
        "空参数内置乐器不得触发 `deviceChainDsp` 登记: {result}"
    );
    verify_file_shape(&result, &out);
}

// ---------------------------------------------------------------------------
// 判据 11：format 只改容器，不改音频
// ---------------------------------------------------------------------------

#[test]
fn the_requested_format_changes_the_container_but_not_the_audio() {
    let scratch = Scratch::new("format");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let wav_path = scratch.join("a.wav");
    let rf64_path = scratch.join("a.rf64");
    let wav = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": wav_path.display().to_string()}),
    );
    let rf64 = call(
        &mut dispatcher,
        &auth,
        json!({"format": "rf64", "sampleRate": 48000, "path": rf64_path.display().to_string()}),
    );
    assert_eq!(wav["data"]["container"], "RIFF");
    assert_eq!(rf64["data"]["container"], "RF64");
    assert_eq!(
        wav["data"]["bytes"],
        json!(
            wav["data"]["headerBytes"].as_u64().expect("headerBytes")
                + wav["data"]["payloadBytes"].as_u64().expect("payloadBytes")
        ),
        "RIFF 总字节 == 头 + 负载 (偶数负载没有补位)"
    );
    let wav_bytes = fs::read(&wav_path).expect("wav");
    let rf64_bytes = fs::read(&rf64_path).expect("rf64");
    assert_eq!(&wav_bytes[..4], b"RIFF");
    assert_eq!(&rf64_bytes[..4], b"RF64");
    let wav_parsed = parse_container(&wav_bytes).expect("wav 解析");
    let rf64_parsed = parse_container(&rf64_bytes).expect("rf64 解析");
    assert_eq!(
        &wav_bytes[wav_parsed.data.clone()],
        &rf64_bytes[rf64_parsed.data.clone()],
        "容器格式不得改变音频负载"
    );
    assert_eq!(wav["data"]["payloadBytes"], rf64["data"]["payloadBytes"]);
    assert_eq!(wav["data"]["masterDigest"], rf64["data"]["masterDigest"]);
    // bw64 也必须能写（本实现产出的是其 ds64 + fmt + bext 子集）。
    let bw64_path = scratch.join("a.bw64");
    let bw64 = call(
        &mut dispatcher,
        &auth,
        json!({"format": "bw64", "sampleRate": 48000, "path": bw64_path.display().to_string()}),
    );
    assert_eq!(bw64["data"]["container"], "BW64");
    assert_eq!(&fs::read(&bw64_path).expect("bw64")[..4], b"BW64");
}

/// 判据 12b（⭐ `#303` 之后）：离线插入链消费增益 / 低通 / **压缩**。
///
/// 三个读数都必须从工具响应现算：
/// 1. 写了 `input_gain_db` / `cutoff_hz` 的 `InternalEffect` ⇒ `unsupported` **不含**
///    `deviceChainDsp`，且 `masterDigest` 与无设备基线不同（真的改了音频）；
/// 2. ⭐ `#303`：只写压缩参数 ⇒ `deviceChainDsp` **不再登记**（压缩已被求值），且
///    `masterDigest` 与基线**不同**（压缩级真的执行了）。⚠ 修前这一条是反向的：
///    `masterDigest` 与基线**逐位相同**（`17e3db37…`，压缩整级不执行）。
#[test]
fn offline_inserts_consume_gain_filter_and_the_compressor() {
    let scratch = Scratch::new("strip");
    let render_spec = |spec: &Spec, tag: &str| -> Value {
        let (mut dispatcher, auth) =
            dispatcher_with(&project(spec), &scratch.join(&format!("{tag}.yeban")));
        let out = scratch.join(&format!("{tag}.wav"));
        let result = call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
        );
        assert_eq!(result["status"], "success", "{result}");
        result
    };
    let reported = |result: &Value| -> bool {
        result["data"]["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|key| key == "deviceChainDsp")
    };
    let effect = |seed: u32, params: &[(&str, f32)]| -> DeviceDefinition {
        let mut device = device(seed, 0, false);
        device.kind = DeviceKind::InternalEffect;
        for (name, value) in params {
            device.params.push(yeban_model::ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            });
        }
        device
    };

    let baseline = render_spec(&Spec::default(), "baseline");

    let gain = render_spec(
        &Spec {
            devices: vec![effect(80, &[("input_gain_db", -6.0)])],
            ..Spec::default()
        },
        "gain",
    );
    assert!(!reported(&gain), "增益已被离线插入链消费: {gain}");
    assert_ne!(
        gain["data"]["masterDigest"], baseline["data"]["masterDigest"],
        "写进去的 -6 dB 必须改变母带字节"
    );

    let filter = render_spec(
        &Spec {
            devices: vec![effect(81, &[("cutoff_hz", 100.0)])],
            ..Spec::default()
        },
        "filter",
    );
    assert!(!reported(&filter), "低通已被离线插入链消费: {filter}");
    assert_ne!(
        filter["data"]["masterDigest"], baseline["data"]["masterDigest"],
        "100 Hz 低通必须改变 440 Hz 音符的母带字节"
    );

    let compressor = render_spec(
        &Spec {
            devices: vec![effect(
                82,
                &[("threshold_db", -30.0), ("ratio", 4.0), ("makeup_db", 6.0)],
            )],
            ..Spec::default()
        },
        "compressor",
    );
    println!(
        "### #303 compressor: baseline_digest={} compressor_digest={} reported={} \
         peak_before={} peak_after={} sha={}",
        baseline["data"]["masterDigest"],
        compressor["data"]["masterDigest"],
        reported(&compressor),
        baseline["data"]["peak"]["after"],
        compressor["data"]["peak"]["after"],
        compressor["data"]["sha256"]
    );
    assert!(
        !reported(&compressor),
        "压缩已被离线插入链消费 ⇒ 不许再登记 deviceChainDsp: {compressor}"
    );
    assert_ne!(
        compressor["data"]["masterDigest"], baseline["data"]["masterDigest"],
        "压缩级自 #303 起执行 ⇒ 母带必须与无设备基线**不同**（修前是逐位相同）"
    );
    assert_ne!(
        compressor["data"]["sha256"], baseline["data"]["sha256"],
        "压缩必须改变文件字节（⛔ 不是只改了一个读数）"
    );
}

// ---------------------------------------------------------------------------
// 判据 12：unsupported 载荷是"如实的", 不是一句套话
// ---------------------------------------------------------------------------

#[test]
fn unsupported_features_are_named_and_counted_only_when_present() {
    let scratch = Scratch::new("unsupported");
    // 一条带了本切片没有消费的设备参数 ⇒ 必须登记 `deviceChainDsp`
    // （`#241` 之后循环重复不再登记，所以这条判据改用设备链做触发器）。
    let mut device = device(70, 0, false);
    device.params.push(yeban_model::ParameterValue {
        name: "filter_cutoff_hz".to_owned(),
        value: 1_000.0,
        unit: Some("Hz".to_owned()),
    });
    let spec = Spec {
        devices: vec![device],
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{result}");
    let unsupported = result["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    assert!(
        unsupported.iter().any(|key| key == "deviceChainDsp"),
        "未消费的设备参数必须登记: {result}"
    );
    assert_eq!(
        result["data"]["unsupportedCounts"]["deviceChainDsp"], 1,
        "出现次数也要如实给出"
    );
    assert!(
        !unsupported.iter().any(|key| key == "audioClips"),
        "这个夹具里没有音频片段, 不许凭空登记: {unsupported:?}"
    );
    assert!(
        !unsupported.iter().any(|key| key == "clipLoopRepetition"),
        "循环重复已经展开, 但这条夹具没开循环 ⇒ 更不许登记: {unsupported:?}"
    );

    // 干净的工程(无循环/无设备)的 unsupported 必须是空数组 —— 证明上面那条不是套话。
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("d.yeban"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": scratch.text("clean.wav")}),
    );
    assert_eq!(
        result["data"]["unsupported"],
        json!([]),
        "干净工程不该有 unsupported 项: {result}"
    );
    assert_eq!(result["data"]["unsupportedCounts"], json!({}));
}

// ---------------------------------------------------------------------------
// 判据 12b：循环区间**短于**摆放跨度 ⇒ 请求了重复 ⇒ 必须登记 + 不得静默丢掉
// ---------------------------------------------------------------------------

/// 渲染一个只调循环配置的夹具工程，返回（响应, 产物路径）。
fn render_with_loop(scratch: &Scratch, tag: &str, loop_config: LoopConfig) -> (Value, PathBuf) {
    let spec = Spec {
        loop_config,
        ..Spec::default()
    };
    assert_eq!(spec.end_tick, 1_920, "夹具的摆放跨度 (tick)");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&spec), &scratch.join(&format!("{tag}.yeban")));
    let out = scratch.join(&format!("{tag}.wav"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{tag}: {result}");
    (result, out)
}

/// 循环区间 `0..960` 落在摆放跨度 `0..1920` **之内** ⇒ 必然回卷一次
/// ⇒ 循环区间按周期重复、铺满摆放（`N = 1920 / 960 = 2`）。
///
/// 默认夹具的音符横跨 `0..1920`，但循环区间是 `0..960` ⇒ 每一遍的时值裁到
/// 区间末端 `960`，于是母带里是**两个 960 tick 的音符**（0 与 960 起音），
/// 而不是一个 1920 tick 的长音。`unsupported` 必须是空数组：展开之后不再登记
/// `clipLoopRepetition`。
///
/// 可被什么注入破坏：
/// - 只把长度撑长、不复制音符 ⇒ `sources[].notes` 仍是 1，且第 2 段静音；
/// - 复制时不裁尾巴 ⇒ 第 2 段叠加前一遍的尾音，`masterDigest` 与"两段相同"
///   的预期不符（`#241` 的分段峰值判据会红）。
#[test]
fn a_loop_shorter_than_the_placement_is_expanded() {
    let scratch = Scratch::new("loop-short");
    let short_loop = LoopConfig {
        enabled: true,
        start_tick: 0,
        end_tick: 960,
    };
    let (result, out) = render_with_loop(&scratch, "short", short_loop);
    assert_eq!(
        result["data"]["unsupported"],
        json!([]),
        "循环重复已经展开 ⇒ 不许再登记 clipLoopRepetition: {result}"
    );
    assert_eq!(
        result["data"]["unsupportedCounts"],
        json!({}),
        "没有登记项 ⇒ 计数表为空: {result}"
    );
    assert_eq!(
        result["data"]["sources"][0]["notes"], 2,
        "一个 1920 tick 的音符在 0..960 的循环里排成两遍: {result}"
    );
    assert_eq!(
        result["data"]["frames"], 48_000,
        "N=2 遍 × 960 tick (0.5 秒) 恰好铺满 1 秒: {result}"
    );

    // 循环关掉的那一次渲染：同一份夹具，唯一差别是 `loop_config`。
    let (plain, plain_out) = render_with_loop(&scratch, "plain", LoopConfig::default());
    assert_eq!(
        plain["data"]["unsupported"],
        json!([]),
        "关掉循环的工程不该登记: {plain}"
    );
    assert_eq!(
        plain["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "关循环的那一次就是既有默认夹具 (常量锚)"
    );
    assert_ne!(
        result["data"]["masterDigest"], plain["data"]["masterDigest"],
        "循环展开必须改变母带样本 (两遍起音 ≠ 一个长音)"
    );
    assert_ne!(
        result["data"]["sha256"], plain["data"]["sha256"],
        "文件字节摘要同理"
    );
    assert_ne!(
        fs::read(&out).expect("产物"),
        fs::read(&plain_out).expect("产物"),
        "产物文件必须不同（重复真的被展开了）"
    );
}

/// 循环**不回卷**的边界：区间终点 `>= 摆放跨度`（含恰好覆盖）⇒ 单遍播放，
/// 与"不循环"逐字节相同、且不登记任何东西。
///
/// - `0..1920`（== 摆放跨度）⇒ 回卷点与摆放末端重合；
/// - `480..1920`（区间不覆盖，但 `end_tick == duration_ticks`）⇒ 摆放内不会回卷；
/// - `0..3840`（终点越过摆放末端）⇒ 更不会回卷。
///
/// 可被什么注入破坏：把 `yeban_model::ClipPlacement::loop_repeat` 的条件写成
/// `end_tick > duration_ticks`
/// （丢掉 `==` 那一半）⇒ `0..1920` 那一段会开始"重复"、字节与关循环不同 ⇒ 红。
#[test]
fn a_loop_that_does_not_wrap_before_the_placement_ends_is_bit_identical() {
    let scratch = Scratch::new("loop-covers");
    let (plain, plain_out) = render_with_loop(&scratch, "plain", LoopConfig::default());
    assert_eq!(
        plain["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "关循环的那一次就是既有默认夹具 (常量锚)"
    );
    for (tag, loop_config) in [
        (
            "covering",
            LoopConfig {
                enabled: true,
                start_tick: 0,
                end_tick: 1_920,
            },
        ),
        (
            "offset",
            LoopConfig {
                enabled: true,
                start_tick: 480,
                end_tick: 1_920,
            },
        ),
        (
            "beyond",
            LoopConfig {
                enabled: true,
                start_tick: 0,
                end_tick: 3_840,
            },
        ),
    ] {
        let (result, out) = render_with_loop(&scratch, tag, loop_config);
        assert_eq!(
            result["data"]["unsupported"],
            json!([]),
            "{tag}: 没有回卷 ⇒ 不许登记任何东西: {result}"
        );
        assert_eq!(
            result["data"]["masterDigest"], plain["data"]["masterDigest"],
            "{tag}: 摆放内不会回卷 ⇒ 必须与关循环逐位相同"
        );
        assert_eq!(
            fs::read(&out).expect("产物"),
            fs::read(&plain_out).expect("产物"),
            "{tag}: 产物文件必须逐字节相同"
        );
    }
}

// ---------------------------------------------------------------------------
// 判据 12c：循环重复**真的展开**成 N 遍音符（不只是把长度撑长）
// ---------------------------------------------------------------------------

/// 把默认夹具改成"短音符 + 指定循环配置"：默认夹具的音符横跨整个摆放，
/// 看不出"分段峰值相同"；这一条要的是**每一遍都有一响**。
fn project_with_loop_note(
    loop_config: LoopConfig,
    placement_duration: u64,
    note_start: u64,
    note_duration: u64,
) -> YebanProjectV1 {
    let mut project = project(&Spec {
        end_tick: placement_duration,
        loop_config,
        ..Spec::default()
    });
    let clip = id(10);
    let note_id = id(30);
    let entry = project.clip_pool.get_mut(&clip).expect("默认夹具的片段");
    let ClipContent::Midi { notes } = &mut entry.content else {
        panic!("默认夹具必须是 MIDI 片段");
    };
    let mut note = notes.get(&note_id).expect("默认夹具的音符").clone();
    note.start_tick = note_start;
    note.duration_ticks = note_duration;
    notes.insert(note_id, note);
    project
        .validate()
        .unwrap_or_else(|error| panic!("循环夹具工程必须合法: {error}"));
    project
}

/// ⭐ `#241`：启用循环 ⇒ 循环区间按 `duration_ticks` 重复，音符**真的**排 N 遍。
///
/// 夹具：摆放 `0..1920`（= 1 秒 @ 120 BPM / 960 PPQ / 48 kHz = 48000 帧），
/// 循环区间 `0..480`（= 12000 帧 ⇒ N = 4），音符 `0..240`。
/// ⇒ 期望：4 个音符分别在 0 / 480 / 960 / 1440 tick 起音，四个 12000 帧分段
/// 的峰值相等且 > 0；`unsupported` 不再登记 `clipLoopRepetition`。
///
/// 可被什么注入破坏：
/// - 只把 `end_tick` 撑长、不复制音符 ⇒ 第 2/3/4 段峰值落回抖动底噪；
/// - 复制时漏掉最后一轮（`iterations` 用 floor 而不是 ceil）⇒ 第 4 段静音；
/// - 复制时不裁剪音符尾巴到循环区间末端 ⇒ 分段峰值被前一遍的尾音叠加。
#[test]
fn a_loop_is_expanded_into_n_repetitions() {
    let scratch = Scratch::new("loop-expand");
    let loop_config = LoopConfig {
        enabled: true,
        start_tick: 0,
        end_tick: 480,
    };
    let project = project_with_loop_note(loop_config, 1_920, 0, 240);
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("loop.yeban"));
    let out = scratch.join("loop.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{result}");
    let unsupported = result["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    println!(
        "### 循环展开读数: frames={} notes={} unsupported={:?} sha256={}",
        result["data"]["frames"],
        result["data"]["sources"][0]["notes"],
        unsupported,
        result["data"]["sha256"],
    );
    assert_eq!(
        result["data"]["frames"], 48_000,
        "帧数 = 摆放跨度 (1 秒 @ 48 kHz): {result}"
    );
    assert_eq!(
        result["data"]["sources"][0]["notes"], 4,
        "一个音符 × N=4 遍 ⇒ 排程 4 个音符: {result}"
    );
    assert!(
        !unsupported.iter().any(|key| key == "clipLoopRepetition"),
        "循环重复已经展开, 再报它就是假话: {unsupported:?}"
    );

    // 分段峰值：每段 = 一个循环区间（480 tick = 12000 帧）。
    let bytes = fs::read(&out).expect("产物");
    let parsed = yeban_render::rf64::parse_container(&bytes).expect("容器");
    let samples = decode_i24(&bytes[parsed.data.clone()]);
    let segment_frames = 480 * frames_per_tick();
    assert_eq!(
        segment_frames * 4,
        result["data"]["frames"].as_u64().expect("frames") as usize,
        "N=4 段恰好铺满母带 ⇒ 帧数就是 N 倍循环长度"
    );
    let peaks: Vec<f32> = (0..4)
        .map(|index| window_peak(&samples, 2, index * segment_frames, segment_frames))
        .collect();
    println!("### 四段峰值（逐字）: {peaks:?}");
    assert_eq!(peaks.len(), 4, "四段各一个峰值（否则下面那条恒真）");
    assert!(
        peaks.iter().all(|value| *value > DITHER_ONLY_PEAK),
        "每一遍都必须真的发声: {peaks:?}"
    );
    for (index, value) in peaks.iter().enumerate() {
        assert!(
            (value - peaks[0]).abs() < 1.0e-6,
            "第 {} 段的峰值必须与第 1 段相同（真的重复同一内容）: {peaks:?}",
            index + 1
        );
    }

    // 正对照：同一份工程**关掉循环** ⇒ 只有第 1 段发声，且字节不同
    // （证明上面的分段读数不是"母带本来就长这样"）。
    let plain_project = project_with_loop_note(LoopConfig::default(), 1_920, 0, 240);
    let (mut plain_dispatcher, plain_auth) =
        dispatcher_with(&plain_project, &scratch.join("plain.yeban"));
    let plain_out = scratch.join("plain.wav");
    let plain = call(
        &mut plain_dispatcher,
        &plain_auth,
        json!({"format": "wav", "sampleRate": 48000, "path": plain_out.display().to_string()}),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    assert_eq!(
        plain["data"]["unsupported"],
        json!([]),
        "关循环的工程不许有任何登记: {plain}"
    );
    let plain_bytes = fs::read(&plain_out).expect("正对照产物");
    let plain_parsed = yeban_render::rf64::parse_container(&plain_bytes).expect("容器");
    let plain_samples = decode_i24(&plain_bytes[plain_parsed.data.clone()]);
    let plain_peaks: Vec<f32> = (0..4)
        .map(|index| window_peak(&plain_samples, 2, index * segment_frames, segment_frames))
        .collect();
    println!("### 关循环的四段峰值（逐字）: {plain_peaks:?}");
    assert!(
        plain_peaks[0] > DITHER_ONLY_PEAK,
        "正对照的第一段必须发声: {plain_peaks:?}"
    );
    assert_eq!(plain_peaks.len(), 4, "四段峰值（否则下面那条恒真）");
    assert!(
        plain_peaks[1..]
            .iter()
            .all(|value| *value <= DITHER_ONLY_PEAK),
        "关循环后第 2..4 段必须静音: {plain_peaks:?}"
    );
    assert_ne!(
        result["data"]["sha256"], plain["data"]["sha256"],
        "展开循环必须改变母带字节（否则只是撑长度）"
    );
}

// ---------------------------------------------------------------------------
// 判据 13：概率触发（`probability`）走**模型层唯一判定入口**，不是本地掷骰子
// ---------------------------------------------------------------------------

/// 一条**只含 TPDF 抖动**的母带的幅度上界（单位：满量程）。
///
/// `yeban-render` 的 TPDF 抽样落在 `(-1, +1)` LSB 内（`dither::TPDF_PEAK_LSB = 1.0`），
/// 再叠加 24-bit 量化的 `±0.5` LSB 舍入 ⇒ **数字静音**的输入产出的每个样本都在
/// `±1.5` LSB 内。取 `2` LSB 作判据上界（`2 / 2^23 ≈ 2.4e-7`）。
///
/// 为什么需要这个常数：母带**永远**带抖动，所以"不发声"在文件里**不是**全零字节
/// —— 它是"只有抖动"（见下一行的 `peak.after == 0.0`：抖动前的浮点母带才是严格 0）。
const DITHER_ONLY_PEAK: f32 = 2.0 / 8_388_608.0;

/// 渲染一个"单独可调概率"的夹具工程，返回（响应, 解码后的样本）。
fn render_probability(
    scratch: &Scratch,
    tag: &str,
    probability: Option<f32>,
    rng_seed: u64,
    note_seed: u32,
) -> (Value, Vec<f32>) {
    let spec = Spec {
        probability,
        rng_seed,
        note_seed,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("p.yeban"));
    let out = scratch.join(&format!("{tag}.wav"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{tag}: {result}");
    let samples = verify_file_shape(&result, &out);
    (result, samples)
}

/// **模型层的判定就是渲染器的判定**：对一批 `(概率, 身份)` 组合，逐条比较
/// `MidiNote::triggers(rng_seed)` 与"母带里这个音符到底响没响"。
///
/// 这条判据是"没有第二份实现"的机械证据：它**不**断言某个固定的静音/发声表
/// （那会把模型的哈希抄成第二份事实源），而是**现场问模型**再要求渲染器同意。
///
/// 可被什么注入破坏：把 `note.triggers(project.rng_seed)` 换成任何本地判定
/// （恒真 / 恒假 / `probability >= 0.5` / 换一个哈希）都会让某一行的两边不等。
#[test]
fn the_probability_decision_is_the_models_own_triggers_function() {
    let scratch = Scratch::new("probability-parity");
    // 覆盖端点（必然/永不）与中间值；身份种子变化让中间值的判定两侧都出现。
    let probabilities = [0.0f32, 1.0, 0.25, 0.5, 0.75];
    let mut silenced = 0usize;
    let mut audible = 0usize;
    for (index, note_seed) in [30u32, 31, 32, 33, 34, 35].into_iter().enumerate() {
        let note_id = id(note_seed);
        for probability in probabilities {
            let expected = MidiNote {
                probability: Some(probability),
                ..MidiNote::new(note_id, 0, 69, 1_920)
            }
            .triggers(DEFAULT_RNG_SEED);
            let (result, samples) = render_probability(
                &scratch,
                &format!("p{index}-{probability}"),
                Some(probability),
                DEFAULT_RNG_SEED,
                note_seed,
            );
            let sounds = peak(&samples) > DITHER_ONLY_PEAK;
            assert_eq!(
                sounds, expected,
                "概率 {probability} / 身份 {note_seed}: 模型说 {expected}, 母带说 {sounds}: {result}"
            );
            assert_eq!(
                result["data"]["probability"]["notesSilenced"],
                u64::from(!expected),
                "被静音的音符数必须等于模型判定为不触发的条数: {result}"
            );
            assert_eq!(
                result["data"]["sources"][0]["notesSilenced"],
                u64::from(!expected),
                "逐轨读数也要一致: {result}"
            );
            if expected {
                audible += 1;
            } else {
                silenced += 1;
            }
            // `noteProbability` 已经**做到**了 ⇒ 报它"没渲染"就是假话。
            assert!(
                !result["data"]["unsupported"]
                    .as_array()
                    .expect("unsupported")
                    .iter()
                    .any(|key| key == "noteProbability"),
                "概率触发已接线, 不得再登记 noteProbability: {result}"
            );
        }
    }
    // 判据必须**真的**把两边都覆盖到, 否则"恒静音"或"恒发声"的注入也能全绿。
    assert!(silenced > 0, "这批组合里必须有被判为不触发的音符");
    assert!(audible > 0, "这批组合里必须有被判为触发的音符");
}

/// 概率的**每一半**都是承重的：`0.0` 是不发声的数字静音（不是"小音量"），
/// `1.0` 与缺省是必然发声；且 `rng_seed` 真的参与判定（换种子会翻转某个身份）。
#[test]
fn probability_endpoints_and_the_seed_are_load_bearing() {
    let scratch = Scratch::new("probability-endpoints");
    // `0.0` ⇒ 母带**只有抖动**（抖动前的浮点母带逐样本为 0），响应如实报告一个被静音的音符。
    let (zero, samples) = render_probability(&scratch, "zero", Some(0.0), DEFAULT_RNG_SEED, 30);
    assert!(
        peak(&samples) <= DITHER_ONLY_PEAK,
        "probability=0.0 的音符必须一点声音都不出 (只允许 TPDF 抖动): 实测峰值 {}",
        peak(&samples)
    );
    assert_eq!(
        zero["data"]["peak"]["after"], 0.0,
        "抖动前的浮点母带必须严格为 0: {zero}"
    );
    assert_eq!(zero["data"]["probability"]["notesSilenced"], 1, "{zero}");
    assert_eq!(
        zero["data"]["probability"]["rngSeed"], DEFAULT_RNG_SEED,
        "响应必须报出判定用的种子: {zero}"
    );

    // `1.0` 与**缺省**（不写 `probability`）都必须发声 —— 缺省 = 旧行为。
    let (one, samples) = render_probability(&scratch, "one", Some(1.0), DEFAULT_RNG_SEED, 30);
    assert!(
        peak(&samples) > 0.1,
        "probability=1.0 必须发声 (远高于抖动底噪)"
    );
    assert_eq!(one["data"]["probability"]["notesSilenced"], 0, "{one}");
    let (absent, samples) = render_probability(&scratch, "absent", None, DEFAULT_RNG_SEED, 30);
    assert!(
        peak(&samples) > 0.1,
        "缺省 probability 必须发声 (远高于抖动底噪)"
    );
    assert_eq!(
        absent["data"]["probability"]["notesSilenced"], 0,
        "{absent}"
    );

    // 种子真的进判定：在同一个**身份**上扫种子，找到一对判定不同的种子，
    // 再**渲染两个工程**要求母带的"响没响"跟着变 —— 只查模型不算数，
    // 因为要判的是**渲染器**有没有消费 `rng_seed`。
    let note_id = id(30);
    let decision = |seed: u64| {
        MidiNote {
            probability: Some(0.5),
            ..MidiNote::new(note_id, 0, 69, 1_920)
        }
        .triggers(seed)
    };
    let chosen = (0u64..64).find(|seed| decision(*seed) != decision(DEFAULT_RNG_SEED));
    let Some(other_seed) = chosen else {
        panic!("64 个种子里 0.5 的判定一次都没翻转 ⇒ 种子没被消费");
    };
    let (other, other_samples) =
        render_probability(&scratch, "other-seed", Some(0.5), other_seed, 30);
    let other_sounds = peak(&other_samples) > DITHER_ONLY_PEAK;
    assert_ne!(
        other_sounds,
        peak(&samples) > DITHER_ONLY_PEAK,
        "种子 {other_seed} 与 {DEFAULT_RNG_SEED} 的判定不同, 母带也必须跟着不同: {other}"
    );
    assert_eq!(
        other["data"]["probability"]["rngSeed"], other_seed,
        "响应报的种子必须是这次用的那个: {other}"
    );
}

/// 判定属于**身份**而不是**位置**：把同一个音符在时间轴上平移（以及改力度），
/// 触发结论不变 —— 与模型文档的承诺一致（"概率属于身份"）。
///
/// 可被什么注入破坏：把哈希的输入从 `note.id` 换成 `note.start_tick` 之类。
#[test]
fn the_probability_decision_follows_the_note_identity_not_its_position() {
    for probability in [0.25f32, 0.5, 0.75] {
        let mut decisions = Vec::new();
        for start_tick in [0u64, 480, 960, 1_440] {
            let note_id = id(37);
            let note = MidiNote {
                probability: Some(probability),
                ..MidiNote::new(note_id, start_tick, 69, 240)
            };
            decisions.push(note.triggers(DEFAULT_RNG_SEED));
        }
        assert_eq!(decisions.len(), 4, "四个起点各一条判定");
        assert!(
            decisions.windows(2).all(|pair| pair[0] == pair[1]),
            "概率 {probability}: 平移不该改变触发判定, 实测 {decisions:?}"
        );
    }

    // 端到端复核：同一个身份/概率, 只改起点, 母带里的"响没响"必须一致。
    let scratch = Scratch::new("probability-identity");
    let mut verdicts = Vec::new();
    for (index, start_tick) in [0u64, 480, 960].into_iter().enumerate() {
        let note_id = id(37);
        let spec = Spec {
            probability: Some(0.35),
            note_seed: 37,
            ..Spec::default()
        };
        let mut fixture = project(&spec);
        // 平移音符（**身份不变**，只动位置与摆放下的一小段时值）。
        if let Some(ClipPoolEntry {
            content: ClipContent::Midi { notes },
            ..
        }) = fixture.clip_pool.get_mut(&id(10))
            && let Some(note) = notes.get_mut(&note_id)
        {
            note.start_tick = start_tick;
            note.duration_ticks = 240;
        }
        let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("i.yeban"));
        let out = scratch.join(&format!("i{index}.wav"));
        let result = call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
        );
        assert_eq!(result["status"], "success", "{result}");
        verdicts.push(result["data"]["probability"]["notesSilenced"].clone());
    }
    assert_eq!(verdicts.len(), 3, "三次渲染各一条判定");
    assert!(
        verdicts.windows(2).all(|pair| pair[0] == pair[1]),
        "同一身份平移起点后判定必须不变, 实测 {verdicts:?}"
    );
}

/// 两次渲染**逐位相同**（概率判定不引入任何熵），且不同种子确实产出不同母带。
///
/// 可被什么注入破坏：把确定性哈希换成平台 RNG / 线程局部状态。
#[test]
fn probability_renders_are_bit_identical_and_seed_sensitive() {
    let scratch = Scratch::new("probability-determinism");
    let (first, _) = render_probability(&scratch, "once", Some(0.5), DEFAULT_RNG_SEED, 30);
    let (second, _) = render_probability(&scratch, "twice", Some(0.5), DEFAULT_RNG_SEED, 30);
    assert_eq!(
        first["data"]["masterDigest"], second["data"]["masterDigest"],
        "同输入两次渲染的母带摘要必须相同"
    );
    assert_eq!(
        first["data"]["sha256"], second["data"]["sha256"],
        "文件必须逐字节相同"
    );

    // 换一个**判定翻转**的种子 ⇒ 母带摘要必须跟着变（证明种子真的进了渲染）。
    let note_id = id(30);
    let decision = |seed: u64| {
        MidiNote {
            probability: Some(0.5),
            ..MidiNote::new(note_id, 0, 69, 1_920)
        }
        .triggers(seed)
    };
    let Some(other_seed) = (0u64..64).find(|seed| decision(*seed) != decision(DEFAULT_RNG_SEED))
    else {
        panic!("64 个种子里 0.5 的判定一次都没翻转 ⇒ 种子没被消费");
    };
    let (other, _) = render_probability(&scratch, "seed-flip", Some(0.5), other_seed, 30);
    assert_ne!(
        first["data"]["masterDigest"], other["data"]["masterDigest"],
        "判定翻转的种子必须产出不同的母带摘要: {other}"
    );
}

// ---------------------------------------------------------------------------
// 判据 16：连击（`ratchet`）展开 —— 格点与实时引擎同一条公式
// ---------------------------------------------------------------------------

/// 渲染一个"连击次数 / 概率触发 / 音符时值可调"的单音符夹具，返回（响应, 解码样本）。
///
/// 夹具形状与 [`render_probability`] 一致（Master + 一条 MIDI 轨 + 一个摆放），
/// 只多一个 `ratchet` 旋钮。
fn render_note(
    scratch: &Scratch,
    tag: &str,
    ratchet: Option<u8>,
    probability: Option<f32>,
    end_tick: u64,
) -> (Value, Vec<f32>) {
    let spec = Spec {
        ratchet,
        probability,
        end_tick,
        ..Spec::default()
    };
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&spec), &scratch.join(&format!("{tag}.yeban")));
    let out = scratch.join(&format!("{tag}.wav"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{tag}: {result}");
    let samples = verify_file_shape(&result, &out);
    (result, samples)
}

/// 一个音符被展开成**恰好 `ratchet` 个脉冲**，格点就是实时引擎的那条公式
/// （`step = duration_ticks / ratchet`，第 `p` 个脉冲起于 `p * step`）。
///
/// "真的重新触发"的机械证据：第 0 个脉冲在**没有前置声部**时起音 ⇒ 前 60 帧能量
/// 必须远低于脉冲中段；其余脉冲的起点必须与"同一音符**不连击**的长音"在同一帧上的
/// 60 帧能量**不同**（引擎的 ADSR 释放尾巴会叠在起点上，所以这里量的是"边界改变了
/// 信号"，⛔ 不是"起点更安静"——后者是已退役的线性包络正弦源的性质）。
///
/// ⚠ `#268` 的语义变化（对着代码读）：引擎音源在 `note.end_sample` 之后走 ADSR
/// release（默认 50 ms），因此相邻脉冲的尾巴会**重叠**；CLI 导出一直如此。
#[test]
fn ratchet_expands_one_note_into_exactly_n_pulses_on_the_engines_grid() {
    let scratch = Scratch::new("ratchet-expansion");
    let per_tick = frames_per_tick();
    let duration_ticks = 1_920u64;
    // 参照：同一音符**不连击** ⇒ 一个长音（起点上不会有重新起振）。
    let (_, plain_samples) = render_note(&scratch, "rplain", None, None, duration_ticks);
    for ratchet in [2u8, 3, 4, 6, 8, 16] {
        let pulses = usize::from(ratchet);
        let (result, samples) = render_note(
            &scratch,
            &format!("r{ratchet}"),
            Some(ratchet),
            None,
            duration_ticks,
        );
        // 机械读数: 排程音符数 = 脉冲数（每条都在响应里，不是估算）。
        assert_eq!(
            result["data"]["sources"][0]["notes"], pulses,
            "ratchet={ratchet}: 排程音符数必须等于脉冲数: {result}"
        );
        assert_eq!(
            result["data"]["sources"][0]["notesRatcheted"], 1,
            "ratchet={ratchet}: 必须有 1 个音符被登记为连击: {result}"
        );
        assert_eq!(
            result["data"]["sources"][0]["ratchetPulses"], pulses,
            "ratchet={ratchet}: 逐轨脉冲数: {result}"
        );
        assert_eq!(
            result["data"]["ratchet"]["notesExpanded"], 1,
            "ratchet={ratchet}: 顶层读数: {result}"
        );
        assert_eq!(
            result["data"]["ratchet"]["pulses"], pulses,
            "ratchet={ratchet}: 顶层脉冲数: {result}"
        );
        // 格点: 第 p 个脉冲起于 p * step 个 tick。
        let step_ticks = duration_ticks / u64::from(ratchet);
        assert!(step_ticks > 0, "夹具的步长必须为正");
        let body = window_rms(&samples, 2, (step_ticks as usize * per_tick) / 2, 1_000);
        assert!(body > 0.1, "ratchet={ratchet}: 脉冲中段必须真的有声音");
        for pulse in 0..pulses {
            let start = pulse * step_ticks as usize * per_tick;
            let head = window_rms(&samples, 2, start, 60);
            if pulse == 0 {
                assert!(
                    head < body * 0.3,
                    "ratchet={ratchet}: 第 0 个脉冲的起点 {start} 帧能量 {head:.6} \
                     必须显著低于脉冲中段 {body:.6}（没有前置声部 ⇒ 必须是新起音）"
                );
            } else {
                let plain_head = window_rms(&plain_samples, 2, start, 60);
                let relative = (head - plain_head).abs() / body.max(f64::MIN_POSITIVE);
                assert!(
                    relative > 0.02,
                    "ratchet={ratchet}: 脉冲 {pulse} 的起点 {start} 帧能量 {head:.6} \
                     必须与不连击的长音在同一帧的 {plain_head:.6} 不同（相对差 {relative:.6}）\
                     ⇒ 边界处确实重新触发了"
                );
            }
        }
        // 已经**做到**了 ⇒ 再报"没渲染"就是假话。
        assert!(
            !result["data"]["unsupported"]
                .as_array()
                .expect("unsupported")
                .iter()
                .any(|key| key == "noteRatchet"),
            "ratchet={ratchet}: 连击已展开, 不得再登记 noteRatchet: {result}"
        );
    }
}

/// 余数**不补**：整数除法算出的最后一个脉冲在音符时值**之前**结束。
///
/// ⚠ `#268`（对着代码读）：引擎音源在 `note.end_sample` 之后走 ADSR release
/// （默认 50 ms）⇒ 余数区间**不是**数字静音，而是释放尾巴。因此判据从
/// "尾段 ≤ 抖动底噪"改成"尾段峰值**低于**同一帧上'不连击长音'的峰值"：
/// - 用**向上**取整（`div_ceil`）或把最后一个脉冲拉到音符末端 ⇒ 尾段仍在 gate 内
///   ⇒ 峰值与长音的同一窗口**逐位相同** ⇒ 红；
/// - 正常（向下取整）⇒ 尾段已在 release ⇒ 峰值严格更低（默认 release 50 ms，
///   余数区间 25–50 帧 ⇒ 约 1–2% 的下降，远超 f32 噪声）。
#[test]
fn the_ratchet_grid_uses_integer_division_and_leaves_the_remainder_silent() {
    let scratch = Scratch::new("ratchet-remainder");
    let per_tick = frames_per_tick();
    // 三组都**有**余数（否则这条判据没有牙齿）。
    // ⚠ `#268`：引擎的 release 是 50 ms ⇒ 余数窗口（至少 100 帧 = 5% 释放）才
    // 足够把"已 gate off"与"还在 gate 内"分开；因此夹具取较大的 ratchet
    // （余数 = 4–10 tick = 100–250 帧）。
    for (ratchet, duration_ticks) in [(16u8, 1_000u64), (15, 1_000), (12, 1_000)] {
        let pulses = u64::from(ratchet);
        let step_ticks = duration_ticks / pulses;
        let remainder = duration_ticks - pulses * step_ticks;
        assert!(
            remainder > 0,
            "夹具 ({ratchet}, {duration_ticks}) 必须有余数, 否则判据无意义"
        );
        let (result, samples) = render_note(
            &scratch,
            &format!("rem{ratchet}-{duration_ticks}"),
            Some(ratchet),
            None,
            duration_ticks,
        );
        assert_eq!(result["data"]["sources"][0]["notes"], pulses, "{result}");
        let content_end = (pulses * step_ticks) as usize * per_tick;
        let note_end = duration_ticks as usize * per_tick;
        assert_eq!(
            samples.len() / 2,
            note_end,
            "母带长度 = 摆放时值（余数也占帧, 只是没有声音）"
        );
        // 参照：同一音符不连击（长音）在同一余数窗口的峰值。
        let (_, plain_samples) = render_note(
            &scratch,
            &format!("remplain{ratchet}-{duration_ticks}"),
            None,
            None,
            duration_ticks,
        );
        let window = note_end - content_end;
        let tail = window_rms(&samples, 2, content_end, window);
        let plain_tail = window_rms(&plain_samples, 2, content_end, window);
        println!(
            "### ratchet={ratchet} / {duration_ticks} tick: 余数窗口 RMS {tail:.9} \
             vs 长音 {plain_tail:.9}（相对 {:.6}）",
            tail / plain_tail
        );
        assert!(
            tail < plain_tail * 0.99,
            "ratchet={ratchet} / {duration_ticks} tick: 余数区间 \
             [{content_end}, {note_end}) 必须已在 release（RMS 至少低 1%）, \
             实测 {tail:.9} vs 长音 {plain_tail:.9}"
        );
        // 而脉冲中段是真声音 ⇒ 上面那条不是"整段都静音"的巧合。
        let body = window_rms(&samples, 2, (step_ticks as usize * per_tick) / 2, 200);
        assert!(
            body > 0.1,
            "ratchet={ratchet}: 脉冲中段必须真的有声音, 实测 RMS {body:.6}"
        );
    }
}

/// 连击**不引入熵**：同输入两次渲染逐位相同；且 `ratchet = 1` 与**缺省**必须
/// 逐字节等于加这个旋钮之前的默认夹具（钉死的摘要常量）。
#[test]
fn ratchet_renders_are_bit_identical_and_the_default_path_is_unchanged() {
    let scratch = Scratch::new("ratchet-determinism");
    let (first, _) = render_note(&scratch, "det-a", Some(4), None, 1_920);
    let (second, _) = render_note(&scratch, "det-b", Some(4), None, 1_920);
    assert_eq!(
        first["data"]["masterDigest"], second["data"]["masterDigest"],
        "同输入两次渲染的母带摘要必须相同"
    );
    assert_eq!(
        first["data"]["sha256"], second["data"]["sha256"],
        "产物文件必须逐字节相同"
    );
    // 缺省与 = 1 都是"没有连击": 逐位等于钉死的默认夹具常量。
    let (absent, _) = render_note(&scratch, "det-absent", None, None, 1_920);
    let (one, _) = render_note(&scratch, "det-one", Some(1), None, 1_920);
    for (tag, result) in [("absent", &absent), ("one", &one)] {
        assert_eq!(
            result["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
            "ratchet {tag}: 默认路径必须逐位不变"
        );
        assert_eq!(
            result["data"]["sha256"], DEFAULT_MASTER_SHA256,
            "ratchet {tag}: 默认路径的文件字节必须逐位不变"
        );
        assert_eq!(result["data"]["sources"][0]["notes"], 1, "{result}");
        assert_eq!(result["data"]["ratchet"]["notesExpanded"], 0, "{result}");
        assert_eq!(result["data"]["ratchet"]["pulses"], 0, "{result}");
        assert_eq!(result["data"]["unsupported"], json!([]), "{result}");
    }
    assert_eq!(absent["data"]["sha256"], one["data"]["sha256"]);
    // 连击真的改了母带 —— 否则"展开"是一句空话。
    assert_ne!(
        first["data"]["masterDigest"], absent["data"]["masterDigest"],
        "ratchet=4 与缺省的母带摘要必须不同: {first}"
    );
}

/// 被概率判定判为**不触发**的音符不产生任何脉冲：判定在展开**之前**，
/// 否则"静音的音符"会以连击脉冲的形式留下读数（`ratchetPulses` 不为 0）。
#[test]
fn a_note_that_does_not_trigger_contributes_no_ratchet_pulses() {
    let scratch = Scratch::new("ratchet-silenced");
    let (result, samples) = render_note(&scratch, "silent", Some(4), Some(0.0), 1_920);
    assert_eq!(
        result["data"]["probability"]["notesSilenced"], 1,
        "probability=0.0 的音符必须被判为不触发: {result}"
    );
    assert_eq!(result["data"]["sources"][0]["notes"], 0, "{result}");
    assert_eq!(
        result["data"]["sources"][0]["notesRatcheted"], 0,
        "{result}"
    );
    assert_eq!(result["data"]["sources"][0]["ratchetPulses"], 0, "{result}");
    assert_eq!(result["data"]["ratchet"]["notesExpanded"], 0, "{result}");
    assert_eq!(result["data"]["ratchet"]["pulses"], 0, "{result}");
    assert!(
        peak(&samples) <= DITHER_ONLY_PEAK,
        "被判为不触发的连击音符必须一点声音都不出 (只允许 TPDF 抖动): 实测峰值 {}",
        peak(&samples)
    );
}

// ---------------------------------------------------------------------------
// B1：导出物**不带作者**（口径裁定 = "维持现状"）
// ---------------------------------------------------------------------------

/// ⭐ **B1-a：音频导出的 `bext` 元数据**不含任何作者字段**。
///
/// ## 判据在设计上钉住的事实（裁定：音频/工程导出**不加**作者）
///
/// `RenderArtifact` 的 `bwf` 只写 `originator`（⭐ 字面量 `"Yeban DAW"` ＝ **软件名**，
/// ⛔ 不是作者）／`originatorReference`（工程 ULID）／日期时刻／coding history／响度哨兵。
/// ⭐ 给音频产物加作者会改**对外格式**（兼容/互操作成本）⇒ 裁定维持现状。
///
/// ## ✅ 正面锚点（防"导出成空 ⇒ 断言恒真"的假绿）
///
/// `originatorReference` 必须**等于夹具工程的 ULID** —— 没有这一条，一个把 `bwf` 写成
/// 空对象甚至删掉的改动也会让"无作者键"通过。
///
/// ## 什么改动会让它红（注入）
///
/// 在 `render.rs` 的 `bwf` 里插一个作者键（例如
/// `"author": project.author`、`"artist": …`、`"credit": …`、`"copyright": …`）
/// ⇒ 键名遍历命中 ⇒ 红。⚠ 断言遍历的是**实测键名**（`as_object().keys()`），
/// 不是手抄的键清单 ⇒ 加键必被抓。
#[test]
fn the_audio_export_carries_no_author_metadata() {
    let scratch = Scratch::new("bwf-no-author");
    let fixture = project(&Spec::default());
    let project_id = fixture.id.to_canonical_string();
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("demo.yeban"));
    let out = scratch.join("no-author.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");

    let bwf = rendered["data"]["bwf"].as_object().expect("bwf 对象");
    // ✅ 正面锚点：这一段真的写了元数据，而且写的是**这个工程**的 ULID。
    assert_eq!(
        bwf.get("originatorReference").and_then(Value::as_str),
        Some(project_id.as_str()),
        "`bext` 的 OriginatorReference 必须是工程的 ULID（`ARCH-FMT-001` 的映射）: {bwf:?}"
    );
    assert_eq!(
        bwf.get("originator").and_then(Value::as_str),
        Some("Yeban DAW"),
        "`originator` 是**软件名**（BWF 语义），⛔ 不是作者: {bwf:?}"
    );

    // ⭐ 核心：**实测键名**里不得出现任何作者语义的键。
    let forbidden = ["author", "artist", "credit", "copyright"];
    let offenders: Vec<&String> = bwf
        .keys()
        .filter(|key| {
            let lowered = key.to_ascii_lowercase();
            forbidden.iter().any(|needle| lowered.contains(needle))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "音频导出的 `bext` ⛔ 不得携带作者字段（裁定：维持现状）; 命中: {offenders:?} \
         (实测全部键: {:?})",
        bwf.keys().collect::<Vec<_>>()
    );
}

/// ⭐ **B1-a 的控制臂**：把**注入的工程作者**做成一个唯一标记，再渲染一次 ——
/// 该标记⛔ **不得出现在产物字节里**。
///
/// 为什么需要它（与上一条的分工）：上一条枚举 `bwf` 的**键**；这一条抓的是
/// "作者的值被塞进**别的**地方"（例如塞进 `codingHistory`、塞进一个自定义 chunk、
/// 或塞进 BWF 的 `Description`）—— 那种改动不会新增键名，因此上一条抓不到。
///
/// ## 什么改动会让它红（注入）
///
/// 任何把 `project.author` 写进容器字节的改动（`coding_history(...)` 里拼作者、
/// 新增一个带作者的 chunk、把 `Description` 填成作者）⇒ 标记出现在文件字节里 ⇒ 红。
/// ⚠ **前提是标记真的进了工程**：先断言 `yeban_edit_notes` 的 `setAuthor` 真的改了它
/// （否则这条判据会因为"作者压根没设置"而恒真 —— 那是本会话反复清的那一族）。
#[test]
fn the_audio_export_never_embeds_the_project_author_bytes() {
    const AUTHOR_MARKER: &str = "yeban-author-probe-0123456789abcdef";
    let scratch = Scratch::new("bwf-author-bytes");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    let edited = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": id(1).to_canonical_string(),
            "clipId": id(10).to_canonical_string(),
            "ops": [{"kind": "setAuthor", "author": AUTHOR_MARKER}],
        }),
    );
    assert_eq!(edited["status"], "success", "{edited}");
    // ⚠ `yeban_edit_notes` **只建提案**（⛔ 不直接改工程）⇒ 必须再合并一次。
    let proposal = edited["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("提案身份");
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "设置作者（B1 判据夹具）" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    // ⭐ 前置：标记**真的**进了工程（否则下面的"字节里没有它"是恒真的空话）。
    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("活跃工程")
            .author,
        AUTHOR_MARKER,
        "`setAuthor` 必须真的把作者写进工程，否则本条判据没有前提"
    );

    let out = scratch.join("author-bytes.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");

    let bytes = fs::read(&out).expect("读产物");
    // ✅ 正面锚点：产物非空且是 RIFF 容器 ⇒ "标记不在"不是"文件是空的"。
    assert!(bytes.len() > 1024, "产物必须有内容: {} 字节", bytes.len());
    assert_eq!(&bytes[..4], b"RIFF", "WAV 必须以 RIFF 开头");
    assert!(
        !bytes
            .windows(AUTHOR_MARKER.len())
            .any(|window| window == AUTHOR_MARKER.as_bytes()),
        "⭐ 工程作者 `{AUTHOR_MARKER}` 出现在音频产物字节里了 —— \
         裁定是「音频/工程导出不加作者」; ⛔ 不要把它写进容器"
    );
}

/// 本地 base64 解码（RFC 4648 §4，只做本文件用得到的那一面）。
///
/// ⚠ **为什么这是测试本地的一份**：MCP 只公开了**编码**侧
/// （`yeban_mcp::domain::export_midi::base64_encode`），没有解码侧。
/// ⚠ 我**实测否决**过一个"不解码"的替代方案：拿 `base64_encode(marker)` 的输出去
/// 在返回的 `content` 里找子串 —— **base64 不是子串保序的**（实测：把标记前置
/// 0/1/2 字节偏移后，编码片段**全部不命中**）⇒ 那种断言**无牙**。
/// ⇒ 要抓"任意新元事件里塞了作者"，就必须**回到真字节**上找，
/// 因此这里与 `tests/extension_tools.rs` 的 `decode_base64` 同源同职责（判据本地）。
fn decode_base64_for_assertions(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            other => panic!("非法的 base64 字符: {other}"),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xFF).expect("一个字节"));
        }
    }
    out
}

/// ⭐ **B1-b：MIDI 导出的字节**不含工程作者**。
///
/// ## 判据在设计上钉住的事实（裁定："若将来要加作者 ⇒ 只加在 MIDI" = **未来选项**）
///
/// ⭐ 今天 MIDI 导出**也不写作者**：`yeban-midi/src/export.rs` 只从工程取 `bpm` 与拍号
/// 生成 conductor 轨（`tempo_map`），`author` 在 `export.rs`／`midi.rs`／
/// `export_midi.rs` 三个文件里**零命中**。⭐ 本条把"今天不写"钉住 ⇒ 将来有人真去加，
/// 会**先红**，从而被迫显式改这条判据（那正是"明示选择"的机制）。
///
/// ## 做法（为什么不是"编码标记再找子串"）
///
/// 返回的 `content` 是 base64 ⇒ 解回**真字节**（本地解码器，见其文档），
/// 判据 13：[ARCH-EXT-002] 工程作者在 MIDI 导出中作为 Conductor 轨（轨 0）版权元事件（FF 02）写入
///
/// 历史背景：早期曾裁定「维持现状（MIDI 也不写作者）」，并以负向断言防范泄漏；
/// 在落地 [ARCH-EXT-002] 后，工程作者正式作为 SMF Conductor 轨标准版权通知（FF 02, tick 0）导出，
/// 且被 `yeban_import_midi` / `yeban_midi::parse_smf` 往返读回。
/// 此处显式更新判据为正向断言：
/// 1. 作者子串必须在 SMF 导出字节中存在；
/// 2. `yeban_midi::midi::parse_smf` 解析导出的字节后，`parsed.copyrights` 中必须存在且仅存在一条轨 0 tick 0 的版权记录，内容等于作者标记。
#[test]
fn the_midi_export_embeds_the_project_author_as_conductor_copyright() {
    const AUTHOR_MARKER: &str = "yeban-author-probe-midi-0123456789abcdef";
    let scratch = Scratch::new("midi-author-bytes");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    let edited = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": id(1).to_canonical_string(),
            "clipId": id(10).to_canonical_string(),
            "ops": [{"kind": "setAuthor", "author": AUTHOR_MARKER}],
        }),
    );
    assert_eq!(edited["status"], "success", "{edited}");
    let proposal = edited["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("提案身份");
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal, "commitMessage": "设置作者（B1-b 判据夹具）" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    // ⭐ 前置：标记**真的**进了工程。
    assert_eq!(
        dispatcher
            .domain()
            .active_project()
            .expect("活跃工程")
            .author,
        AUTHOR_MARKER,
        "`setAuthor` 必须真的把作者写进工程，否则本条判据没有前提"
    );

    let exported = call_tool(&mut dispatcher, &auth, "yeban_export_midi", json!({}));
    assert_eq!(exported["status"], "success", "{exported}");
    let content = exported["data"]["content"].as_str().expect("base64 正文");
    let bytes = decode_base64_for_assertions(content);
    // ✅ 正面锚点：真字节非空、且是 SMF（`MThd`）⇒ "标记不在"不是"内容为空"。
    assert!(
        bytes.len() > 14,
        "导出的 SMF 必须有内容: {} 字节",
        bytes.len()
    );
    assert_eq!(&bytes[..4], b"MThd", "SMF 必须以 MThd 开头");
    assert_eq!(
        u64::try_from(bytes.len()).expect("尺寸"),
        exported["data"]["bytes"].as_u64().expect("bytes"),
        "解回来的长度必须等于报出的字节数（证明解码器与产出一致，不是空解）"
    );
    assert!(
        bytes
            .windows(AUTHOR_MARKER.len())
            .any(|window| window == AUTHOR_MARKER.as_bytes()),
        "⭐ [ARCH-EXT-002] 工程作者 `{AUTHOR_MARKER}` 必须作为元事件字节写入导出的 SMF"
    );
    let parsed = yeban_midi::midi::parse_smf(&bytes).expect("导出的 SMF 必须能被 parse_smf 解析");
    assert_eq!(
        parsed.copyrights.len(),
        1,
        "导出的 SMF 应当包含且仅包含 1 条版权声明元事件: {:?}",
        parsed.copyrights
    );
    assert_eq!(
        parsed.copyrights[0].track, 0,
        "版权声明必须在 Conductor 轨（轨 0）"
    );
    assert_eq!(parsed.copyrights[0].tick, 0, "版权声明必须在 tick 0");
    assert_eq!(
        parsed.copyrights[0].text.as_deref(),
        Some(AUTHOR_MARKER),
        "版权声明文本必须与工程作者严格一致"
    );
}

// ---------------------------------------------------------------------------
// 判据 14（#175 / #174 坑⑧）：导出**削波**必须可见
// ---------------------------------------------------------------------------

/// 过载工程 ⇒ `clippedSamples > 0` ＋ `truePeakDbtp > 0` ＋ `headroomDb < 0`。
///
/// #174 实测：响应只给 `peak.before = 1.5748`，文件里 **6134 个样本**被钳在 `±1.0`，
/// 而调用方**无法**从峰值推出"我导出的是一份削波文件"。本条钉死三个新读数，
/// 并用**独立解码**（[`decode_i24`]）核对文件里真的有贴在满量程的样本。
#[test]
fn a_clipping_master_reports_clipped_samples_and_true_peak() {
    let scratch = Scratch::new("clip-visible");
    // 满力度 + +24 dB 推子 ⇒ 浮点母带远超满量程（实测 `peak.before` ≈ 11）。
    let loud = Spec {
        velocity: 127,
        volume_db: 24.0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&loud), &scratch.join("loud.yeban"));
    let path = scratch.join("loud.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    println!(
        "### 过载工程的读数（逐字）\n{}",
        serde_json::to_string_pretty(data).expect("pretty")
    );

    let peak_before = data["peak"]["before"].as_f64().expect("peak.before");
    assert!(
        peak_before > 1.0,
        "夹具必须真的过载（峰值 > 1.0），实测 {peak_before}"
    );
    let clipped = data["clippedSamples"]
        .as_u64()
        .expect("clippedSamples 必须是整数");
    assert!(
        clipped > 0,
        "过载工程必须报出被 24-bit 量化器钳住的样本数，实际 {clipped}"
    );
    let true_peak = data["truePeakDbtp"]
        .as_f64()
        .expect("truePeakDbtp 必须是数");
    assert!(
        true_peak > 0.0,
        "真峰值必须 > 0 dBTP（过载），实测 {true_peak}"
    );
    let headroom = data["headroomDb"].as_f64().expect("headroomDb 必须是数");
    assert!(
        (headroom + true_peak).abs() < 1.0e-6,
        "headroomDb 必须等于 -truePeakDbtp：{headroom} vs {}",
        -true_peak
    );
    assert!(headroom < 0.0, "过载 ⇒ 负余量，实测 {headroom}");

    // 文件里**真的**有贴在满量程端点的样本（独立解码，不用生产代码）。
    let samples = verify_file_shape(&rendered, &path);
    let full_scale = 8_388_607.0f32 / 8_388_608.0;
    let clamped = samples
        .iter()
        .filter(|sample| sample.abs() >= full_scale)
        .count();
    assert!(
        clamped > 0,
        "写出的文件里必须有钳到满量程端点的样本（否则 '削波' 是假读数）"
    );

    // ⭐ `peak.before/after` 的语义必须**写在响应里**（#174 坑⑧的第二半）。
    let semantics = data["peak"]["semantics"]
        .as_str()
        .expect("peak.semantics 必须是字符串");
    assert!(semantics.contains("归一化"), "{semantics}");
    assert!(semantics.contains("不是文件峰值"), "{semantics}");
    assert!(semantics.contains("不是真峰值"), "{semantics}");
}

/// 普通工程 ⇒ `clippedSamples == 0` ＋ `truePeakDbtp <= 0` ＋ `headroomDb >= 0`。
///
/// 这一条挡住"永远报一个正数"的假读数：同一份夹具（默认力度 / 0 dB 推子）必须干净。
#[test]
fn a_normal_master_reports_zero_clipped_samples_and_no_overshoot() {
    let scratch = Scratch::new("clip-normal");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("normal.yeban"));
    let path = scratch.join("normal.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    println!(
        "### 普通工程的削波读数（逐字）: clippedSamples={} truePeakDbtp={} headroomDb={} peak.before={} peak.after={}",
        data["clippedSamples"],
        data["truePeakDbtp"],
        data["headroomDb"],
        data["peak"]["before"],
        data["peak"]["after"],
    );
    assert_eq!(data["clippedSamples"], 0, "普通工程不得报削波样本: {data}");
    let true_peak = data["truePeakDbtp"]
        .as_f64()
        .expect("truePeakDbtp 必须是数");
    assert!(
        true_peak <= 0.0,
        "普通工程的真峰值必须 <= 0 dBTP，实测 {true_peak}"
    );
    let headroom = data["headroomDb"].as_f64().expect("headroomDb 必须是数");
    assert!(headroom >= 0.0, "普通工程余量必须 >= 0 dB，实测 {headroom}");
}

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#225`：削波预警 ＋ 建议 trim（⛔ 不自动改增益）
// ---------------------------------------------------------------------------
//
// ## 这一节量什么（对象 ＋ 单位）
//
// | 量 | 来源 | 单位 |
// | :--- | :--- | :--- |
// | `warnings[]` 的条数 | `data.warnings`（结果质量提示） | 条 |
// | `suggestedTrimDb` | 预警字段（建议把母带增益减多少） | dB（负值 = 减） |
// | `sources[].peak` | 每个源节点输出的样本峰值 | 满刻度线性幅度 |
// | `sources[].peakDbfs` | 同一个峰值的 dBFS 读数 | dBFS |
// | `loudestSource.track` | 逐源峰值最大的那条轨 | 字符串 |
//
// ## 为什么这几条必须一起写
//
// 只断言"有 warnings 字段"对缺陷是**瞎的**：恒报一条空警告也能通过。
// 因此这里同时钉住 ① 削波时**恰好一条**（且带公式与最响源）、② 不削波时**空数组**、
// ③ 加预警前后整文件 `sha256` **逐字节相同**（用**加预警之前**在 `main` 上测到的常量）、
// ④ 两源工程里 `loudestSource` 真的指向更响的那条轨（不是"只有一条源所以永远对"）。

/// 过载夹具（`velocity=127` ＋ `volume_db=+24`）的 RIFF **文件字节** SHA-256
/// —— 在加 `#225` 预警**之前**（`main` @ 78e92246）实测、之后照抄的锚。
///
/// 它证明"预警只提示、不动音频"：如果探针写了样本、改了增益或改了落盘顺序，
/// 这个值立刻变红。
///
/// **`#255` 重钉（`bext` 奇长度互通修复）**：该夹具的 `CodingHistory` 是奇数长度,
/// 写入器现在把 NUL 终止符计入 `bext` 负载 ⇒ 长度字段 +1。母带样本摘要
/// （`CLIPPING_MASTER_DIGEST`）逐位未变。
///
/// **`#268` 重钉（`ADR-0011` 引擎音色）**：MCP 的 MIDI 音源从正弦换成 `SynthEngine`
/// ⇒ 母带样本摘要 `246bb7f7…` → `d01ba94b…`、文件摘要 `210876d6…` → `5b5f2910…`、
/// `clippedSamples` `91808` → `95164`、`truePeakDbtp` `24.000000` → `23.886497`。
/// 预警只提示、不动音频这条性质**未变**（本夹具仍用上面两个新常量逐字节钉住）。
const CLIPPING_MASTER_SHA256: &str =
    "5b5f291094cf4f6d8baf997f782bf4a8c7ca6d6fa4fcc177fa81b091292f2f52";

/// 同一份过载夹具的**母带样本位级摘要**（也测自加预警之前）。
const CLIPPING_MASTER_DIGEST: &str =
    "d01ba94b29bc8b2688bb4994f73fece1a996f2e441791343e7c8d8e570d1621a";

/// 过载工程 ⇒ `data.warnings[]` **恰好一条** `exportClipping`，带
/// `clippedSamples` / `truePeakDbtp` / **建议 trim** / **最响的源**。
#[test]
fn a_clipping_master_gets_a_clipping_warning_with_a_trim_suggestion() {
    let scratch = Scratch::new("clip-warning");
    let loud = Spec {
        velocity: 127,
        volume_db: 24.0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) = dispatcher_with(&project(&loud), &scratch.join("loud.yeban"));
    let path = scratch.join("loud.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    println!(
        "### #225 过载工程（逐字）\n{}",
        serde_json::to_string_pretty(data).expect("pretty")
    );

    let warnings = data["warnings"]
        .as_array()
        .expect("warnings 必须是数组（不削波时是空数组）");
    assert_eq!(
        warnings.len(),
        1,
        "过载工程必须有**恰好一条**削波预警: {data}"
    );
    let warning = &warnings[0];
    assert_eq!(warning["code"], "exportClipping", "{warning}");
    assert_eq!(warning["severity"], "warning", "{warning}");
    assert_eq!(
        warning["blocking"], false,
        "预警不得阻断成功导出: {warning}"
    );
    assert_eq!(
        warning["clippedSamples"], data["clippedSamples"],
        "{warning}"
    );
    assert_eq!(warning["truePeakDbtp"], data["truePeakDbtp"], "{warning}");
    assert_eq!(warning["headroomDb"], data["headroomDb"], "{warning}");

    // ④ 建议值可算：公式逐字 + 按公式验算 + "减完不削波、最多多减 0.5 dB"。
    assert_eq!(
        warning["suggestedTrimDbFormula"], "suggestedTrimDb = -(ceil(truePeakDbtp * 2) / 2)",
        "{warning}"
    );
    let true_peak = warning["truePeakDbtp"]
        .as_f64()
        .expect("truePeakDbtp 必须是数");
    assert!(true_peak > 0.0, "夹具必须过载，实测 {true_peak}");
    let suggested = warning["suggestedTrimDb"]
        .as_f64()
        .expect("suggestedTrimDb 必须是数");
    let expected = -((true_peak * 2.0).ceil() / 2.0);
    assert!(
        (suggested - expected).abs() < 1.0e-9,
        "建议值必须等于公式: expected {expected}, actual {suggested}"
    );
    assert!(
        true_peak + suggested <= 1.0e-6,
        "按建议减完不得再削波: truePeak={true_peak}, trim={suggested}"
    );
    assert!(
        true_peak + suggested >= -0.5 - 1.0e-6,
        "最多多减 0.5 dB: truePeak={true_peak}, trim={suggested}"
    );

    // ② 每源峰值 + 点名最响的源。
    let sources = data["sources"].as_array().expect("sources");
    assert!(!sources.is_empty(), "过载母带不可能没有源: {data}");
    for source in sources {
        let peak = source["peak"]
            .as_f64()
            .unwrap_or_else(|| panic!("sources[].peak 必须是数: {source}"));
        assert!(peak > 0.0, "这条源的峰值必须 > 0: {source}");
        assert!(
            source["peakDbfs"].is_number(),
            "sources[].peakDbfs 必须是数: {source}"
        );
    }
    let loudest = &warning["loudestSource"];
    assert_eq!(loudest["track"], "Lead", "最响的源必须是 Lead: {warning}");
    assert_eq!(
        loudest["node"], data["sources"][0]["node"],
        "单源夹具里最响的源就是唯一那条源: {warning}"
    );
    assert!(
        loudest["peakDbfs"].as_f64().expect("peakDbfs") > 0.0,
        "最响的源自己也过了满量程: {warning}"
    );
    assert!(
        loudest["suggestedSourceTrimDb"]
            .as_f64()
            .expect("suggestedSourceTrimDb")
            < 0.0,
        "最响的源必须给出负的 trim 建议: {warning}"
    );
    // `hint` 必须**逐字**说清"不自动改增益"（agent 读得到的那一句）。
    let hint = warning["hint"].as_str().expect("hint 必须是字符串");
    assert!(hint.contains("不自动改增益"), "{hint}");
    assert!(hint.contains("clippedSamples"), "{hint}");
}

/// ② 不削波 ⇒ **没有**那条预警（`warnings == []`），证明不是恒报。
#[test]
fn a_normal_master_reports_an_empty_warnings_array() {
    let scratch = Scratch::new("clip-warning-normal");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("normal.yeban"));
    let path = scratch.join("normal.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    println!(
        "### #225 普通工程（逐字）: clippedSamples={} truePeakDbtp={} warnings={}",
        data["clippedSamples"], data["truePeakDbtp"], data["warnings"]
    );
    assert_eq!(data["clippedSamples"], 0, "夹具必须不削波: {data}");
    assert_eq!(
        data["warnings"],
        json!([]),
        "不削波时 warnings 必须是空数组（⛔ 不是恒报）: {data}"
    );
}

/// ③ ⛔ 不改音频：同一份过载工程，加预警前后整文件 `sha256`（与母带摘要）逐字节相同。
///
/// 两个常量都在 `main` @ 78e92246（**加预警之前**）实测，运行时的响应必须与它们相等。
/// 这一条与上面那条**同一次响应**里还断言了 `warnings.len() == 1` ——
/// 证明"发生预警"与"字节不变"是同一份产物上的两件事，而不是两次跑的巧合。
#[test]
fn the_clipping_warning_does_not_change_a_single_byte() {
    let scratch = Scratch::new("clip-warning-bytes");
    let loud = Spec {
        velocity: 127,
        volume_db: 24.0,
        ..Spec::default()
    };
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&loud), &scratch.join("loud-bytes.yeban"));
    let path = scratch.join("loud-bytes.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    assert_eq!(
        data["warnings"].as_array().map(Vec::len),
        Some(1),
        "这一条必须在**真有一条预警**的响应上量字节: {data}"
    );
    assert_eq!(
        data["sha256"], CLIPPING_MASTER_SHA256,
        "加预警前后整文件 sha256 必须逐字节相同"
    );
    assert_eq!(
        data["masterDigest"], CLIPPING_MASTER_DIGEST,
        "母带样本的位级摘要也必须逐位相同"
    );
    // 落盘字节也不能被改写：磁盘上的文件摘要 == 响应里的常量。
    assert_eq!(
        file_sha256(&path),
        CLIPPING_MASTER_SHA256,
        "磁盘上的母带必须与加预警之前的字节相同"
    );
}

/// ②b 两源工程 ⇒ `loudestSource` 真的指向更响的那条轨（不是"只有一条源"）。
#[test]
fn the_loudest_source_is_the_loudest_track() {
    let scratch = Scratch::new("clip-warning-loudest");
    // Lead +6 dB / Pad −18 dB ⇒ Lead 的逐源峰值约为 Pad 的 16 倍，母带因此削波。
    let (mut dispatcher, auth) = dispatcher_with(
        &two_track_clip_project(6.0, -18.0),
        &scratch.join("two.yeban"),
    );
    let path = scratch.join("two.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    let sources = data["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 2, "两轨夹具必须报两条源: {data}");
    let lead = sources
        .iter()
        .find(|source| source["track"] == "Lead")
        .expect("Lead 必须在 sources 里");
    let pad = sources
        .iter()
        .find(|source| source["track"] == "Pad")
        .expect("Pad 必须在 sources 里");
    let lead_peak = lead["peak"].as_f64().expect("lead peak");
    let pad_peak = pad["peak"].as_f64().expect("pad peak");
    println!(
        "### #225 两源工程（逐字）: lead.peak={lead_peak} lead.peakDbfs={} pad.peak={pad_peak} pad.peakDbfs={} warnings={}",
        lead["peakDbfs"], pad["peakDbfs"], data["warnings"]
    );
    assert!(
        lead_peak > pad_peak,
        "Lead (+6 dB) 必须比 Pad (−18 dB) 响: {lead_peak} vs {pad_peak}"
    );
    let warning = &data["warnings"][0];
    assert_eq!(warning["code"], "exportClipping", "{warning}");
    assert_eq!(
        warning["loudestSource"]["track"], "Lead",
        "预警必须点名更响的 Lead: {warning}"
    );
    assert_eq!(
        warning["loudestSource"]["node"], lead["node"],
        "点名的 node 必须是 Lead 的 node: {warning}"
    );
    // 最响源的 trim 建议 = 同一个公式作用在它的 peakDbfs 上。
    let lead_dbfs = lead["peakDbfs"].as_f64().expect("lead peakDbfs");
    let expected = -((lead_dbfs * 2.0).ceil() / 2.0);
    let suggested = warning["loudestSource"]["suggestedSourceTrimDb"]
        .as_f64()
        .expect("suggestedSourceTrimDb");
    assert!(
        (suggested - expected).abs() < 1.0e-9,
        "逐源建议必须同一条公式: expected {expected}, actual {suggested}"
    );
}

/// ① 复跑 `#224` 的实测场景：**不加任何推子**，`open_project create` ⇒
/// `propose_section` ⇒ `merge` ⇒ `render_master` —— 响应必须带削波预警。
///
/// 这是本单的**起因**：agent 编完直接导出就会削波，而工具面此前一个字节都不提。
#[test]
fn a_no_fader_project_gets_a_clipping_warning_through_the_tool_chain() {
    let scratch = Scratch::new("no-fader-clip");
    let (mut dispatcher, auth) = fresh_dispatcher();
    let project_path = scratch.join("no-fader.yeban");
    let created = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": project_path.display().to_string(),
            "create": true,
            "title": "No Fader",
            "bpm": 120.0,
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let proposed = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({ "sectionName": "Intro", "stylePreset": "pop", "bars": 2 }),
    );
    assert_eq!(proposed["status"], "success", "{proposed}");
    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "#225 no fader" }),
    );
    assert_eq!(merged["status"], "success", "{merged}");

    // ⭐ `G6`（`ADR-0026`）把种子轨出厂电平降到 −12 dB、生成声部降到 −22…−28 dB
    // ⇒ "谁都没碰推子"的默认链**不再**削波。`#224` 的前提是**过响的混音**，
    // 不是出厂默认值：这里逐轨读数后把**除主总线外**所有推子显式推回 0 dB
    // （= 修复前的出厂值），再让这条**被手动推满**的工程走同一条导出路径。
    let master_id = created["data"]["seed"]["masterBusTrackId"]
        .as_str()
        .expect("masterBusTrackId")
        .to_owned();
    let queried = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["tracks"]}),
    );
    assert_eq!(queried["status"], "success", "{queried}");
    let tracks = queried["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks");
    let targets: Vec<&String> = tracks
        .keys()
        .filter(|id| id.as_str() != master_id)
        .collect();
    assert!(
        !targets.is_empty(),
        "夹具必须至少有一条非总线音轨: {queried}"
    );
    let ops: Vec<_> = targets
        .iter()
        .map(|id| {
            json!({"kind": "setParam", "lane": "TrackVolume",
                   "trackId": id.as_str(), "value": 0.0})
        })
        .collect();
    let pinned = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        // ⭐ 顶层 `trackId` 是**入参 schema** 的必填口径（本批每条都自带
        // `ops[].trackId`，代码侧走占位身份、不读顶层值）。
        json!({"trackId": targets[0].as_str(), "ops": ops}),
    );
    assert_eq!(pinned["status"], "success", "{pinned}");
    let pinned_id = pinned["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged_pins = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": pinned_id, "commitMessage": "#224 pin faders"}),
    );
    assert_eq!(merged_pins["status"], "success", "{merged_pins}");

    let wav = scratch.join("no-fader.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": wav.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    let warnings = data["warnings"].as_array().expect("warnings");
    println!(
        "### #224 式无推子工程（逐字）: clippedSamples={} truePeakDbtp={} headroomDb={} warnings={}",
        data["clippedSamples"],
        data["truePeakDbtp"],
        data["headroomDb"],
        serde_json::to_string(warnings).expect("warnings")
    );
    assert!(
        data["clippedSamples"].as_u64().unwrap_or(0) > 0,
        "#224 的夹具必须真的削波（否则本条没有前提）: {data}"
    );
    assert_eq!(warnings.len(), 1, "无推子工程必须有一条削波预警: {data}");
    let warning = &warnings[0];
    assert_eq!(warning["code"], "exportClipping", "{warning}");
    assert_eq!(
        warning["clippedSamples"], data["clippedSamples"],
        "{warning}"
    );
    assert!(
        warning["suggestedTrimDb"]
            .as_f64()
            .is_some_and(|value| value < 0.0),
        "必须给出负的 trim 建议: {warning}"
    );
    assert!(
        warning["loudestSource"]["track"].is_string(),
        "必须点名最响的源: {warning}"
    );
    // ⭐ 这条实测很重要：`#224` 那种**多源求和**的工程里，最响的**单条源**
    // 自己可能没过满量程 ⇒ 逐源建议是 `0.0`，`hint` 必须明说"过载来自求和"。
    let loudest_dbfs = warning["loudestSource"]["peakDbfs"].as_f64();
    let source_trim = warning["loudestSource"]["suggestedSourceTrimDb"]
        .as_f64()
        .expect("suggestedSourceTrimDb");
    if loudest_dbfs.is_some_and(|value| value <= 0.0) {
        assert_eq!(
            source_trim, 0.0,
            "单条源没过满量程 ⇒ 逐源 trim 建议必须是 0: {warning}"
        );
        assert!(
            warning["hint"].as_str().expect("hint").contains("多源求和"),
            "必须说清过载来自求和、单独减最响源没用: {warning}"
        );
    }
}

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#221`：`TrackV3.sampler` 真的被渲染（验收 `#220` 的缺陷 ① ②）
// ---------------------------------------------------------------------------
//
// ## 这一节量什么（对象 ＋ 单位）
//
// | 量 | 来源 | 单位 |
// | :--- | :--- | :--- |
// | `sha256` | `data.sha256`（母带文件字节） | 64 位十六进制 |
// | `peak.before` | `data.peak.before`（抖动/量化**之前**的浮点母带峰值） | 满刻度线性幅度 |
// | `sources[].sampler.label` | 本单新增的 per-track 读数 | 与 app `--export-wav` 同形的 `sfz(...)` 行 |
// | `sources[].kind` | 音频源种类 | `sfz-sampler` / `engine-instrument` |
//
// ## 为什么这三条判据必须一起写
//
// `#220` 的缺陷 ② 是"**绑了采样器与去掉 sampler 导出逐字节相同**，且 `unsupported=[]`"。
// 只断言"能渲染成功"对这条缺陷是**瞎的** —— 修复前它也成功。所以这里的承重断言是
// **不相等**：三个 `sha256` 两两不同、峰值有差异、且每个响应都带 per-track `sfz(...)`。

/// 一条**采样器轨**的测试 SFZ：单区域，`key=69`（夹具音符的音高），指向给定的样本文件。
fn sampler_sfz_body(sample_file: &str) -> String {
    format!("<region> sample={sample_file} key=69 pitch_keycenter=69\n")
}

/// 手写一份 24-bit 单声道 PCM WAV（常量值；⛔ 不用被测写入器自证）。
fn write_constant_wav(path: &Path, value: f64, frames: usize, sample_rate: u32) {
    let scaled = (value * ((1_i32 << 23) - 1) as f64).round() as i32;
    let mut data = Vec::with_capacity(frames * 3);
    for _ in 0..frames {
        let bytes = scaled.to_le_bytes();
        data.extend_from_slice(&bytes[..3]);
    }
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::try_from(36 + data.len()).expect("小").to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 3).to_le_bytes());
    out.extend_from_slice(&3_u16.to_le_bytes());
    out.extend_from_slice(&24_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::try_from(data.len()).expect("小").to_le_bytes());
    out.extend_from_slice(&data);
    fs::write(path, &out).expect("写常量样本夹具");
}

/// 造两份**不同**的采样器（A = 0.5 常量样本，B = 0.25 常量样本），返回 `(A, B)` 路径。
///
/// 为什么用常量：峰值可以由测试**独立算出**（0.5 与 0.25），不依赖被测渲染器的任何读数
/// —— 这样"峰值真的变了"不是自我确认。
fn two_samplers(scratch: &Scratch) -> (String, String) {
    let a_dir = scratch.join("sampler-a");
    let b_dir = scratch.join("sampler-b");
    fs::create_dir_all(&a_dir).expect("建 A 目录");
    fs::create_dir_all(&b_dir).expect("建 B 目录");
    write_constant_wav(&a_dir.join("a.wav"), 0.5, 48_000, 48_000);
    write_constant_wav(&b_dir.join("b.wav"), 0.25, 48_000, 48_000);
    fs::write(a_dir.join("a.sfz"), sampler_sfz_body("a.wav")).expect("写 A.sfz");
    fs::write(b_dir.join("b.sfz"), sampler_sfz_body("b.wav")).expect("写 B.sfz");
    (
        a_dir.join("a.sfz").display().to_string(),
        b_dir.join("b.sfz").display().to_string(),
    )
}

/// 把夹具工程的那条 MIDI 轨绑上采样器（`None` = 不绑）。
fn project_with_sampler(sampler: Option<&str>) -> YebanProjectV1 {
    let mut project = project(&Spec::default());
    let lead = id(2);
    project
        .tracks
        .get_mut(&lead)
        .expect("夹具必须有 Lead 轨")
        .sampler = sampler.map(|path| yeban_model::SamplerBinding {
        note_octave_override: None,
        path: path.to_owned(),
    });
    project.validate().expect("夹具工程必须合法");
    project
}

/// 渲染一次并返回 `(sha256, peakBefore, 响应)`。
fn render_once(scratch: &Scratch, tag: &str, project: &YebanProjectV1) -> (String, f64, Value) {
    let (mut dispatcher, auth) = dispatcher_with(project, &scratch.join(&format!("{tag}.yeban")));
    let out = scratch.join(&format!("{tag}.wav"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{tag}: {result}");
    let sha = result["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let peak = result["data"]["peak"]["before"]
        .as_f64()
        .expect("peak.before");
    (sha, peak, result)
}

/// ⭐ 判据 3：**同一工程** ① 无 sampler ② 绑 A ③ 绑 B ⇒ 三个 `sha256` 互不相同、
/// 峰值有差异、每次响应都带 per-track `sfz(...)` 读数（`silent=0` / `missing=[]`）。
///
/// 注入（实测红）：把 [`crate::domain::render`] 里 `build_source` 的 `sampler` 段删掉
/// （= 回到 `#220` 缺陷 ② 的代码形状）⇒ `sha256` 三者**全相等**、峰值全相等、
/// `sources[].sampler` 全为 `null` ⇒ 本判据当场红。
#[test]
fn a_bound_sampler_changes_the_export_and_the_per_track_reading_says_so() {
    let scratch = Scratch::new("sampler-three-way");
    let (a, b) = two_samplers(&scratch);
    let no_sampler = project_with_sampler(None);
    let with_a = project_with_sampler(Some(&a));
    let with_b = project_with_sampler(Some(&b));

    let (sha_none, peak_none, none) = render_once(&scratch, "none", &no_sampler);
    let (sha_a, peak_a, resp_a) = render_once(&scratch, "a", &with_a);
    let (sha_b, peak_b, resp_b) = render_once(&scratch, "b", &with_b);

    println!("### 三个 sha256（逐字）: 无sampler={sha_none} 绑A={sha_a} 绑B={sha_b}");
    println!("### 三个峰值: 无sampler={peak_none:.9} 绑A={peak_a:.9} 绑B={peak_b:.9}");
    println!(
        "### A 的 per-track 读数: kind={} label={}",
        resp_a["data"]["sources"][0]["kind"], resp_a["data"]["sources"][0]["sampler"]["label"]
    );
    println!(
        "### B 的 per-track 读数: kind={} label={}",
        resp_b["data"]["sources"][0]["kind"], resp_b["data"]["sources"][0]["sampler"]["label"]
    );

    // ① 三个文件**两两不同**（这是 `#220` 缺陷 ② 的正面证据）。
    assert_ne!(sha_none, sha_a, "绑了采样器的导出必须与'不绑'不同");
    assert_ne!(sha_none, sha_b, "绑了采样器的导出必须与'不绑'不同");
    assert_ne!(sha_a, sha_b, "两个**不同**的采样器必须导出不同的字节");
    // ② 峰值也必须有差异（独立性：sha 会因容器元数据不同而不同，峰值不会）。
    assert_ne!(
        peak_a.to_bits(),
        peak_b.to_bits(),
        "A(0.5 常量) 与 B(0.25 常量) 的峰值必须不同: {peak_a} vs {peak_b}"
    );
    assert_ne!(
        peak_none.to_bits(),
        peak_a.to_bits(),
        "无采样器 vs A 的峰值必须不同"
    );
    // ③ 峰值比例可以**独立算出**：两份样本是 0.5 与 0.25 常量、区域参数完全相同
    //    ⇒ 峰值之比必须是 2.0（`amp_veltrack` 那一档对两个音符是**同一个**乘子，
    //    因此被比例消掉 —— 这正是"不自我确认"的写法）。
    let ratio = peak_a / peak_b;
    assert!(
        (ratio - 2.0).abs() < 1.0e-3,
        "A/B 的样本幅度是 0.5/0.25 ⇒ 峰值之比应当是 2.0, 实测 {ratio}（{peak_a} / {peak_b}）"
    );
    assert!(
        peak_a < 0.5 && peak_b < 0.25,
        "区域增益（含 `amp_veltrack`）只会**缩小**幅度: {peak_a} / {peak_b}"
    );
    // ④ per-track `sfz(...)` 读数：形状与 app 的 `--export-wav` 同形，且 `silent=0`、`missing=[]`。
    for (tag, response) in [("A", &resp_a), ("B", &resp_b)] {
        let sampler = &response["data"]["sources"][0]["sampler"];
        assert!(
            !sampler.is_null(),
            "{tag}: 绑了采样器就必须有 per-track 读数: {response}"
        );
        let label = sampler["label"].as_str().expect("label");
        assert!(
            label.starts_with("sfz(tracks=1 regions=1 samples=1 silent=0"),
            "{tag}: 读数行必须以 sfz(tracks=1 regions=1 samples=1 silent=0 开头: {label}"
        );
        assert!(
            label.contains("missing=[]"),
            "{tag}: 不得有缺失样本: {label}"
        );
        assert!(
            label.contains("unreadable(not_found=0,unsupported=0,other=0,escape=0)"),
            "{tag}: 读失败四档必须为 0: {label}"
        );
        assert_eq!(
            sampler["notesUsingFileSample"], 1,
            "{tag}: 必须真的用了文件样本"
        );
        assert!(
            sampler.get("notesUsingSineFallback").is_none(),
            "{tag}: ⭐ `#275` 起采样器轨报告**没有**这个键（引擎无正弦回退；\
             回退只在 `yeban_render_sfz_wav` 旁路）: {sampler}"
        );
        assert_eq!(sampler["silentRegionCount"], 0, "{tag}: 本夹具没有内建静音");
    }
    // ⑤ 源种类说真话（`#220` 缺陷 ② 的另一半；`#268` 起 CPU 轨是 `engine-instrument`）。
    assert_eq!(
        resp_a["data"]["sources"][0]["kind"], "sfz-sampler",
        "绑了采样器 ⇒ 源种类必须点名采样器"
    );
    assert_eq!(
        none["data"]["sources"][0]["kind"], "engine-instrument",
        "不绑采样器 ⇒ 走引擎音色（`#268`：正弦振荡器已退役）"
    );
    // ⑥ `sfzSampler` **不得**出现在 `unsupported` 里：它现在真的被渲染了，报它就是假话。
    for (tag, response) in [("none", &none), ("A", &resp_a), ("B", &resp_b)] {
        let unsupported = response["data"]["unsupported"]
            .as_array()
            .expect("unsupported");
        assert!(
            !unsupported.iter().any(|key| key == "sfzSampler"),
            "{tag}: 采样器已经真的被渲染 ⇒ 不许再报 sfzSampler: {unsupported:?}"
        );
    }
    // ⑦ 干净工程（pan=0、无循环、无设备）的 `unsupported` 必须是空数组。
    assert_eq!(
        resp_a["data"]["unsupported"],
        json!([]),
        "绑了采样器的干净工程不该有任何 unsupported 项"
    );
}

/// ⭐ 判据 3b：绑定的路径**读不到** ⇒ 响亮拒绝（⛔ 静默回退成正弦）。
///
/// 这条是"不许静默"的正面判据：`#220` 缺陷 ② 的形状正是"读不到也不说，照常导出"。
#[test]
fn an_unreadable_sampler_path_is_a_loud_failure_not_a_silent_sine() {
    let scratch = Scratch::new("sampler-missing");
    let missing = scratch.join("no-such.sfz").display().to_string();
    let project = project_with_sampler(Some(&missing));
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("missing.yeban"));
    let out = scratch.join("missing.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_domain_error(&result, "RENDER_FAILED", "采样器路径不存在");
    assert_eq!(
        result["error"]["data"]["reason"], "samplerUnreadable",
        "必须点名是采样器读不到: {result}"
    );
    assert!(
        result["error"]["data"]["tried"].is_array(),
        "必须报出试过哪些路径: {result}"
    );
    assert!(
        !out.exists(),
        "失败时不许留下半成品（⛔ 不许写一个'静音'或'正弦'的替身）"
    );
}

/// ⭐ 判据 3d（报告缺口 `G4`）：**同一份"SFZ 存在、采样文件全读不到"的乐器**，
/// 装载回执与母带回执的 `silentRegionCount` 必须**逐值相同**，且渲染音频真的是静音。
///
/// Zimmer 2026-10-31 报告的实测（§5.3）：同一乐器三处表述互相矛盾 ——
/// ① `yeban_load_sfz` 称 `sampleSource: "in-memory-sine (回退: ...)"`（宣称正弦回退）、
/// ② `yeban_list_instruments` 称 `silentRegionCount: 0`、
/// ③ `yeban_render_master` 源标签 `silent=360` 且实测 RMS −144.53 dBFS（数字静音）。
/// 三者不能同时为真。本判据把"①的措辞带适用范围"与"②==③"钉在同一份夹具上（⛔ 挑字段，
/// 逐值比对）。⚠ 这里**不**测 `yeban_render_sfz_wav` 的正弦回退（那条旁路自有判据）。
#[test]
fn load_and_render_receipts_agree_on_the_silent_region_count_of_a_sampleless_sfz() {
    let scratch = Scratch::new("g4-parity");
    let dir = scratch.join("g4");
    fs::create_dir_all(&dir).expect("建目录");
    // SFZ 本身存在（⇒ 渲染不会因为 `samplerUnreadable` 失败），但**声明的采样文件都不存在**。
    let sfz = dir.join("dead.sfz");
    fs::write(
        &sfz,
        "<region> sample=*silence key=69 pitch_keycenter=69\n\
         <region> sample=gone-a.wav key=69 pitch_keycenter=69\n\
         <region> sample=gone-b.wav key=69 pitch_keycenter=69\n",
    )
    .expect("写 dead.sfz");
    let path = sfz.display().to_string();
    let project = project_with_sampler(Some(&path));
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("g4.yeban"));

    // ① 装载回执（同一个 Dispatcher，同一条工具路径）。
    let loaded = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_load_sfz",
        json!({"path": path}),
    );
    assert_eq!(loaded["status"], "success", "{loaded}");
    let ld = &loaded["data"];
    assert_eq!(ld["regions"], 3, "夹具必须是三条区域: {ld}");
    assert_eq!(ld["sampleFilesReadCount"], 0, "{ld}");
    assert_eq!(
        ld["sampleFilesFailedCount"], 2,
        "两条声明的文件都读不到: {ld}"
    );
    assert_eq!(
        ld["builtinSilentRegionCount"], 1,
        "内建静音子集恰好一条: {ld}"
    );

    // ② 母带回执：源标签是 `sfz-sampler`，缺样本 ⇒ 该轨真的不发声。
    let out = scratch.join("g4.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let sampler = &rendered["data"]["sources"][0]["sampler"];
    assert!(!sampler.is_null(), "绑了采样器就必须有读数: {rendered}");
    assert_eq!(
        rendered["data"]["sources"][0]["kind"], "sfz-sampler",
        "源种类必须点名采样器"
    );

    // ③ ⭐ 核心断言：两侧 `silentRegionCount` **逐值相同**（修前：装载 1、渲染 3）。
    println!(
        "### G4 对账（逐字）: load.silentRegionCount={} render.silentRegionCount={} \
         load.sampleSource={:?}",
        ld["silentRegionCount"], sampler["silentRegionCount"], ld["sampleSource"],
    );
    assert_eq!(
        ld["silentRegionCount"], sampler["silentRegionCount"],
        "装载回执与母带回执必须同口径（引擎摊平：缺样本 + 内建静音）"
    );
    assert_eq!(
        ld["silentRegionCount"], 3,
        "三条区域都不产生采样输出 ⇒ 摊平口径的静音数是 3: {ld}"
    );

    // ④ 渲染读数点名缺样本路径（与 `sampleFailures` 同一批，只是从引擎侧来）。
    let missing = sampler["missingSamplePaths"]
        .as_array()
        .expect("missingSamplePaths");
    assert_eq!(missing.len(), 2, "两条声明文件必须都进 missing: {sampler}");

    // ⑤ 音频必须真的是静音 —— 正弦回退宣称**不**适用于这条路径。
    assert_eq!(
        rendered["data"]["peak"]["before"]
            .as_f64()
            .expect("peak.before"),
        0.0,
        "采样器轨缺样本 ⇒ 母带浮点峰值必须为 0（⛔ 不许有正弦替身）: {rendered}"
    );
    let (left, right) = channel_peaks(&out);
    assert!(
        left <= 2.0 / 8_388_608.0 && right <= 2.0 / 8_388_608.0,
        "产物两声道都必须只有抖动底, 实得 {left} / {right}"
    );

    // ⑥ 装载的回退文案必须带适用范围（⛔ 裸的 "in-memory-sine (回退:...)" 会被读成母带也有声）。
    let source = ld["sampleSource"].as_str().expect("sampleSource");
    assert!(source.starts_with("in-memory-sine"), "{source}");
    assert!(
        source.contains("采样器轨不回退"),
        "回退文案必须点名适用边界: {source}"
    );
    // ⑦ 装载的 warning 也已在场（G4 的诚实登记）。
    let warnings = ld["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == json!("sfzSamplesUnreadable")),
        "缺样本必须响亮登记: {warnings:?}"
    );
}

/// 从 MCP 渲染出的 WAV 里读**逐声道峰值**（24-bit 立体声，单位：满刻度线性幅度）。
///
/// 用 [`parse_container`] 定位 `data` 负载（产物带 `bext`，⛔ 不能假设 44 字节头）。
fn channel_peaks(path: &Path) -> (f64, f64) {
    let bytes = fs::read(path).expect("读回渲染产物");
    let container = parse_container(&bytes).expect("产物必须是合法容器");
    assert_eq!(container.format.channels, 2, "判据要立体声产物");
    assert_eq!(container.format.bits_per_sample, 24, "MCP 母带是 24-bit");
    assert!(!container.format.is_float, "MCP 母带是整数 PCM");
    let payload = &bytes[container.data.clone()];
    let scale = f64::from((1_i32 << 23) - 1);
    let mut peaks = [0.0_f64; 2];
    for frame in payload.as_chunks::<6>().0 {
        for (channel, slot) in peaks.iter_mut().enumerate() {
            let base = channel * 3;
            let raw = i32::from(frame[base])
                | (i32::from(frame[base + 1]) << 8)
                | (i32::from(frame[base + 2]) << 16);
            // 24-bit 小端有符号 ⇒ 符号扩展到 i32。
            let sample = (raw << 8) >> 8;
            *slot = slot.max((f64::from(sample) / scale).abs());
        }
    }
    (peaks[0], peaks[1])
}

/// ⭐ 判据 3c（任务单 `#255`）：**采样器轨的 `pan` 真的生效** —— 与 MIDI 轨**同一条**曲线。
///
/// 修前（`#221` 的登记）：采样器源刻意不乘 `pan_gains`，`pan != 0` 时登记
/// `sfzTrackPan` 说"没应用"。`#255` 把 CLI 与 MCP **两侧一起**接上同一条等功率曲线
/// ⇒ 本判据现在钉三件事：
///
/// - `pan = -1` ⇒ 右声道**只剩抖动**（≤ 1 LSB；量化前的浮点右声道逐位 0 由
///   `render::tests::a_hard_left_sampler_source_writes_a_bitwise_zero_right_channel` 钉住）、
///   左声道 > 0；
/// - `pan = -0.5` ⇒ 采样器轨的左右比 == MIDI 轨的左右比 == `tan(3π/8)`；
/// - `unsupported` **不再**出现 `sfzTrackPan`（报一个已经做到的键就是假话）。
#[test]
fn a_sampler_track_with_pan_applies_the_same_curve_as_midi() {
    let scratch = Scratch::new("sampler-pan");
    let (a, _b) = two_samplers(&scratch);
    let lead = id(2);

    // ---- pan = -0.5：采样器轨 ----
    let mut sampler = project_with_sampler(Some(&a));
    sampler.tracks.get_mut(&lead).expect("Lead").pan = -0.5;
    sampler.validate().expect("夹具工程必须合法");
    let (_sha, _peak, response) = render_once(&scratch, "pan-half", &sampler);
    let (sampler_l, sampler_r) = channel_peaks(&scratch.join("pan-half.wav"));

    // ---- pan = -0.5：同一工程、只是不绑采样器 ⇒ MIDI 振荡器路径 ----
    let mut midi = project_with_sampler(None);
    midi.tracks.get_mut(&lead).expect("Lead").pan = -0.5;
    midi.validate().expect("夹具工程必须合法");
    let (_sha_midi, _peak_midi, _resp_midi) = render_once(&scratch, "pan-half-midi", &midi);
    let (midi_l, midi_r) = channel_peaks(&scratch.join("pan-half-midi.wav"));

    // ---- pan = -1：满分离（右声道必须逐位 0）----
    let mut full_left = project_with_sampler(Some(&a));
    full_left.tracks.get_mut(&lead).expect("Lead").pan = -1.0;
    full_left.validate().expect("夹具工程必须合法");
    let (_sha_left, _peak_left, _resp_left) = render_once(&scratch, "pan-full-left", &full_left);
    let (left_l, left_r) = channel_peaks(&scratch.join("pan-full-left.wav"));

    let sampler_ratio = sampler_l / sampler_r;
    let midi_ratio = midi_l / midi_r;
    let expected = (core::f64::consts::FRAC_PI_8).cos() / (core::f64::consts::FRAC_PI_8).sin();
    println!(
        "### 采样器 pan=-0.5: L={sampler_l:.9} R={sampler_r:.9} ratio={sampler_ratio:.9}；\
         MIDI: L={midi_l:.9} R={midi_r:.9} ratio={midi_ratio:.9}；\
         理论 tan(3π/8)={expected:.9}；差={:.3e}",
        (sampler_ratio - midi_ratio).abs()
    );
    println!("### 采样器 pan=-1: L={left_l:.9} R={left_r:.9}（R 必须 == 0）");
    let unsupported = response["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    println!("### 采样器轨 pan=-0.5 的 unsupported（逐字）: {unsupported:?}");

    assert!(
        sampler_l > 0.0 && sampler_r > 0.0,
        "pan = -0.5 ⇒ 两个声道都必须有信号：L={sampler_l} R={sampler_r}"
    );
    assert!(
        (sampler_ratio - expected).abs() < 1.0e-6,
        "采样器轨的左右比必须落在等功率曲线上：实得 {sampler_ratio:.9} vs {expected:.9}"
    );
    assert!(
        (sampler_ratio - midi_ratio).abs() < 1.0e-6,
        "⭐ 采样器轨与 MIDI 轨必须同一条曲线：{sampler_ratio:.9} vs {midi_ratio:.9}"
    );
    assert!(left_l > 0.0, "pan = -1 ⇒ 左声道必须仍有信号：L={left_l}");
    // ⚠ 母带**一律做 TPDF 抖动**再落 24-bit ⇒ 零声道在文件里是 ±1 LSB 的抖动底噪，
    //    ⛔ 不是"pan 没生效"。量化**之前**的浮点右声道逐位 0 由 `render.rs` 的
    //    `a_hard_left_sampler_source_writes_a_bitwise_zero_right_channel` 钉住；
    //    这里钉的是文件层面"右声道只剩抖动"（≤ 1 LSB）。
    let one_lsb = 1.0_f64 / f64::from((1_i32 << 23) - 1);
    println!(
        "### 采样器 pan=-1 的右声道峰值 = {left_r:.12e}（TPDF 抖动地板 = {one_lsb:.12e}；\
         量化前应为 0）"
    );
    assert!(
        left_r <= one_lsb,
        "⭐ pan = -1 ⇒ 右声道必须只剩抖动（≤ 1 LSB）：R={left_r:.12e} LSB={one_lsb:.12e}"
    );
    assert!(
        !unsupported.iter().any(|key| key == "sfzTrackPan"),
        "⭐ 采样器轨的 pan 已经生效 ⇒ 不许再报 sfzTrackPan: {unsupported:?}"
    );
}

/// 一次 **JSON-RPC 方法**调用（不是 `tools/call`）—— `tools/list` 这类协议方法用。
fn request(dispatcher: &mut Dispatcher, auth: &str, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "r",
        "method": method,
        "params": params,
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{method}` 不得产出 JSON-RPC 层错误: {outcome:?}"
    );
    outcome.response.expect("响应").result.expect("result")
}

/// "Master + 两条 MIDI 轨 → Master"的工程（判据 2 用它，两条轨绑**不同**的采样器）。
fn two_track_project() -> YebanProjectV1 {
    let mut project = project(&Spec::default());
    let master = id(1);
    let lead = id(2);
    let rhythm = id(3);
    let clip = id(11);
    let placement = id(21);
    let note = id(31);
    let edge = id(41);
    let mut track = TrackV3 {
        id: rhythm,
        name: "Rhythm".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        note,
        MidiNote {
            velocity: 100,
            probability: None,
            ratchet: None,
            ..MidiNote::new(note, 0, 69, 1_920)
        },
    );
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "RhythmClip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    project.tracks.insert(rhythm, track);
    project.routing_graph.nodes = vec![lead, rhythm, master];
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: rhythm,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.validate().expect("两轨夹具必须合法");
    project
}

/// ⭐ 判据 1 ＋ 2：**工具面逐字**（23 个工具、36 个 kind、含 `setTrackSampler`），
/// 且经这条通路给**两轨绑不同采样器**后 `query_project` 逐轨读得回来。
///
/// 注入（实测红）：
/// - 把 `setTrackSampler` 从 `OP_KINDS` 删掉 ⇒ 第一条断言红（kind 表少一个），
///   且 `yeban_edit_notes` 会逐字报 `未知 kind: setTrackSampler`（`#220` 缺陷 ①）；
/// - 把 `compile` 的 `Op::SetTrackSampler` 臂改成别的东西 ⇒ 第二条断言红
///   （`query_project` 的逐轨读数不变）。
#[test]
fn the_tool_surface_binds_two_different_samplers_and_query_reads_them_back() {
    use yeban_mcp::domain::notes::OP_KINDS;
    use yeban_mcp::tools::TOOL_COUNT;

    let scratch = Scratch::new("sampler-bind");
    let (a, b) = two_samplers(&scratch);
    let project = two_track_project();
    let lead = id(2).to_canonical_string();
    let rhythm = id(3).to_canonical_string();
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("bind.yeban"));

    // ---- ① tools/list：54 个工具，逐字（T-FIX-832：默认分页，翻页收齐） ----
    let mut tools: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = match &cursor {
            None => json!({}),
            Some(cursor) => json!({"cursor": cursor}),
        };
        let page = request(&mut dispatcher, &auth, "tools/list", params);
        tools.extend(page["tools"].as_array().expect("tools").iter().cloned());
        match page.get("nextCursor") {
            Some(next) => cursor = Some(next.as_str().expect("游标是字符串").to_owned()),
            None => break,
        }
    }
    println!(
        "### tools/list 条数（逐字）: {} (TOOL_COUNT={TOOL_COUNT})",
        tools.len()
    );
    assert_eq!(tools.len(), TOOL_COUNT, "工具面条数必须等于 TOOL_COUNT");
    assert_eq!(
        tools.len(),
        54,
        "`#220` 的逐字读数曾是 22；`#290` 新增 `yeban_launch_scene` ⇒ 23；`#345` 新增 `yeban_import_midi` ⇒ 24；`ADR-0030` 新增 `yeban_export_stems` ⇒ 25；审计 `N13` 新增 `yeban_list_instruments` ⇒ 26；插件宿主一期新增 `yeban_scan_plugins` 与 `yeban_load_plugin` ⇒ 28；SVS 新增 `synthesize_singing` 与 `svs_job` ⇒ 30；夜半原生预制新增 `yeban_list_presets` / `yeban_apply_preset` / `yeban_save_preset` / `yeban_preset_bypass` ⇒ 34；songmap 新增 `get_song_overview` ⇒ 35；ARA 宿主新增 `yeban_ara_bind` / `yeban_ara_query` / `yeban_ara_render` ⇒ 38；OTCP 新增 `yeban_correct_pitch` / `yeban_correct_pitch_job` / `yeban_correct_pitch_notes` ⇒ 41；MoveTrack 新增 `yeban_move_track` ⇒ 42；songmap 新增 `compare_song_snapshots` ⇒ 43；自动相位对齐新增 `yeban_auto_align_tracks` ⇒ 44；鼓机一期新增 `yeban_generate_drum_pattern` ⇒ 45；P1-10 补 `yeban_ara_unbind` ⇒ 46；T-FIX-1145 补 Logic/ALS 导出 ⇒ 48；T-FIX-2004726 新增 `yeban_render_master_start` / `yeban_render_master_status` ⇒ 50；冻结新增 `yeban_freeze_track` / `yeban_unfreeze_track` ⇒ 52；T-FIX-2005996 新增 `yeban_export_musicxml` / `yeban_import_musicxml` ⇒ 54"
    );

    // ---- ② `yeban_edit_notes` 的 kind 表：与 `OP_KINDS` 逐字同序 ----
    let edit = tools
        .iter()
        .find(|tool| tool["name"] == "yeban_edit_notes")
        .expect("必须有 yeban_edit_notes");
    let branches = edit["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .expect("ops.items.oneOf");
    let kinds: Vec<&str> = branches
        .iter()
        .map(|branch| branch["title"].as_str().expect("分支 title 是 kind"))
        .collect();
    println!(
        "### edit_notes 的 kind 表（逐字，{} 个）: {kinds:?}",
        kinds.len()
    );
    assert_eq!(kinds.len(), OP_KINDS.len(), "分支数必须等于 OP_KINDS");
    // ⚠ `#329` 删掉了这里的一个多余硬编码（曾经写死 `39`）：上一行已经与
    // `OP_KINDS.len()` 对账，再抄一份数字只会让"加一个 kind"**先红在这个副本上**，
    // 而不是红在真正的事实源对账上。
    // ⚠ 发布的**分支顺序**与 `OP_KINDS` 的顺序**不同**（`op_schema::ops_items` 按
    // 可读性分组，`OP_KINDS` 按桶分组；`#177` 的判据只要求"集合相同 + 分支数相同"）
    // ⇒ 这里比**集合**，并按 `OP_KINDS` 的桶序钉住 `setTrackSampler` 紧跟在
    // `setTrackColor` 之后（本单那一处插入点）。
    let mut sorted_kinds = kinds.clone();
    sorted_kinds.sort_unstable();
    let mut sorted_catalog = OP_KINDS.to_vec();
    sorted_catalog.sort_unstable();
    assert_eq!(
        sorted_kinds, sorted_catalog,
        "kind 表必须与 OP_KINDS 集合相同"
    );
    let color_at = kinds
        .iter()
        .position(|kind| *kind == "setTrackColor")
        .expect("setTrackColor");
    assert_eq!(
        kinds[color_at + 1],
        "setTrackSampler",
        "`setTrackSampler` 必须紧跟在 `setTrackColor` 之后（同一个音轨属性桶）"
    );
    assert!(
        kinds.contains(&"setTrackSampler"),
        "`setTrackSampler` 必须真的在 kind 表里"
    );
    let branch = branches
        .iter()
        .find(|branch| branch["title"] == "setTrackSampler")
        .expect("setTrackSampler 分支");
    assert_eq!(
        branch["properties"]["sampler"]["type"],
        json!(["string", "null", "object"]),
        // ⭐ 对象形是八度线（2026-11-19）加的第三形：`{"path": ..., "noteOctaveOverride": 12|null}`。
        // 顶层 `type` 必须是 anyOf 三形的并集；此前一度只剩 anyOf、`type` 缺失 ⇒ 读到 Null。
    );
    assert_eq!(
        branch["required"],
        json!(["kind", "trackId", "sampler"]),
        "三个字段全部必填（缺键 ⛔ 不等于解绑）"
    );
    assert_eq!(
        branch["x-envelope"]["clipId"], "ignored",
        "采样器形态不读顶层 clipId"
    );

    // ---- ③ 经 MCP 给两条轨绑**不同**的采样器（同一次调用） ----
    let edited = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "ops": [
                {"kind": "setTrackSampler", "trackId": lead, "sampler": a},
                {"kind": "setTrackSampler", "trackId": rhythm, "sampler": b},
            ],
        }),
    );
    assert_eq!(edited["status"], "success", "绑定必须成功: {edited}");
    // ⚠ 生产流的形状：`yeban_edit_notes` **建提案**，`yeban_merge_proposal` 才施加
    // （⛔ 不是"调用返回 success 就等于写进去了" —— 本判据第一版就是这么假绿的）。
    let proposal = edited["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal, "commitMessage": "绑定两轨采样器"}),
    );
    assert_eq!(
        merged["data"]["merged"], true,
        "提案必须真的被施加: {merged}"
    );

    // ---- ④ query_project 逐轨读数：两条轨的 `sampler` 不同且逐字等于给的值 ----
    let queried = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["tracks"]}),
    );
    assert_eq!(queried["status"], "success", "{queried}");
    let tracks = &queried["data"]["project"]["tracks"];
    let lead_path = tracks[&lead]["sampler"]["path"]
        .as_str()
        .unwrap_or_else(|| panic!("Lead 轨必须读得回 sampler: {queried}"));
    let rhythm_path = tracks[&rhythm]["sampler"]["path"]
        .as_str()
        .unwrap_or_else(|| panic!("Rhythm 轨必须读得回 sampler: {queried}"));
    println!("### query_project 逐轨 sampler（逐字）: lead={lead_path} rhythm={rhythm_path}");
    assert_eq!(lead_path, a, "Lead 轨的采样器必须是 A");
    assert_eq!(rhythm_path, b, "Rhythm 轨的采样器必须是 B");
    assert_ne!(lead_path, rhythm_path, "两条轨必须绑不同的采样器");

    // ---- ⑤ 解绑：`sampler: null` ⇒ 该轨的 `sampler` 键**消失**（`None` 是一等状态） ----
    let unbound = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "ops": [{"kind": "setTrackSampler", "trackId": lead, "sampler": null}],
        }),
    );
    assert_eq!(unbound["status"], "success", "{unbound}");
    let proposal = unbound["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal, "commitMessage": "解绑一轨"}),
    );
    assert_eq!(merged["data"]["merged"], true, "{merged}");
    let queried = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["tracks"]}),
    );
    assert!(
        queried["data"]["project"]["tracks"][&lead]
            .get("sampler")
            .is_none(),
        "解绑后不得再写出 `sampler` 键: {queried}"
    );
    assert_eq!(
        queried["data"]["project"]["tracks"][&rhythm]["sampler"]["path"], b,
        "解绑一轨不得碰另一轨"
    );
}

/// ⭐ 判据 6/7（第 324 条）：**已知不支持项的全集**里的每一项，都必须在一个**具体输入**下
/// 真的出现在 `unsupported` 里。
///
/// 这是"清单不会腐烂"的机械保证：谁删掉某条登记（或把键改名），这条判据就点名它是哪一条。
/// 反方向由 `note_unsupported` 的 `debug_assert` 守住（不许登记清单外的键）。
#[test]
fn the_known_unsupported_list_is_not_decoration() {
    use yeban_mcp::domain::render::KNOWN_UNSUPPORTED_KEYS;

    let scratch = Scratch::new("known-unsupported");
    // `#255`：`sfzTrackPan` 的触发器已删 ⇒ 采样器夹具不再被这条判据使用。
    let _ = two_samplers(&scratch);
    let lead = id(2);

    // 每一项 → 一个**只触发它**的具体输入（其余项在这条输入下不出现）。
    // 一项"已知不支持键 → 只触发它的具体输入"。⚠ 触发器捕获 `scratch` / 夹具路径的
    // 引用 ⇒ `dyn Fn` 必须带生命周期参数（否则会要求 `'static`）。
    #[allow(clippy::type_complexity)]
    let mut triggers: Vec<(&str, Box<dyn Fn() -> Value + '_>)> = Vec::new();
    // ② `deviceChainDsp`：设备链里带本切片没有消费的参数。
    triggers.push((
        "deviceChainDsp",
        Box::new(|| {
            let mut device = device(70, 0, false);
            device.params.push(yeban_model::ParameterValue {
                name: "filter_cutoff_hz".to_owned(),
                value: 1_000.0,
                unit: Some("Hz".to_owned()),
            });
            let spec = Spec {
                devices: vec![device],
                ..Spec::default()
            };
            render_or_ok(&project(&spec), "dsp")
        }),
    ));
    // ③ `externalPlugins`：未旁通的外部乐器。
    triggers.push((
        "externalPlugins",
        Box::new(|| {
            let mut device = device(71, 0, false);
            device.kind = DeviceKind::ExternalInstrument;
            let spec = Spec {
                devices: vec![device],
                ..Spec::default()
            };
            render_or_ok(&project(&spec), "external")
        }),
    ));
    // ④ `automationLanes`：**有可求值点**、但目标落在**没有落点**的地方。
    //    ⭐ `#296`：主总线 `TrackPan` 已有落点、总线轨 `TrackVolume`（可达）也有 ⇒
    //    这里改用**不可达轨**（在图里、但没有任何边通向 master ⇒ 被计划剪枝）上的
    //    `TrackVolume`：它仍如实报 `busTrack` ⇒ `automationLanes`。
    //    ⚠ 空泳道**不**触发（#243 修的第一处谎）：一条没有点的曲线没有“少做了什么”。
    triggers.push((
        "automationLanes",
        Box::new(|| {
            let mut project = project(&Spec::default());
            let ghost = id(7);
            project.tracks.insert(
                ghost,
                TrackV3 {
                    id: ghost,
                    name: "Ghost".to_owned(),
                    kind: TrackKind::Midi,
                    ..TrackV3::default()
                },
            );
            project.routing_graph.nodes.push(ghost);
            let target = AutomationTarget::TrackVolume { track_id: ghost };
            let point = AutomationPoint {
                id: id(120),
                tick: 0,
                value: 0.25,
                curve: CurveType::Linear,
            };
            let lane = AutomationLane {
                target,
                points: BTreeMap::from([(point.id, point)]),
                read_enabled: true,
                write_mode: AutomationWriteMode::Latch,
                domain: None,
            };
            project
                .tracks
                .get_mut(&ghost)
                .expect("Ghost")
                .automation_lanes
                .insert(target, lane);
            project.validate().expect("夹具合法");
            render_or_ok(&project, "automation")
        }),
    ));
    // ⑤ `noteLyrics`：音符上**唯一**还没有实现的表达。
    // ⚠ ⭐ `#311b`：`noteSlide` / `notePitchBend` **已退役** —— 两个字段由引擎
    // 真的求值（滑音末频落在目标音高、弯音曲线进 `NoteSchedule` 并被器件按
    // 音符局部 64 样本网格重算），所以清单里没有它们、这里也**没有**触发器。
    // 正向判据见 `tests/pitch_bend.rs`（引擎）与本文件的弯音母带判据。
    triggers.push((
        "noteLyrics",
        Box::new(|| {
            let mut project = project(&Spec::default());
            for clip in project.clip_pool.values_mut() {
                if let ClipContent::Midi { notes } = &mut clip.content {
                    for note in notes.values_mut() {
                        note.syllable = Some("la".to_owned());
                    }
                }
            }
            project.validate().expect("夹具合法");
            render_or_ok(&project, "noteLyrics")
        }),
    ));
    // ⑧ `busTrackClips`：主总线轨上摆一个片段。
    triggers.push((
        "busTrackClips",
        Box::new(|| {
            let mut project = project(&Spec::default());
            let master = id(1);
            let clip = id(12);
            let placement = id(22);
            let note = id(32);
            let mut notes = BTreeMap::new();
            notes.insert(note, MidiNote::new(note, 0, 69, 480));
            project.clip_pool.insert(
                clip,
                ClipPoolEntry {
                    id: clip,
                    name: "BusClip".to_owned(),
                    content: ClipContent::Midi { notes },
                },
            );
            project
                .tracks
                .get_mut(&master)
                .expect("Master")
                .clips
                .insert(
                    placement,
                    ClipPlacement {
                        id: placement,
                        clip_id: clip,
                        start_tick: 0,
                        duration_ticks: 480,
                        loop_config: LoopConfig::default(),
                        muted: false,
                        offset_samples: None,
                        fade_in_ticks: None,
                        fade_out_ticks: None,
                        source_start_samples: None,
                    },
                );
            project.validate().expect("夹具合法");
            render_or_ok(&project, "bus")
        }),
    ));
    // ⑨ `sidechainRouting`：路由图里有一条侧链边。
    triggers.push((
        "sidechainRouting",
        Box::new(|| {
            let mut project = project(&Spec::default());
            let edge = id(42);
            project.routing_graph.edges.insert(
                edge,
                RoutingEdge {
                    id: edge,
                    source_node: id(2),
                    destination_node: id(1),
                    kind: RoutingKind::Sidechain,
                    gain_db: None::<f32>,
                    source_lane: None,
                    dest_lane: None,
                },
            );
            project.validate().expect("夹具合法");
            render_or_ok(&project, "sidechain")
        }),
    ));
    // ⑩ `masterPan` **已退役**（`#296`）：主总线 `pan != 0` 现在真的改变母带左右
    //    声道（静态声相走计划的输出级、`TrackPan` 自动化在执行之后乘绝对增益）
    //    ⇒ 清单里没有它、这里也**没有**触发器。
    //    正向判据见 `a_master_pan_lane_moves_the_master_stereo_image`。
    // ⑪ `audioClips`：工程**声明**了资产、会话池里没有它的字节。
    triggers.push((
        "audioClips",
        Box::new(|| {
            let mut project = project(&Spec::default());
            let hash = yeban_model::AssetHash::of_bytes(b"declared-but-absent");
            project.assets.insert(
                hash.clone(),
                yeban_model::AssetMetadata {
                    hash: hash.clone(),
                    original_path: "absent.wav".to_owned(),
                    byte_len: 4,
                    media_kind: yeban_model::MediaKind::Audio,
                    license: "CC0-1.0".to_owned(),

                    frames: None,
                    sample_rate: None,
                },
            );
            let clip = id(13);
            let placement = id(23);
            project.clip_pool.insert(
                clip,
                ClipPoolEntry {
                    id: clip,
                    name: "AudioClip".to_owned(),
                    content: ClipContent::Audio {
                        asset: hash,
                        gain_db: 0.0,
                        stretch_ratio: 1.0,
                        pitch_shift_cents: 0.0,
                    },
                },
            );
            project.tracks.get_mut(&lead).expect("Lead").clips.insert(
                placement,
                ClipPlacement {
                    id: placement,
                    clip_id: clip,
                    start_tick: 0,
                    duration_ticks: 480,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
            project.validate().expect("夹具合法");
            render_or_ok(&project, "audio-absent")
        }),
    ));
    // ⑬ `sfzTrackPan` **已退役**（`#255`）：采样器轨的 pan 现在真的生效（与 MIDI 源
    //    共用 `track_pan_gains`），因此清单里没有它、这里也**没有**触发器。
    //    正向判据见 `a_sampler_track_with_pan_applies_the_same_curve_as_midi`。
    // ⑮ `sfzAmplitude`：命中区域声明了 **`amplitude_oncc1`（CC 调制）**。
    //    ⭐ `#274`：静态 `amplitude` 已由引擎的 SFZ 支路应用 ⇒ 那个触发器退役；
    //    仍为真的是 **CC 那一半**（本层没有 CC 状态）。见
    //    `sfz_amplitude_is_reported_only_for_the_cc_half` 的两臂正对照。
    triggers.push((
        "sfzAmplitude",
        Box::new({
            let scratch = &scratch;
            move || {
                let dir = scratch.join("amp-sfz");
                fs::create_dir_all(&dir).expect("建目录");
                write_constant_wav(&dir.join("m.wav"), 0.5, 480, 48_000);
                fs::write(
                    dir.join("m.sfz"),
                    "<region> sample=m.wav key=69 amplitude_oncc1=20\n",
                )
                .expect("写带 amplitude 的 sfz");
                let path = dir.join("m.sfz").display().to_string();
                render_or_ok(&project_with_sampler(Some(&path)), "sfz-amplitude-cc")
            }
        }),
    ));
    // ⑯ `sfzTuneCcModulation`：命中区域声明了 `tune_oncc1`（CC 调制，本层没有 CC 状态）。
    triggers.push((
        "sfzTuneCcModulation",
        Box::new({
            let scratch = &scratch;
            move || {
                let dir = scratch.join("tune-cc-sfz");
                fs::create_dir_all(&dir).expect("建目录");
                write_constant_wav(&dir.join("t.wav"), 0.5, 480, 48_000);
                fs::write(
                    dir.join("t.sfz"),
                    "<region> sample=t.wav key=69 tune_oncc1=50\n",
                )
                .expect("写带 tune_oncc 的 sfz");
                let path = dir.join("t.sfz").display().to_string();
                render_or_ok(&project_with_sampler(Some(&path)), "sfz-tune-cc")
            }
        }),
    ));
    // ⑰ `sfzVolumeCcModulation`：命中区域声明了 `volume_oncc1`（CC 调制，本层没有 CC 状态）。
    triggers.push((
        "sfzVolumeCcModulation",
        Box::new({
            let scratch = &scratch;
            move || {
                let dir = scratch.join("volume-cc-sfz");
                fs::create_dir_all(&dir).expect("建目录");
                write_constant_wav(&dir.join("v.wav"), 0.5, 480, 48_000);
                fs::write(
                    dir.join("v.sfz"),
                    "<region> sample=v.wav key=69 volume_oncc1=-6\n",
                )
                .expect("写带 volume_oncc 的 sfz");
                let path = dir.join("v.sfz").display().to_string();
                render_or_ok(&project_with_sampler(Some(&path)), "sfz-volume-cc")
            }
        }),
    ));
    // 清单与触发器**逐条重合**（两方向都查：少一个触发器 ⇒ 清单腐烂；多一个 ⇒ 清单漏登记）。
    let listed: Vec<&str> = KNOWN_UNSUPPORTED_KEYS.to_vec();
    let covered: Vec<&str> = triggers.iter().map(|(key, _)| *key).collect();
    println!(
        "### KNOWN_UNSUPPORTED_KEYS（逐字，{} 项）: {listed:?}",
        listed.len()
    );
    assert_eq!(covered.len(), listed.len(), "每一项都必须有触发器");
    for key in &listed {
        assert!(covered.contains(key), "`{key}` 没有触发器 ⇒ 清单在腐烂");
    }
    for (key, trigger) in &triggers {
        let response = trigger();
        let unsupported = response["data"]["unsupported"]
            .as_array()
            .unwrap_or_else(|| panic!("{key}: 响应必须带 unsupported: {response}"));
        println!("### `{key}` 的 unsupported（逐字）: {unsupported:?}");
        assert!(
            unsupported.iter().any(|value| value == key),
            "`{key}` 的输入没有把它登记进 unsupported: {unsupported:?}"
        );
        // 反方向：**出现过的每一个键都必须在清单里**（⛔ 不许有清单外的键）。
        // ⚠ 刻意**不**要求"只出现它自己"：有些输入天然同时触发两条
        // （例如未旁通的外部乐器既算 `externalPlugins`、也算 `deviceChainDsp`），
        // 那种重叠是**如实**的，不是漏登记。
        for value in unsupported {
            let observed = value.as_str().expect("unsupported 的元素是字符串");
            assert!(
                listed.contains(&observed),
                "`{key}` 的输入登记了清单外的键 `{observed}` ⇒ KNOWN_UNSUPPORTED_KEYS 少了它"
            );
        }
    }
}

/// ⭐ `#273` 判据（`#274` 的迁移后形态）：**双层区域真的叠加，且不再登记**。
///
/// 两条腿共用同一份渲染路径：
/// * 单层 ⇒ `sfzRegionLayering` **不出现**（触发器不是恒真）；
/// * 双层 ⇒ 也**不出现**（⭐ `#274`：引擎把**每一条**命中区域都建成声部并叠加 ⇒
///   这个键已退役），且 `peak.before` 必须显著高于单层 —— 证明"不报"是因为
///   **真的做到了**，不是因为把输入弄丢了（第 324 条的反向证明）。
#[test]
fn sfz_region_layering_is_applied_and_no_longer_reported() {
    let scratch = Scratch::new("region-layering");
    let dir = scratch.join("region-layering");
    fs::create_dir_all(&dir).expect("建目录");
    write_constant_wav(&dir.join("tone.wav"), 0.5, 480, 48_000);
    let cases = [
        ("single", "<region> sample=tone.wav key=69 volume=-6\n"),
        (
            "layered",
            "<region> sample=tone.wav key=69 volume=-6\n\
             <region> sample=tone.wav key=69 volume=-6\n",
        ),
    ];
    let mut peaks = Vec::new();
    for (tag, text) in cases {
        let sfz = dir.join(format!("{tag}.sfz"));
        fs::write(&sfz, text).expect("写 sfz");
        let path = sfz.display().to_string();
        let response = render_or_ok(&project_with_sampler(Some(&path)), tag);
        let unsupported = response["data"]["unsupported"]
            .as_array()
            .unwrap_or_else(|| panic!("{tag}: 响应必须带 unsupported: {response}"));
        println!("### [{tag}] unsupported（逐字）: {unsupported:?}");
        assert!(
            !unsupported.iter().any(|value| value == "sfzRegionLayering"),
            "⭐ `{tag}`: `sfzRegionLayering` 已退役（引擎叠加全部区域）⇒ 不许再出现: \
             {unsupported:?}"
        );
        peaks.push(
            response["data"]["peak"]["before"]
                .as_f64()
                .unwrap_or_else(|| panic!("{tag}: 必须带 peak.before: {response}")),
        );
    }
    let ratio = peaks[1] / peaks[0];
    println!(
        "### 双层 / 单层 峰值比 = {ratio:.6}（single={:.9} layered={:.9}）",
        peaks[0], peaks[1]
    );
    assert!(
        ratio > 1.5,
        "双层必须真的叠加（两条区域各 -6 dB ⇒ 约 2×）: ratio={ratio}（single={} layered={}）",
        peaks[0],
        peaks[1]
    );
}

/// ⭐ `#274` 判据 6：`sfzAmplitude` **收窄**的两条控制臂。
///
/// * 只写静态 `amplitude=50` ⇒ ⛔ **不出现**（引擎真的应用它 ⇒ 键退役）；
/// * 只写 `amplitude_oncc1=20` ⇒ **出现**（本层没有 CC 状态 ⇒ 那一半仍为真）。
///
/// 两臂的 SFZ 只差一个 opcode ⇒ 任何"恒真 / 恒假"的实现都会有一条腿红。
#[test]
fn sfz_amplitude_is_reported_only_for_the_cc_half() {
    let scratch = Scratch::new("amplitude-two-arms");
    let dir = scratch.join("amplitude-two-arms");
    fs::create_dir_all(&dir).expect("建目录");
    write_constant_wav(&dir.join("a.wav"), 0.5, 480, 48_000);
    let cases = [
        (
            "static",
            "<region> sample=a.wav key=69 amplitude=50\n",
            false,
        ),
        (
            "cc",
            "<region> sample=a.wav key=69 amplitude_oncc1=20\n",
            true,
        ),
    ];
    for (tag, text, expected) in cases {
        let sfz = dir.join(format!("{tag}.sfz"));
        fs::write(&sfz, text).expect("写 sfz");
        let path = sfz.display().to_string();
        let response = render_or_ok(&project_with_sampler(Some(&path)), tag);
        let unsupported = response["data"]["unsupported"]
            .as_array()
            .unwrap_or_else(|| panic!("{tag}: 响应必须带 unsupported: {response}"));
        let present = unsupported.iter().any(|value| value == "sfzAmplitude");
        println!("### [{tag}] unsupported（逐字）: {unsupported:?}");
        assert_eq!(
            present, expected,
            "⭐ `{tag}`: `sfzAmplitude` 的出现与否必须 = {expected}（静态一半退役、CC 一半留）: \
             {unsupported:?}"
        );
    }
}

/// ⭐ `#274` 判据 8：**声部窃取必须可见**（第 324 条：⛔ 不许静默少做）。
///
/// ## 为什么这一条必须有
///
/// `#274` 之前 MCP 的采样器轨是"逐音符烘 PCM"⇒ **永不丢声部**（20 个同时的音符就有
/// 20 条 PCM）。现在它走引擎的 SFZ 声部池（`SFZ_VOICES_PER_TRACK = 16`）⇒ 池满会
/// **窃取**。这是行为变化，必须能在响应里看见；否则用户会听到"少了几个音"而报告里
/// 一个数都没有。
///
/// 夹具：一条采样器轨 ＋ **20 个同起点的不同音高**（`lokey=0 hikey=127` 的一条区域，
/// 每个音符一个声部）⇒ 20 > 16 ⇒ 引擎窃取 4 条。读数进
/// `data.sources[].sampler.voiceSteals`。
///
/// 反证：把 `EngineTrackSource::steal_counter` 的填回删掉 ⇒ `voiceSteals` 恒 `0`，
/// 本判据当场红（打印的两组数字也会一起暴露）。
#[test]
fn a_sampler_track_over_sixteen_voices_reports_its_steals() {
    let scratch = Scratch::new("sampler-steals");
    let dir = scratch.join("steals-sfz");
    fs::create_dir_all(&dir).expect("建目录");
    write_constant_wav(&dir.join("s.wav"), 0.5, 48_000, 48_000);
    fs::write(
        dir.join("s.sfz"),
        "<region> sample=s.wav lokey=0 hikey=127 pitch_keycenter=60 volume=-6\n",
    )
    .expect("写全音域 sfz");
    let path = dir.join("s.sfz").display().to_string();

    // 20 个同起点的音符（音高 60..79，互不相同 ⇒ 每个音符一条声部）。
    let mut project = project(&Spec::default());
    let lead = id(2);
    let clip = id(10);
    let mut notes = BTreeMap::new();
    for index in 0..20u128 {
        let note = id(200 + index as u32);
        notes.insert(
            note,
            MidiNote::new(note, 0, 60 + u8::try_from(index).unwrap(), 480),
        );
    }
    project.clip_pool.get_mut(&clip).expect("夹具片段").content = ClipContent::Midi { notes };
    project.tracks.get_mut(&lead).expect("Lead 轨").sampler = Some(yeban_model::SamplerBinding {
        note_octave_override: None,
        path: path.clone(),
    });
    project.validate().expect("20 声部夹具必须合法");

    let (_sha, _peak, response) = render_once(&scratch, "steals", &project);
    let sampler = &response["data"]["sources"][0]["sampler"];
    let steals = sampler["voiceSteals"]
        .as_u64()
        .unwrap_or_else(|| panic!("必须带 voiceSteals: {response}"));
    let notes_reported = sampler["notes"]
        .as_u64()
        .unwrap_or_else(|| panic!("必须带 notes: {response}"));
    println!(
        "### 20 声部夹具: notes={notes_reported} voiceSteals={steals} label={}",
        sampler["label"]
    );
    assert_eq!(notes_reported, 20, "20 个音符必须全部排程");
    assert!(
        steals > 0,
        "⭐ 20 > 16 个同时声部 ⇒ 引擎的 SFZ 声部池必须窃取（读数不许恒 0）: {sampler}"
    );
}

/// 渲染一次并要求成功（`unsupported` 判据用；失败即点名叫测试红）。
fn render_or_ok(project: &YebanProjectV1, tag: &str) -> Value {
    let scratch = Scratch::new(&format!("known-{tag}"));
    let (mut dispatcher, auth) = dispatcher_with(project, &scratch.join("p.yeban"));
    let out = scratch.join("out.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(
        result["status"], "success",
        "`{tag}` 必须渲染成功: {result}"
    );
    result
}

// ===========================================================================
// T-FIX-417：已被宿主的外部乐器不再登记 deviceChainDsp；第二台仍登记
// ===========================================================================

/// 判据（T-FIX-417）：外部乐器真的被宿主并参与发声时，`unsupported` 不得再
/// 登记 `deviceChainDsp` / `externalPlugins`（渲染诊断必须与音频事实一致）；
/// 负向对照：链上第二台**未绑定**的外部设备仍必须被登记。
#[test]
fn hosted_external_instrument_stops_reporting_device_chain_dsp() {
    let mut hosted = device(72, 0, false);
    hosted.kind = DeviceKind::ExternalInstrument;
    hosted.plugin = Some(PluginBinding {
        path: "stub:sine".to_owned(),
        class: None,
        state: Vec::new(),
    });
    let result = render_or_ok(
        &project(&Spec {
            devices: vec![hosted.clone()],
            ..Spec::default()
        }),
        "hosted-plugin",
    );
    let unsupported = result["data"]["unsupported"]
        .as_array()
        .expect("unsupported 数组");
    let keys: Vec<&str> = unsupported.iter().filter_map(|v| v.as_str()).collect();
    assert!(
        !keys.contains(&"deviceChainDsp"),
        "已宿主并发声的外部乐器不得再报 deviceChainDsp: {result}"
    );
    assert!(
        !keys.contains(&"externalPlugins"),
        "已宿主的外部乐器不得再报 externalPlugins: {result}"
    );
    assert_eq!(
        result["data"]["sources"][0]["kind"], "plugin-instrument",
        "音源须是宿主插件（与音频事实一致）: {result}"
    );
    // T-FIX-504：插件回执必须点名设备，⛔ 不能再只有一个计数或空收据。
    assert_eq!(
        result["data"]["pluginsExecuted"],
        json!(["Lead: dev72 [乐器]"]),
        "已宿主的外部乐器必须进 pluginsExecuted: {result}"
    );
    assert!(
        result["data"]["sources"][0]["peak"].as_f64().unwrap_or(0.0) > 0.0,
        "插件须真的出声（峰值 > 0）: {result}"
    );

    // 同源误报：采样器仍绑着、但外部乐器胜出 ⇒ 采样器不建源，`sfzAmplitude`
    // 没有执行面，不得登记（T-FIX-417 的第二半）。
    let scratch = Scratch::new("hosted-over-sampler");
    let dir = scratch.join("cc-sfz");
    fs::create_dir_all(&dir).expect("建目录");
    write_constant_wav(&dir.join("m.wav"), 0.5, 480, 48_000);
    fs::write(
        dir.join("m.sfz"),
        "<region> sample=m.wav key=69 amplitude_oncc1=20\n",
    )
    .expect("写 SFZ");
    let sfz = dir.join("m.sfz").display().to_string();
    let mut sampler_project = project_with_sampler(Some(&sfz));
    sampler_project
        .tracks
        .get_mut(&id(2))
        .expect("Lead")
        .devices
        .push(hosted.clone());
    sampler_project.validate().expect("夹具合法");
    let over_sampler = render_or_ok(&sampler_project, "hosted-over-sampler");
    let keys: Vec<&str> = over_sampler["data"]["unsupported"]
        .as_array()
        .expect("unsupported 数组")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        !keys.contains(&"sfzAmplitude"),
        "外部乐器胜出时采样器不建源，sfzAmplitude 不得登记: {over_sampler}"
    );
    assert_eq!(
        over_sampler["data"]["sources"][0]["kind"], "plugin-instrument",
        "音源须是宿主插件: {over_sampler}"
    );

    // 负向对照：第一台仍被宿主，第二台未绑定 ⇒ 仍要响亮登记，不许把真缺口修没。
    let mut unbound = device(73, 0, false);
    unbound.kind = DeviceKind::ExternalInstrument;
    let negative = render_or_ok(
        &project(&Spec {
            devices: vec![hosted, unbound],
            ..Spec::default()
        }),
        "plugin-second-unbound",
    );
    let keys: Vec<&str> = negative["data"]["unsupported"]
        .as_array()
        .expect("unsupported 数组")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        keys.contains(&"deviceChainDsp"),
        "第二台未宿主的对外设备仍须登记 deviceChainDsp: {negative}"
    );
    // T-FIX-504：未执行的那台必须被**点名 + 带原因**，而不是只留一个 unsupported 键。
    let not_executed = negative["data"]["pluginsNotExecuted"]
        .as_array()
        .expect("pluginsNotExecuted 数组")
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        not_executed,
        vec!["Lead: dev73 [乐器] (未执行: 未绑定插件)"],
        "第二台未绑定设备必须进 pluginsNotExecuted: {negative}"
    );
}

// ===========================================================================
// 任务单 `#243`：音量自动化（`TrackVolume`）在离线导出里真的被求值
// ===========================================================================

/// 给一条轨加一条 `TrackVolume` 泳道（点按 tick 升序插入）。
fn with_volume_lane(
    mut project: YebanProjectV1,
    track_id: EntityId,
    points: &[(u64, f32)],
    read_enabled: bool,
    first_point_seed: u32,
) -> YebanProjectV1 {
    let target = AutomationTarget::TrackVolume { track_id };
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
    let lane = AutomationLane {
        target,
        points: map,
        read_enabled,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    };
    project
        .tracks
        .get_mut(&track_id)
        .expect("目标音轨必须存在")
        .automation_lanes
        .insert(target, lane);
    project.validate().expect("带自动化泳道的夹具必须合法");
    project
}

/// 渲染并把磁盘字节解回浮点样本。
fn render_samples(
    scratch: &Scratch,
    tag: &str,
    project: &YebanProjectV1,
) -> (Value, Vec<f32>, String) {
    let (mut dispatcher, auth) = dispatcher_with(project, &scratch.join(&format!("{tag}.yeban")));
    let out = scratch.join(&format!("{tag}.wav"));
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{tag}: {result}");
    let samples = verify_file_shape(&result, &out);
    let sha = result["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    (result, samples, sha)
}

/// 4 等段的左声道峰值。
fn four_window_peaks(samples: &[f32], frames: u64) -> [f32; 4] {
    let window = usize::try_from(frames / 4).expect("窗口");
    let mut peaks = [0.0f32; 4];
    for (index, peak) in peaks.iter_mut().enumerate() {
        *peak = window_peak(samples, 2, index * window, window);
    }
    peaks
}

/// 左右两个声道的峰值（交错立体声）。
fn stereo_peaks(samples: &[f32]) -> (f32, f32) {
    let mut left = 0.0f32;
    let mut right = 0.0f32;
    let (pairs, _tail) = samples.as_chunks::<2>();
    for pair in pairs {
        left = left.max(pair[0].abs());
        right = right.max(pair[1].abs());
    }
    (left, right)
}

fn assert_strictly_increasing(peaks: &[f32; 4], context: &str) {
    println!("### {context}: 4 段峰值 = {peaks:?}");
    assert!(
        peaks[0] < peaks[1] && peaks[1] < peaks[2] && peaks[2] < peaks[3],
        "{context}: 4 段必须严格单调递增，实测 {peaks:?}"
    );
}

/// ⭐ 判据 1（核心）：`tick 0 = −24 dB → tick 1920 = 0 dB` 的渐强。
///
/// 4 等段 `window_peak` 严格递增，且 `peak[3]/peak[0] >= 3.0`（理论 15.8×，
/// 下界留余量）。
#[test]
fn a_volume_ramp_is_strictly_monotonic_and_the_last_window_is_at_least_three_times_the_first() {
    let scratch = Scratch::new("automation-ramp");
    let lead = id(2);
    let project = with_volume_lane(
        project(&Spec::default()),
        lead,
        &[(0, -24.0), (1_920, 0.0)],
        true,
        120,
    );
    let (result, samples, sha) = render_samples(&scratch, "ramp", &project);
    let frames = result["data"]["frames"].as_u64().expect("frames");
    assert_eq!(frames, 48_000, "1920 tick @120 BPM / 960 PPQ == 1 秒");
    let peaks = four_window_peaks(&samples, frames);
    assert_strictly_increasing(&peaks, "渐强");
    let ratio = peaks[3] / peaks[0];
    println!("### 渐强 peak[3]/peak[0] = {ratio:.6} / sha256={sha}");
    assert!(ratio >= 3.0, "渐强比值 {ratio} 必须 >= 3.0");
    // 读数：这条泳道真的被应用；没有不支持的自动化目标。
    let data = &result["data"];
    assert_eq!(data["automation"]["lanes"], 1);
    assert_eq!(data["automation"]["evaluableLanes"], 1);
    assert_eq!(data["automation"]["appliedLanes"], 1);
    assert_eq!(data["automation"]["unsupportedLanes"], 0);
    assert_eq!(
        data["automation"]["tracks"][0]["lanes"][0]["target"],
        "TrackVolume"
    );
    assert_eq!(data["automation"]["tracks"][0]["lanes"][0]["applied"], true);
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "被应用的 TrackVolume 泳道不许再报 automationLanes: {data}"
    );
}

/// ⭐ 判据 2（正对照）：同工程**删掉泳道** ⇒ 4 段峰值相等（相对差 ≤ 1e-6）且
/// `sha256` == 基线 `DEFAULT_MASTER_SHA256` ⇒ 单调性来自泳道。
#[test]
fn without_the_volume_lane_the_four_windows_are_equal_and_the_baseline_digest_is_unchanged() {
    let scratch = Scratch::new("automation-control");
    let project = project(&Spec::default());
    let (result, samples, sha) = render_samples(&scratch, "control", &project);
    let frames = result["data"]["frames"].as_u64().expect("frames");
    let peaks = four_window_peaks(&samples, frames);
    println!(
        "### 正对照 4 段峰值 = {peaks:?} / sha={sha} / digest={}",
        result["data"]["masterDigest"]
    );
    // ⚠ `#268`：引擎音色是**双振荡器**（默认带 detune）⇒ 缓慢拍频让 0.5 s 窗口的
    // 峰值本来就不相等（实测第一段 0.776 vs 其余 0.551，约 √2 的拍频峰）。
    // 因此正对照的判据改为"**没有渐强**"：4 段峰值不得单调递增（渐强判据要求
    // `peak[3]/peak[0] >= 3`，拍频远达不到）。机械锚仍是下面那条 `sha256`/摘要。
    assert!(
        !(peaks[0] < peaks[1] && peaks[1] < peaks[2] && peaks[2] < peaks[3]),
        "没有泳道 ⇒ 4 段峰值不得单调递增（拍频不是渐强）: {peaks:?}"
    );
    for (index, peak) in peaks.iter().enumerate() {
        assert!(*peak > 0.1, "正对照第 {index} 段必须真的有声音: {peaks:?}");
    }
    assert_eq!(sha, DEFAULT_MASTER_SHA256, "无自动化路径必须逐字节等于基线");
    assert_eq!(
        result["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "无自动化路径的母带样本摘要必须不变"
    );
}

/// ⭐ 判据 4：`readEnabled:false` 与“删掉泳道”逐字节相同。
#[test]
fn a_disabled_volume_lane_is_byte_identical_to_removing_it() {
    let scratch = Scratch::new("automation-disabled");
    let lead = id(2);
    let project = with_volume_lane(
        project(&Spec::default()),
        lead,
        &[(0, -24.0), (1_920, 0.0)],
        false,
        130,
    );
    let (result, samples, sha) = render_samples(&scratch, "disabled", &project);
    assert_eq!(sha, DEFAULT_MASTER_SHA256, "关掉的泳道必须等于不存在");
    let frames = result["data"]["frames"].as_u64().expect("frames");
    let peaks = four_window_peaks(&samples, frames);
    // ⚠ `#268`：引擎音色的双振荡器拍频让 4 段峰值本来就不相等（与
    // `without_the_volume_lane_*` 同一条读数）⇒ 这里只钉"没有渐强"，机械锚是
    // 上面的 `sha == DEFAULT_MASTER_SHA256`。
    assert!(
        !(peaks[0] < peaks[1] && peaks[1] < peaks[2] && peaks[2] < peaks[3]),
        "关掉的泳道不得产生渐强: {peaks:?}"
    );
    assert_eq!(result["data"]["automation"]["appliedLanes"], 0);
    assert_eq!(result["data"]["automation"]["evaluableLanes"], 0);
    assert_eq!(result["data"]["automation"]["lanes"], 1, "读数里仍可见");
}

/// ⭐ 判据 5：所有点值 == 静态推子 ⇒ 与无泳道**逐字节相同**（走快路径，不是乘 1.0）。
#[test]
fn a_lane_that_is_flat_at_the_static_value_is_byte_identical_to_no_lane() {
    let scratch = Scratch::new("automation-flat");
    let lead = id(2);
    // 静态推子非 0（-3 dB）⇒ 恒等判断不能只靠“值是不是 0”，必须真的比较线性增益。
    let baseline = project(&Spec {
        volume_db: -3.0,
        ..Spec::default()
    });
    let (baseline_result, _, baseline_sha) = render_samples(&scratch, "flat-base", &baseline);
    let project = with_volume_lane(
        project(&Spec {
            volume_db: -3.0,
            ..Spec::default()
        }),
        lead,
        &[(0, -3.0), (960, -3.0), (1_920, -3.0)],
        true,
        140,
    );
    let (result, _samples, sha) = render_samples(&scratch, "flat", &project);
    assert_eq!(sha, baseline_sha, "静态恒等必须逐字节相同");
    assert_eq!(
        result["data"]["masterDigest"], baseline_result["data"]["masterDigest"],
        "静态恒等必须逐位相同"
    );
    assert_eq!(result["data"]["automation"]["appliedLanes"], 1);
    assert_eq!(result["data"]["automation"]["unsupportedLanes"], 0);
}

/// ⭐ `#296` 判据（“只对总线挂 gain”）：**普通源轨**上的巨大 `TrackVolume` 泳道
/// 仍走**源侧**，⛔ 不走 `RenderPlan` 的输出级 —— 否则同一份推子会乘两次。
///
/// 夹具：静态 `-20 dB` ＋ 常值 `0 dB` 泳道（R55 比率 10×）⇒ 输出等于“0 dB 静态、
/// 无泳道”的那条轨（峰值相对差 ≤ 1e-4）；若输出级也乘了 `-20 dB`，峰值会掉回
/// 基线的 1/10。
#[test]
fn a_huge_volume_lane_on_an_ordinary_track_stays_source_side() {
    let scratch = Scratch::new("automation-source-side");
    let lead = id(2);
    let quiet = project(&Spec {
        volume_db: -20.0,
        ..Spec::default()
    });
    let (_, quiet_samples, _) = render_samples(&scratch, "source-side-quiet", &quiet);
    let quiet_peak = quiet_samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    let unity = project(&Spec {
        volume_db: 0.0,
        ..Spec::default()
    });
    let (unity_result, unity_samples, _) = render_samples(&scratch, "source-side-unity", &unity);
    let unity_peak = unity_samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    let project = with_volume_lane(
        project(&Spec {
            volume_db: -20.0,
            ..Spec::default()
        }),
        lead,
        &[(0, 0.0), (1_920, 0.0)],
        true,
        220,
    );
    let (result, samples, sha) = render_samples(&scratch, "source-side", &project);
    let peak = samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    println!(
        "### 普通轨 -20 dB + 0 dB 泳道: peak={peak:.9} unity_peak={unity_peak:.9} \
         quiet_peak={quiet_peak:.9} sha={sha} digest={} unity_digest={}",
        result["data"]["masterDigest"], unity_result["data"]["masterDigest"]
    );
    assert!(
        (peak - unity_peak).abs() <= unity_peak * 1e-4,
        "源侧只乘一次 ⇒ 必须回到 0 dB 静态的峰值: peak={peak} unity={unity_peak} quiet={quiet_peak}"
    );
    assert!(
        peak > quiet_peak * 5.0,
        "若输出级又乘了一次静态推子，峰值会掉回基线: peak={peak} quiet={quiet_peak}"
    );
}

/// ⭐ 判据 6：`mute:true` + 一条 0 dB 的音量泳道 ⇒ 仍全静音、`audible:false`。
#[test]
fn a_zero_db_lane_does_not_resurrect_a_muted_track() {
    let scratch = Scratch::new("automation-mute");
    let lead = id(2);
    // 静态推子 -6 dB、静音；泳道 0 dB ⇒ **非恒等**（比率 ≈ 1.995），真的走到自动化乘法。
    let mut muted_baseline = project(&Spec {
        volume_db: -6.0,
        ..Spec::default()
    });
    muted_baseline.tracks.get_mut(&lead).expect("Lead").mute = true;
    let (_, _, baseline_sha) = render_samples(&scratch, "mute-base", &muted_baseline);
    let mut project = project(&Spec {
        volume_db: -6.0,
        ..Spec::default()
    });
    project.tracks.get_mut(&lead).expect("Lead").mute = true;
    let project = with_volume_lane(project, lead, &[(0, 0.0), (1_920, 0.0)], true, 150);
    let (result, samples, sha) = render_samples(&scratch, "mute", &project);
    assert_eq!(result["data"]["sources"][0]["audible"], false);
    let peak = samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    println!("### 静音轨 + 0 dB 泳道: peak={peak} sha={sha}");
    // 量化前是逐位 0；24-bit TPDF 抖动会给全零信号留下 ≤ 1 LSB
    // （1/8388608 = 1.1920929e-7）。判据：≤ 2 LSB 且与无泳道的静音版逐字节相同。
    assert!(
        peak <= 2.0 / 8_388_608.0,
        "静音轨 + 0 dB 泳道必须仍全静音（peak={peak}）"
    );
    assert_eq!(sha, baseline_sha, "自动化不许改变静音轨的字节");
}

/// ⭐ 判据 7：点超出内容末端 ⇒ `frames` 与无泳道相同（自动化不延长母带）。
#[test]
fn points_past_the_end_do_not_extend_the_master() {
    let scratch = Scratch::new("automation-length");
    let lead = id(2);
    let baseline = project(&Spec::default());
    let (baseline_result, _, _) = render_samples(&scratch, "length-base", &baseline);
    let project = with_volume_lane(
        project(&Spec::default()),
        lead,
        &[(0, -12.0), (99_999, 0.0)],
        true,
        160,
    );
    let (result, _, _) = render_samples(&scratch, "length-auto", &project);
    assert_eq!(
        result["data"]["frames"], baseline_result["data"]["frames"],
        "超出末端的点不许延长母带"
    );
}

/// ⭐ 主总线是**第二个站点**：master 上的 `TrackVolume` 泳道也真的改变母带。
#[test]
fn a_master_volume_ramp_is_monotonic_and_applied() {
    let scratch = Scratch::new("automation-master");
    let master = id(1);
    let project = with_volume_lane(
        project(&Spec::default()),
        master,
        &[(0, -24.0), (1_920, 0.0)],
        true,
        170,
    );
    let (result, samples, _sha) = render_samples(&scratch, "master-ramp", &project);
    let frames = result["data"]["frames"].as_u64().expect("frames");
    let peaks = four_window_peaks(&samples, frames);
    assert_strictly_increasing(&peaks, "主总线渐强");
    assert!(peaks[3] / peaks[0] >= 3.0, "{peaks:?}");
    let lanes = &result["data"]["automation"]["tracks"][0]["lanes"];
    assert_eq!(lanes[0]["target"], "TrackVolume");
    assert_eq!(lanes[0]["applied"], true);
    assert_eq!(result["data"]["automation"]["unsupportedLanes"], 0);
}

/// ⭐ 判据 9（第一处谎）：**空泳道不进 `unsupported`**，但读数里可见。
#[test]
fn an_empty_lane_is_visible_in_the_reading_but_not_reported_as_unsupported() {
    let scratch = Scratch::new("automation-empty");
    let master = id(1);
    let project = with_volume_lane(project(&Spec::default()), master, &[], true, 180);
    let (result, _, sha) = render_samples(&scratch, "empty", &project);
    println!(
        "### 空泳道: sha={sha} automation={}",
        result["data"]["automation"]
    );
    assert_eq!(sha, DEFAULT_MASTER_SHA256, "空泳道等于不存在");
    let data = &result["data"];
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "空泳道不许进 unsupported: {data}"
    );
    assert_eq!(data["automation"]["lanes"], 1);
    assert_eq!(data["automation"]["evaluableLanes"], 0);
    assert_eq!(data["automation"]["appliedLanes"], 0);
    assert_eq!(data["automation"]["tracks"][0]["lanes"][0]["points"], 0);
    assert_eq!(
        data["automation"]["tracks"][0]["lanes"][0]["evaluable"],
        false
    );
}

/// ⭐ `#296` 判据 4：**静态**主总线 `pan`（没有自动化泳道）也真的被乘 —— 这是
/// `masterPan` 键退役的**依据**（不是"决定不报它"）。
///
/// `master.pan = +0.5` ⇒ 右声道峰值 > 左声道；`sha`/`masterDigest` 与居中基线不同；
/// `unsupported` 里**不再**出现 `masterPan`（它已不在 `KNOWN_UNSUPPORTED_KEYS` 里）。
#[test]
fn a_static_master_pan_is_applied_and_not_reported() {
    let scratch = Scratch::new("master-pan-static");
    let master = id(1);
    let baseline = project(&Spec::default());
    let (base_result, base_samples, base_sha) =
        render_samples(&scratch, "master-pan-static-base", &baseline);
    let (base_left, base_right) = stereo_peaks(&base_samples);
    assert!(
        (base_left - base_right).abs() <= base_left * 1e-4,
        "正对照（居中）左右峰值必须相等: L={base_left} R={base_right}"
    );
    let mut project = baseline;
    project.tracks.get_mut(&master).expect("Master").pan = 0.5;
    project.validate().expect("夹具合法");
    let (result, samples, sha) = render_samples(&scratch, "master-pan-static", &project);
    let (left, right) = stereo_peaks(&samples);
    let data = &result["data"];
    println!(
        "### 静态 masterPan(+0.5): L={left:.9} R={right:.9} ratio={:.6} sha={sha} \
         digest={} baseline_sha={base_sha} baseline_digest={} unsupported={}",
        right / left,
        data["masterDigest"],
        base_result["data"]["masterDigest"],
        data["unsupported"]
    );
    assert!(
        left > 0.0 && right > 0.0,
        "母带必须非静音: L={left} R={right}"
    );
    assert_ne!(left, right, "静态主总线声相必须让左右声道不再相等");
    assert!(right > left, "pan=+0.5 必须右重: L={left} R={right}");
    assert_ne!(sha, base_sha, "静态主总线声相必须真的改变文件字节");
    assert_ne!(
        data["masterDigest"], base_result["data"]["masterDigest"],
        "静态主总线声相必须真的改变母带样本"
    );
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "masterPan"),
        "masterPan 已退役 ⇒ 不许再出现在 unsupported: {data}"
    );
}

/// ⭐ `#296` 判据 3：**主总线 `TrackPan`** 现在真的移动立体声像（裁决 A）。
///
/// `pan = +0.5` 的常值泳道 ⇒ 右声道峰值 > 左声道（等功率曲线 `θ = 0.375π`：
/// `cos = 0.3827` / `sin = 0.9239`）；正对照（同一工程删掉泳道）左右**相等**。
/// `sha`/`masterDigest` 与基线都必须真的改变 —— 证明不是"登记成支持了却不动音频"。
#[test]
fn a_master_pan_lane_moves_the_master_stereo_image() {
    let scratch = Scratch::new("automation-master-pan");
    let master = id(1);
    let baseline = project(&Spec::default());
    let (base_result, base_samples, base_sha) =
        render_samples(&scratch, "master-pan-base", &baseline);
    let (base_left, base_right) = stereo_peaks(&base_samples);
    // WAV 是 24-bit TPDF 抖动后的字节 ⇒ 左右只差 ≤ 1 LSB（不是逐位相等）。
    assert!(
        (base_left - base_right).abs() <= base_left * 1e-4,
        "正对照（居中）左右峰值必须相等（≤ 1e-4 相对差）: L={base_left} R={base_right}"
    );
    let mut project = baseline.clone();
    let target = AutomationTarget::TrackPan { track_id: master };
    let point = AutomationPoint {
        id: id(190),
        tick: 0,
        value: 0.5,
        curve: CurveType::Linear,
    };
    project
        .tracks
        .get_mut(&master)
        .expect("Master")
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
    project.validate().expect("夹具合法");
    let (result, samples, sha) = render_samples(&scratch, "master-pan-auto", &project);
    let (left, right) = stereo_peaks(&samples);
    let data = &result["data"];
    println!(
        "### master TrackPan(+0.5): L={left:.9} R={right:.9} ratio={:.6} sha={sha} \
         digest={} baseline_sha={base_sha} baseline_digest={} unsupported={} automation={}",
        right / left,
        data["masterDigest"],
        base_result["data"]["masterDigest"],
        data["unsupported"],
        data["automation"]
    );
    assert!(
        left > 0.0 && right > 0.0,
        "母带必须非静音: L={left} R={right}"
    );
    assert_ne!(left, right, "主总线声相必须让左右声道不再相等");
    assert!(right > left, "pan=+0.5 必须右重: L={left} R={right}");
    assert_ne!(sha, base_sha, "主总线声相必须真的改变文件字节");
    assert_ne!(
        data["masterDigest"], base_result["data"]["masterDigest"],
        "主总线声相必须真的改变母带样本"
    );
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "主总线 TrackPan 已应用 ⇒ 不许再登记 automationLanes: {data}"
    );
    assert_eq!(data["automation"]["unsupportedLanes"], 0);
    assert_eq!(data["automation"]["tracks"][0]["lanes"][0]["applied"], true);
    assert_eq!(
        data["automation"]["tracks"][0]["lanes"][0]["supported"],
        true
    );
    assert_eq!(
        data["automation"]["tracks"][0]["lanes"][0]["evaluable"],
        true
    );
}

/// `lead → bus → master` 的总线夹具（`bus` 是一条 `AuxReturn`，没有自己的源）。
///
/// 直连 `lead → master`（`id(40)`）被删掉，信号**只**经总线到母带 —— 这样总线的
/// 推子 / mute / solo / 声相读数不会被直达声盖住。
fn bus_project() -> YebanProjectV1 {
    let master = id(1);
    let lead = id(2);
    let bus = id(3);
    let mut project = project(&Spec::default());
    project.tracks.insert(
        bus,
        TrackV3 {
            id: bus,
            name: "Bus".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(bus);
    let to_bus = id(50);
    project.routing_graph.edges.insert(
        to_bus,
        RoutingEdge {
            id: to_bus,
            source_node: lead,
            destination_node: bus,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let from_bus = id(51);
    project.routing_graph.edges.insert(
        from_bus,
        RoutingEdge {
            id: from_bus,
            source_node: bus,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.routing_graph.edges.remove(&id(40));
    project.validate().expect("总线夹具合法");
    project
}

/// 给一条轨加一条 `TrackPan` 泳道（点按 tick 升序插入）。
fn with_pan_lane(
    mut project: YebanProjectV1,
    track_id: EntityId,
    points: &[(u64, f32)],
    read_enabled: bool,
    first_point_seed: u32,
) -> YebanProjectV1 {
    let target = AutomationTarget::TrackPan { track_id };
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
    let lane = AutomationLane {
        target,
        points: map,
        read_enabled,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    };
    project
        .tracks
        .get_mut(&track_id)
        .expect("目标音轨必须存在")
        .automation_lanes
        .insert(target, lane);
    project.validate().expect("带声相泳道的夹具必须合法");
    project
}

/// 左右声道在 `[start, start + frames)` 内的 RMS（独立实现，单位：样本）。
fn stereo_window_rms(samples: &[f32], channels: usize, start: usize, frames: usize) -> (f64, f64) {
    let available = samples.len() / channels;
    let mut left = 0.0f64;
    let mut right = 0.0f64;
    let mut count = 0usize;
    for frame in start..(start + frames).min(available) {
        let l = f64::from(samples[frame * channels]);
        let r = f64::from(samples[frame * channels + 1]);
        left += l * l;
        right += r * r;
        count += 1;
    }
    if count == 0 {
        return (0.0, 0.0);
    }
    ((left / count as f64).sqrt(), (right / count as f64).sqrt())
}

/// ⭐ B2：**中性总线**（`pan = 0` / `mute = solo = false` / 无泳道）的总线输出级是
/// 恒等 ⇒ `lead → bus → master` 与 `lead → master` **逐字节相同**。
///
/// 这是"B2 不改既有工程"的机械锚：只要总线的三个静态字段保持中性、且没有
/// `TrackPan` 泳道，B2 的输出级就一个样本都不碰。
#[test]
fn a_neutral_bus_is_bit_identical_to_the_direct_baseline() {
    let scratch = Scratch::new("bus-neutral");
    let (result, _samples, sha) = render_samples(&scratch, "neutral-bus", &bus_project());
    println!(
        "### 中性总线: sha={sha} digest={}（直连基线 {DEFAULT_MASTER_SHA256} / {DEFAULT_MASTER_DIGEST}）",
        result["data"]["masterDigest"]
    );
    assert_eq!(
        sha, DEFAULT_MASTER_SHA256,
        "中性总线的整文件 sha 必须等于直连基线"
    );
    assert_eq!(
        result["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "中性总线的母带样本摘要必须等于直连基线"
    );
}

/// ⭐ B2b：总线 `mute = true` ⇒ **整条总线**输出为 0（入边 ＋ 自有源一起静音）。
#[test]
fn a_bus_mute_silences_the_whole_bus() {
    let scratch = Scratch::new("bus-mute");
    let (base, _samples, base_sha) = render_samples(&scratch, "mute-base", &bus_project());
    let mut project = bus_project();
    project.tracks.get_mut(&id(3)).expect("Bus").mute = true;
    project.validate().expect("静音总线夹具合法");
    let (result, samples, sha) = render_samples(&scratch, "mute-on", &project);
    let muted_peak = peak(&samples);
    let frames = result["data"]["frames"].as_u64().expect("frames");
    let muted_windows = four_window_peaks(&samples, frames);
    println!(
        "### 总线 mute: base_sha={base_sha} sha={sha} peak={muted_peak:.9}          four_windows={muted_windows:?} base_peak={:.9}",
        peak(&_samples)
    );
    assert!(
        muted_peak <= DITHER_ONLY_PEAK,
        "总线 mute ⇒ 输出只剩抖动噪声: peak={muted_peak}"
    );
    assert_ne!(sha, base_sha, "总线 mute 必须真的改变文件字节");
    assert_ne!(result["data"]["masterDigest"], base["data"]["masterDigest"]);
}

/// ⭐ B2c：一条源轨 solo ⇒ **未 solo 的总线**静音；总线 `solo_safe = true` ⇒ 仍可闻。
///
/// 两条读数合起来钉住既有语义 `audible = !mute && (!any_solo || solo || solo_safe)`：
/// 没有 `solo_safe` 时总线被 `any_solo` 门掉，加了 `solo_safe` 后母带与"无 solo 的
/// 正对照"**逐字节相同**。
#[test]
fn a_bus_is_muted_by_another_tracks_solo_unless_it_is_solo_safe() {
    let scratch = Scratch::new("bus-solo");
    let (_base, _base_samples, base_sha) = render_samples(&scratch, "solo-base", &bus_project());

    let mut soloed = bus_project();
    soloed.tracks.get_mut(&id(2)).expect("Lead").solo = true;
    soloed.validate().expect("solo 夹具合法");
    let (_solo_result, solo_samples, solo_sha) = render_samples(&scratch, "solo-on", &soloed);
    let solo_peak = peak(&solo_samples);
    println!("### 源轨 solo / 总线未 solo: sha={solo_sha} peak={solo_peak:.9}");
    assert!(
        solo_peak <= DITHER_ONLY_PEAK,
        "未 solo 的总线必须被 any_solo 门掉: peak={solo_peak}"
    );
    assert_ne!(solo_sha, base_sha, "总线被 solo 门掉必须改变文件字节");

    let mut safe = bus_project();
    safe.tracks.get_mut(&id(2)).expect("Lead").solo = true;
    safe.tracks.get_mut(&id(3)).expect("Bus").solo_safe = true;
    safe.validate().expect("solo_safe 夹具合法");
    let (_safe_result, safe_samples, safe_sha) = render_samples(&scratch, "solo-safe", &safe);
    println!(
        "### 源轨 solo / 总线 solo_safe: sha={safe_sha} peak={:.9}",
        peak(&safe_samples)
    );
    assert!(
        peak(&safe_samples) > 0.1,
        "solo_safe 的总线必须仍可闻: peak={}",
        peak(&safe_samples)
    );
    assert_eq!(
        safe_sha, base_sha,
        "solo_safe 的总线 + 唯一源轨 solo ⇒ 与无 solo 正对照逐字节相同"
    );
}

/// ⭐ B2a 静态：总线 `pan = -0.5` ⇒ 整条总线左重；比值 = `tan(3π/8)`。
#[test]
fn a_bus_static_pan_moves_the_whole_bus() {
    let scratch = Scratch::new("bus-pan-static");
    let mut project = bus_project();
    project.tracks.get_mut(&id(3)).expect("Bus").pan = -0.5;
    project.validate().expect("声相夹具合法");
    let (result, samples, sha) = render_samples(&scratch, "pan-static", &project);
    let (left, right) = stereo_peaks(&samples);
    let ratio = left / right;
    let expected = (3.0_f32 * core::f32::consts::FRAC_PI_8).tan();
    println!(
        "### 总线静态 pan(-0.5): L={left:.9} R={right:.9} ratio={ratio:.9} \
         expected={expected:.9} sha={sha} digest={}",
        result["data"]["masterDigest"]
    );
    assert!(
        (ratio - expected).abs() < 1.0e-4,
        "总线 pan(-0.5) 的 L/R 必须等于 tan(3π/8)={expected}: ratio={ratio}"
    );
}

/// ⭐ B2a 泳道：总线的 `TrackPan` 泳道（`-1 → +1`）在输出级真的被应用。
#[test]
fn a_bus_pan_lane_is_applied_at_the_output_stage() {
    let scratch = Scratch::new("bus-pan-lane");
    let bus = id(3);
    let project = with_pan_lane(bus_project(), bus, &[(0, -1.0), (1_920, 1.0)], true, 300);
    let (result, samples, sha) = render_samples(&scratch, "pan-lane", &project);
    let data = &result["data"];
    let frames = usize::try_from(data["frames"].as_u64().expect("frames")).expect("frames");
    // 只看两端的 1/4：中间 1/2 正在扫过中心，会把 L/R 比拉平（实测 2.198，不是判据坏了）。
    let quarter = frames / 4;
    let (early_l, early_r) = stereo_window_rms(&samples, 2, 0, quarter);
    let (late_l, late_r) = stereo_window_rms(&samples, 2, frames - quarter, quarter);
    println!(
        "### 总线 TrackPan 泳道: early L/R={early_l:.9}/{early_r:.9} \
         late L/R={late_l:.9}/{late_r:.9} sha={sha} automation={}",
        data["automation"]
    );
    assert!(
        early_l > early_r * 3.0,
        "泳道起点(-1)必须左重: L={early_l} R={early_r}"
    );
    assert!(
        late_r > late_l * 3.0,
        "泳道终点(+1)必须右重: L={late_l} R={late_r}"
    );
    assert_eq!(data["automation"]["lanes"], 1);
    assert_eq!(data["automation"]["evaluableLanes"], 1);
    assert_eq!(data["automation"]["appliedLanes"], 1);
    assert_eq!(data["automation"]["unsupportedLanes"], 0);
    let lane = &data["automation"]["tracks"][0]["lanes"][0];
    assert_eq!(lane["target"], "TrackPan");
    assert_eq!(lane["supported"], true);
    assert_eq!(lane["applied"], true);
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "可达总线的声相泳道已应用 ⇒ 不许再登记 automationLanes: {data}"
    );
}

/// ⭐ `#296` 判据 1：**可达总线轨**的 `TrackVolume` 泳道在**输出级**真的被乘。
///
/// 夹具与 `#257` 的 bus-only 判据同一个（`lead → bus → master`），但这次总线**能到达
/// 母带** ⇒ `supported:true`、`sha`/`masterDigest` 真的改变、4 段峰值按
/// `-24 dB → 0 dB` 单调上升。正对照（同工程删掉泳道）的 `sha` 是三段里唯一不动的。
#[test]
fn a_reachable_bus_volume_lane_is_applied_at_the_output_stage() {
    let scratch = Scratch::new("automation-bus");
    let master = id(1);
    let lead = id(2);
    let bus = id(3);
    let mut project = project(&Spec::default());
    project.tracks.insert(
        bus,
        TrackV3 {
            id: bus,
            name: "Bus".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(bus);
    let to_bus = id(50);
    project.routing_graph.edges.insert(
        to_bus,
        RoutingEdge {
            id: to_bus,
            source_node: lead,
            destination_node: bus,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let from_bus = id(51);
    project.routing_graph.edges.insert(
        from_bus,
        RoutingEdge {
            id: from_bus,
            source_node: bus,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    // ⭐ 让信号**只**经总线到母带：删掉默认夹具的 `lead → master` 直连，否则
    // 直达声会盖住总线推子的读数（单调性测不出来）。`lead → bus → master` 保留。
    project.routing_graph.edges.remove(&id(40));
    project.validate().expect("总线夹具合法");
    // 正对照：同一张图、**没有**泳道（总线静态 0 dB）。
    let baseline = project.clone();
    let (base_result, base_samples, base_sha) = render_samples(&scratch, "bus-base", &baseline);
    let base_frames = base_result["data"]["frames"].as_u64().expect("frames");
    let base_peaks = four_window_peaks(&base_samples, base_frames);
    // 被测：总线轨上 `-24 dB → 0 dB` 的 TrackVolume 泳道。
    let project = with_volume_lane(project, bus, &[(0, -24.0), (1_920, 0.0)], true, 200);
    let (result, samples, sha) = render_samples(&scratch, "bus-auto", &project);
    let data = &result["data"];
    let frames = data["frames"].as_u64().expect("frames");
    let peaks = four_window_peaks(&samples, frames);
    assert_strictly_increasing(&peaks, "总线推子渐强");
    assert!(
        peaks[3] / peaks[0] >= 3.0,
        "总线推子渐强比值必须 >= 3.0: {peaks:?}"
    );
    // ⚠ 末段峰值与静态基线**不逐字相等**：音符包络在 1 s 末段已经衰减，而 4 等段
    // 峰值取的是窗口内的最大值 ⇒ `base_peaks` 只作为读数报出，不拿它当判据。
    println!(
        "### 可达总线 TrackVolume: peaks={peaks:?} base_peaks={base_peaks:?} sha={sha} \
         digest={} base_sha={base_sha} base_digest={} unsupported={} automation={}",
        data["masterDigest"],
        base_result["data"]["masterDigest"],
        data["unsupported"],
        data["automation"]
    );
    assert_ne!(sha, base_sha, "总线推子必须真的改变文件字节");
    assert_ne!(
        data["masterDigest"], base_result["data"]["masterDigest"],
        "总线推子必须真的改变母带样本"
    );
    assert!(
        !data["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|value| value == "automationLanes"),
        "可达总线的音量泳道已应用 ⇒ 不许再登记 automationLanes: {data}"
    );
    assert_eq!(data["automation"]["unsupportedLanes"], 0);
    let bus_report = data["automation"]["tracks"]
        .as_array()
        .expect("tracks")
        .iter()
        .find(|track| track["node"] == bus.to_canonical_string())
        .expect("读数必须包含 bus 轨");
    assert_eq!(bus_report["lanes"][0]["target"], "TrackVolume");
    assert_eq!(bus_report["lanes"][0]["evaluable"], true);
    assert_eq!(bus_report["lanes"][0]["applied"], true);
    assert_eq!(bus_report["lanes"][0]["supported"], true);
}

/// ⭐ 判据 10：同工程两次渲染的 `masterDigest` 相同（自动化不引入熵源）。
#[test]
fn volume_automation_is_deterministic_across_two_renders() {
    let scratch = Scratch::new("automation-determinism");
    let lead = id(2);
    let project = with_volume_lane(
        project(&Spec::default()),
        lead,
        &[(0, -24.0), (1_920, 0.0)],
        true,
        210,
    );
    let (first, _, sha_a) = render_samples(&scratch, "det-a", &project);
    let (second, _, sha_b) = render_samples(&scratch, "det-b", &project);
    println!(
        "### 确定性: sha_a={sha_a} sha_b={sha_b} digest_a={} digest_b={}",
        first["data"]["masterDigest"], second["data"]["masterDigest"]
    );
    assert_eq!(sha_a, sha_b, "两次渲染必须逐字节相同");
    assert_eq!(
        first["data"]["masterDigest"], second["data"]["masterDigest"],
        "两次渲染的母带摘要必须相同"
    );
}

/// ⭐ `#247` 端到端判据：**同一 tick 表**在 44.1 / 48 / 96 kHz 上收口后，
/// 48/96 kHz 的三件套（`frames` / `masterDigest` / `sha256`）与收口前**逐字相同**，
/// 而 44.1 kHz 的 `frames` 从 7717 变为 7718（母带摘要与文件摘要随之改变）。
///
/// 夹具：60 BPM / 960 PPQ，一条 MIDI 音符与摆放都是 `0..168` tick。
/// `168 × 45.9375 = 7717.5` ⇒ 半值远离零 ⇒ **7718**；旧的 MCP 求值顺序
/// （`tick × 60 / ppq / bpm × sr`）在浮点上得 `7717.4999999999995` ⇒ 7717。
/// 48 kHz 是 8400 帧、96 kHz 是 16800 帧，两种顺序都逐位相同。
///
/// 可被什么注入弄红：
/// - 把 `yeban_model::time_math::ticks_to_frames` 的求值顺序改回旧 MCP 顺序
///   ⇒ 44.1 kHz 的 `frames` 变回 7717；
/// - 改坏模型层的 `round`/`samples_per_tick` ⇒ 48/96 kHz 的摘要也变。
#[test]
fn tick_conversion_is_shared_and_keeps_the_48_and_96_khz_summaries() {
    let expected = [
        (
            44_100u32,
            7_718u64,
            "59fd7b37dc94696e9bb81164698a897cfcad7da7b010cf48baad2bfd5b7fb487",
            // `#255`: 奇数长度 CodingHistory 的 bext 长度字段 +1（样本摘要不变）。
            "0c6e61e735f25343a3543b7ff3b2bc87d497668df5d602b1ba7448231be95cbc",
        ),
        (
            48_000,
            8_400,
            "74478758b3953b5e5c6a509a65ed81b51354e4466bdde18cae89136d7c668724",
            // `#255`: 奇数长度 CodingHistory 的 bext 长度字段 +1（样本摘要不变）。
            "0ce848174c76055a4ad19977620feb2387319aaa3d218d6b52102a05f221b74b",
        ),
        (
            96_000,
            16_800,
            "99b44cb15615db342bf39ca06dbb289ca2c19a58977dd0a7ef49403906d895ba",
            // `#255`: 奇数长度 CodingHistory 的 bext 长度字段 +1（样本摘要不变）。
            "3a50bdd3743b878a25e6b7cb82ed61464c12277feea441dfd349f8be1c5cb6b0",
        ),
    ];
    for (rate, frames, digest, sha256) in expected {
        let scratch = Scratch::new("tickconv");
        let spec = Spec {
            bpm: 60.0,
            end_tick: 168,
            ..Spec::default()
        };
        let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
        let out = scratch.join("master.wav");
        let result = call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": rate, "path": out.display().to_string()}),
        );
        assert_eq!(result["status"], "success", "{result}");
        let data = &result["data"];
        assert_eq!(data["frames"], frames, "{rate} Hz 的帧数");
        assert_eq!(data["masterDigest"], digest, "{rate} Hz 的母带摘要");
        assert_eq!(data["sha256"], sha256, "{rate} Hz 的文件摘要");
    }
}

/// ⭐ `#268`（`ADR-0011`）：引擎音源装配失败的 `reason` 必须留在**机器可读词表**里。
///
/// 这条映射是**防御性**的：合法工程上，`build` 的探针编译会先拒绝同一批路由错误
/// （没有主总线 / 路由图非法），`EngineSnapshot::from_project` 因此拿不到一个
/// 只在它那里失败、而计划编译通过的工程。即便如此，⛔ 不能让它退化成一条**没有
/// `reason`** 的失败 —— "引擎装不上"必须能被调用方按词分类。
#[test]
fn the_engine_source_failure_reason_is_registered_in_the_vocabulary() {
    let vocabulary = include_str!("fault_vocabulary.rs");
    assert!(
        vocabulary.contains("GOLDEN_REASONS") && vocabulary.contains("\"engineSource\""),
        "`engineSource` 必须登记在 tests/fault_vocabulary.rs 的黄金表里"
    );
}

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#303`：压缩级接通（pre-pan tap 的两条端到端判据）
// ---------------------------------------------------------------------------

/// 整段母带的**能量**（样本平方和；两声道一起算）。
///
/// 比较"压缩 / 不压缩"用它而不是峰值：峰值只看个别样本，能量对整段稳定，
/// 而 pan 的左右增益在分子分母里**同时出现** ⇒ 比值与声相无关（这正是判据 5 的算术）。
fn master_energy(samples: &[f32]) -> f64 {
    samples
        .iter()
        .map(|&sample| f64::from(sample) * f64::from(sample))
        .sum()
}

/// 判据 5（`#303` 裁决一）：**压缩量不受声相影响** ⇒ 检波器在声相**之前**。
///
/// 同一份音符、三档声相（`0` / `+0.8` / `−0.8`），各渲两遍（有 / 无压缩）：
/// 能量比 `E_compressed / E_dry` = 压缩增益的均方（pan 增益抵消）。
/// 三档必须相等；修前压缩不执行 ⇒ 三档都是 1（这不是通过，只是"没压"）。
#[test]
fn the_compression_amount_does_not_depend_on_pan() {
    let scratch = Scratch::new("compressor-pan");
    let compressor = |seed: u32| {
        effect(
            seed,
            &[
                ("threshold_db", -30.0),
                ("ratio", 4.0),
                ("knee_db", 0.0),
                ("attack_s", 0.002),
                ("release_s", 0.050),
                ("makeup_db", 0.0),
            ],
        )
    };
    let mut ratios = Vec::new();
    for (index, pan) in [0.0f32, 0.8, -0.8].into_iter().enumerate() {
        let dry = project(&Spec {
            pan,
            ..Spec::default()
        });
        let wet = project(&Spec {
            pan,
            devices: vec![compressor(90 + index as u32)],
            ..Spec::default()
        });
        let (dry_result, dry_samples, dry_sha) =
            render_samples(&scratch, &format!("dry-{index}"), &dry);
        let (wet_result, wet_samples, wet_sha) =
            render_samples(&scratch, &format!("wet-{index}"), &wet);
        let dry_energy = master_energy(&dry_samples);
        let wet_energy = master_energy(&wet_samples);
        let ratio = wet_energy / dry_energy;
        println!(
            "### #303 pan={pan:+.3}: E_dry={dry_energy:.9e} E_wet={wet_energy:.9e} \
             ratio={ratio:.9} dry_sha={dry_sha} wet_sha={wet_sha} \
             dry_digest={} wet_digest={}",
            dry_result["data"]["masterDigest"], wet_result["data"]["masterDigest"]
        );
        assert!(
            ratio < 0.5,
            "pan={pan}: 压缩必须真的压（能量比应远小于 1），实得 {ratio}"
        );
        ratios.push((pan, ratio));
    }
    let (base_pan, base_ratio) = ratios[0];
    for (pan, ratio) in &ratios[1..] {
        let relative = (ratio - base_ratio).abs() / base_ratio;
        assert!(
            relative < 1.0e-5,
            "pan={pan} 的压缩量 {ratio} 与 pan={base_pan} 的 {base_ratio} 不同（相对差 {relative:.3e}）\
             —— 检波器不在声相之前"
        );
    }
    println!("### #303 三档能量比: {ratios:?}（必须相等 ⇒ 检波在声相前）");
}

/// 判据（`#303` 边界 ①）：被压缩轨的 `sources[].peak` 是**插入链之前**的读数。
///
/// 两个断言：
/// 1. 居中轨（`pan = 0`）：**有 / 无压缩**的 `sources[].peak` **逐位相等** —— 探针在
///    `inserts.process` **之前**，压缩不改它；
/// 2. 会压缩的轨把声相搬到输出级 ⇒ `pan = +0.8` 时源读数仍是**声相之前** ⇒ 与居中档
///    逐位相等（修前声相在源里，这一条会差 3–6 dB）。
#[test]
fn a_compressed_track_source_peak_is_taken_before_the_insert_chain() {
    let scratch = Scratch::new("compressor-source-peak");
    let compressor = |seed: u32| effect(seed, &[("threshold_db", -30.0), ("ratio", 4.0)]);

    let dry = project(&Spec::default());
    let wet = project(&Spec {
        devices: vec![compressor(80)],
        ..Spec::default()
    });
    let panned = project(&Spec {
        pan: 0.8,
        devices: vec![compressor(81)],
        ..Spec::default()
    });
    let (dry_result, _, dry_sha) = render_samples(&scratch, "peak-dry", &dry);
    let (wet_result, _, wet_sha) = render_samples(&scratch, "peak-wet", &wet);
    let (panned_result, _, panned_sha) = render_samples(&scratch, "peak-panned", &panned);

    let peak = |result: &Value| -> f64 {
        result["data"]["sources"][0]["peak"]
            .as_f64()
            .unwrap_or_else(|| panic!("sources[0].peak 必须是数: {result}"))
    };
    let (dry_peak, wet_peak, panned_peak) =
        (peak(&dry_result), peak(&wet_result), peak(&panned_result));
    println!(
        "### #303 源峰值读数: dry={dry_peak:.9} wet={wet_peak:.9} wet(pan=+0.8)={panned_peak:.9}；\
         dry_sha={dry_sha} wet_sha={wet_sha} panned_sha={panned_sha}；\
         dry_peak_after={} wet_peak_after={}",
        dry_result["data"]["peak"]["after"], wet_result["data"]["peak"]["after"]
    );
    assert_eq!(
        dry_peak, wet_peak,
        "压缩开关不得改变源峰值读数（探针在插入链之前）"
    );
    assert_eq!(
        dry_peak, panned_peak,
        "会压缩的轨的源峰值是声相之前的读数 ⇒ 与居中档逐位相等（修前会差 3–6 dB）"
    );
    assert_ne!(
        wet_result["data"]["masterDigest"], dry_result["data"]["masterDigest"],
        "同一条判据必须同时证明压缩真的改了母带（不是'什么都没发生'）"
    );
}

// ===========================================================================
// 任务单 `#315`：侧链边的两个读数 —— "声明了 N 条、求和了 M 条"
// ===========================================================================

/// 给工程加一条侧链边（`source → destination`）。
fn with_sidechain_edge(
    mut project: YebanProjectV1,
    seed: u32,
    source: EntityId,
    destination: EntityId,
) -> YebanProjectV1 {
    project.routing_graph.edges.insert(
        id(seed),
        RoutingEdge {
            id: id(seed),
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.validate().expect("带侧链边的夹具必须合法");
    project
}

/// 逐件链读数（逐件处理线期 2 立、期 3 改钉）：无逐件链的工程报
/// `0 / 0`；带两组逐件链的工程报「声明 2 / 未应用 0」——期 3 的
/// LaneSplitSource 已把离线逐件渲染接通，两组链都应用，未应用数
/// 是「声明 − 已应用」的如实读数，⛔ 不许把未应用报成已生效。
#[test]
fn lane_chain_counts_report_declared_and_unapplied() {
    let baseline = render_or_ok(&project(&Spec::default()), "lane-baseline");
    assert_eq!(baseline["data"]["laneChainsDeclared"], 0, "{baseline}");
    assert_eq!(baseline["data"]["laneChainsUnapplied"], 0, "{baseline}");

    let mut with_lanes = project(&Spec::default());
    let lead = id(2);
    with_lanes
        .tracks
        .get_mut(&lead)
        .expect("lead 轨")
        .lane_chains = vec![
        LaneChainDef {
            keys: vec![36],
            name: "kick".to_owned(),
            devices: Vec::new(),
            pan: None,
            gain_db: None,
        },
        LaneChainDef {
            keys: vec![42, 46],
            name: "hats".to_owned(),
            devices: Vec::new(),
            pan: Some(0.25),
            gain_db: None,
        },
    ];
    with_lanes.validate().expect("带逐件链的夹具必须合法");
    let rendered = render_or_ok(&with_lanes, "lane-two");
    assert_eq!(rendered["data"]["laneChainsDeclared"], 2, "{rendered}");
    assert_eq!(rendered["data"]["laneChainsUnapplied"], 0, "{rendered}");

    // 两个读数必须声明在 `outputSchema` 里（否则 agent 读不到它们）。
    let schema = yeban_mcp::tools::catalog()["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "yeban_render_master")
        .expect("render_master 必须在 tools/list 里")["outputSchema"]
        .clone();
    let declared = yeban_mcp::output_schema::declared_fields(&schema);
    for field in ["laneChainsDeclared", "laneChainsUnapplied"] {
        assert!(
            declared.iter().any(|name| name == field),
            "`{field}` 必须被 outputSchema 声明，实测已声明 {declared:?}"
        );
        assert_eq!(
            schema["properties"][field]["type"], "integer",
            "`{field}` 的类型必须是 integer: {schema}"
        );
    }
}

/// 从一份 `data` 里读出三个侧链读数
/// `(求和条数, 声明条数, 声明了但没有键输入路径的条数)`。
fn sidechain_readings(result: &Value) -> (u64, u64, u64) {
    let data = &result["data"];
    let read = |field: &str| -> u64 {
        data[field].as_u64().unwrap_or_else(|| {
            panic!("`{field}` 必须是读数（整数），实测 {result}");
        })
    };
    (
        read("sidechainEdgesSummedAsOrdinaryAudio"),
        read("sidechainEdgesInRoutingGraph"),
        read("sidechainEdgesDeclaredWithoutKeyInput"),
    )
}

/// 把默认夹具改成 `lead → bus → master`：目的节点是**总线**（缺陷原文
/// "kick 送进 bass bus 的侧链"的形状）。
fn project_with_bus_route() -> YebanProjectV1 {
    let master = id(1);
    let lead = id(2);
    let bus = id(3);
    let mut project = project(&Spec::default());
    project.tracks.insert(
        bus,
        TrackV3 {
            id: bus,
            name: "BassBus".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes = vec![lead, bus, master];
    project.routing_graph.edges.clear();
    project.routing_graph.edges.insert(
        id(41),
        RoutingEdge {
            id: id(41),
            source_node: lead,
            destination_node: bus,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.routing_graph.edges.insert(
        id(42),
        RoutingEdge {
            id: id(42),
            source_node: bus,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
        .validate()
        .expect("`lead → bus → master` 夹具必须合法");
    project
}

/// 加一条**普通音频边**（`TrackToBus`）到同一个目的节点。
fn with_track_to_bus_edge(
    mut project: YebanProjectV1,
    seed: u32,
    source: EntityId,
    destination: EntityId,
) -> YebanProjectV1 {
    project.routing_graph.edges.insert(
        id(seed),
        RoutingEdge {
            id: id(seed),
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.validate().expect("加普通音频边后工程必须合法");
    project
}

/// 渲染一次并返回 `(响应, 产物字节)`。产物在返回前读走，临时目录随后删除。
fn render_bytes(project: &YebanProjectV1, tag: &str) -> (Value, Vec<u8>) {
    let scratch = Scratch::new(&format!("known-{tag}"));
    let (mut dispatcher, auth) = dispatcher_with(project, &scratch.join("p.yeban"));
    let out = scratch.join("out.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(
        result["status"], "success",
        "`{tag}` 必须渲染成功: {result}"
    );
    let bytes = fs::read(&out).expect("读回渲染产物");
    (result, bytes)
}

/// 读 `peak.before`（归一化前浮点母带峰值，线性满量程）。
fn peak_before(result: &Value) -> f32 {
    result["data"]["peak"]["before"]
        .as_f64()
        .map(|value| value as f32)
        .unwrap_or_else(|| panic!("peak.before 必须是数: {result}"))
}

/// 读 `peak.before` 并保留 `f32` 位型（逐位相等判据用）。
fn peak_before_bits(result: &Value) -> u64 {
    u64::from(peak_before(result).to_bits())
}

/// ⭐ `#315`/`#337` 判据 3：**读数必须把三种状态分开**。
///
/// | case | 路由图 | `(求和, 声明, 无键输入)` | 母带（修后） |
/// | :--- | :--- | :--- | :--- |
/// | A 基线 | `TrackToBus L→M` | `(0,0,0)` | 锚 |
/// | B 平行侧链 | ＋`Sidechain L→M` | `(0,1,1)` | **等于 A（逐字节）** |
/// | B2 两条平行侧链 | ＋`Sidechain ×2 L→M` | `(0,2,2)` | **等于 A（逐字节）** |
/// | D 悬挂侧链 | ＋`Sidechain G1→G2`（两端都到不了 master） | `(0,1,1)` | **等于 A（逐字节）** |
///
/// ⚠ 修前 B/B2 是 `(1,1)` / `(2,2)` 且母带 **+6.0206 / +9.5424 dB**；这正是本单改掉
/// 的声音。`(0,1,1)` 与 `(0,0,0)` 的对照让"没有侧链"与"有侧链但一条都没求值"
/// 不可能被读成同一件事 —— 单看求和的 `0` 会以为缺陷凭空消失了。
#[test]
fn sidechain_readings_separate_declared_edges_from_summed_edges() {
    let master = id(1);
    let lead = id(2);

    // A 基线。
    let baseline = render_or_ok(&project(&Spec::default()), "337-baseline");

    // B 侧链平行边（与既有触发器 ⑨ 同形）。
    let parallel = with_sidechain_edge(project(&Spec::default()), 42, lead, master);
    let b = render_or_ok(&parallel, "337-parallel");

    // B2 两条侧链平行边。
    let two = with_sidechain_edge(
        with_sidechain_edge(project(&Spec::default()), 42, lead, master),
        43,
        lead,
        master,
    );
    let b2 = render_or_ok(&two, "337-two");

    // D 悬挂侧链边：两端都是图里的节点，但都到不了 master。
    let mut dangling = project(&Spec::default());
    for (seed, name, kind) in [
        (4, "GhostA", TrackKind::Midi),
        (5, "GhostB", TrackKind::AuxReturn),
    ] {
        dangling.tracks.insert(
            id(seed),
            TrackV3 {
                id: id(seed),
                name: name.to_owned(),
                kind,
                ..TrackV3::default()
            },
        );
        dangling.routing_graph.nodes.push(id(seed));
    }
    let dangling = with_sidechain_edge(dangling, 44, id(4), id(5));
    let d = render_or_ok(&dangling, "337-dangling");

    assert_eq!(sidechain_readings(&baseline), (0, 0, 0), "A: {baseline}");
    assert_eq!(sidechain_readings(&b), (0, 1, 1), "B: {b}");
    assert_eq!(sidechain_readings(&b2), (0, 2, 2), "B2: {b2}");
    // ⭐ D：声明了 1 条、**求和了 0 条**（悬挂边在剪枝阶段就没了），但它仍然
    // "没有键输入路径" ⇒ 第三个读数是 1。
    assert_eq!(sidechain_readings(&d), (0, 1, 1), "D: {d}");

    // ⭐ `unsupported` 的**发射条件一个字节都没动**：D（0 条参与）仍然报。
    for (tag, result) in [("B", &b), ("B2", &b2), ("D", &d)] {
        let keys = result["data"]["unsupported"]
            .as_array()
            .unwrap_or_else(|| panic!("{tag}: unsupported 必须是数组: {result}"));
        assert!(
            keys.iter().any(|key| key == "sidechainRouting"),
            "{tag}: `sidechainRouting` 的判据是'图里有没有这种数据' ⇒ 必须继续报: {result}"
        );
        assert_eq!(
            result["data"]["unsupportedCounts"]["sidechainRouting"], 1,
            "{tag}: `unsupportedCounts` 是'登记次数'（恒 1），⛔ 不随边数变: {result}"
        );
    }
    assert_eq!(
        baseline["data"]["unsupported"],
        json!([]),
        "A 没有侧链边 ⇒ 不许报: {baseline}"
    );

    // ⭐ 母带：侧链边一条都不许进音频 ⇒ B/B2/D 与 A 的整份文件字节、母带摘要、
    // 归一化前峰值全部相同（修前 B/B2 分别是 ×2 / ×3）。
    let sha = |result: &Value| -> String {
        result["data"]["sha256"]
            .as_str()
            .unwrap_or_else(|| panic!("sha256 必须是字符串: {result}"))
            .to_owned()
    };
    let digest = |result: &Value| -> String {
        result["data"]["masterDigest"]
            .as_str()
            .unwrap_or_else(|| panic!("masterDigest 必须是字符串: {result}"))
            .to_owned()
    };
    let baseline_peak = peak_before_bits(&baseline);
    println!(
        "### #337 读数: A={:?} B={:?} B2={:?} D={:?}; \
         sha256 A={} B={} B2={} D={}; peak_before_bits A={:#010x} B={:#010x} \
         B2={:#010x} D={:#010x}",
        sidechain_readings(&baseline),
        sidechain_readings(&b),
        sidechain_readings(&b2),
        sidechain_readings(&d),
        sha(&baseline),
        sha(&b),
        sha(&b2),
        sha(&d),
        baseline_peak,
        peak_before_bits(&b),
        peak_before_bits(&b2),
        peak_before_bits(&d),
    );
    for (tag, result) in [("B", &b), ("B2", &b2), ("D", &d)] {
        assert_eq!(sha(result), sha(&baseline), "{tag}: 侧链边不得改变文件字节");
        assert_eq!(
            digest(result),
            digest(&baseline),
            "{tag}: 侧链边不得改变母带样本摘要"
        );
        assert_eq!(
            peak_before_bits(result),
            baseline_peak,
            "{tag}: 侧链边不得改变归一化前峰值"
        );
    }
}

/// ⭐ `#337` 判据 1（承重）：**给同一工程加一条 `Sidechain` 边，母带逐字节不变**。
///
/// 两个形状：
/// * 目的节点 = master（修前 B case：+6.0206 dB）；
/// * 目的节点 = **非 master 总线**（缺陷原文 "kick 送进 bass bus 的侧链" 的形状；
///   修前该总线会多收一份 `lead`，+6.0206 dB 并一路传到 master）。
///
/// **"effectively the same" 的口径与容差**（单位先命名）：
/// * `sha256`：整个 WAV 文件字节的 SHA-256（64 位十六进制）；
/// * `masterDigest`：抖动/量化**之前**的浮点母带样本的位级 SHA-256；
/// * `peak.before`：归一化前样本峰值 `max |sample|`（线性满量程，1.0 = 0 dBFS）。
///
/// 容差 = **0**：断言两份产物 `Vec<u8>` 完全相等、`masterDigest` 字符串相等、
/// `peak.before` 的 `f32` 位型相等。为什么这个容差藏不住真实贡献：
/// 修前的缺陷是 **+6.0206 dB = 幅度 ×2**，比 24-bit 量化的一个 LSB 大约 2^6 倍；
/// 而且 `masterDigest` 覆盖**每一个 f32 位型**，任何非零贡献都会改变它 ——
/// 这里根本没有"数值容差"可以藏东西，只有按位的相等/不等。
#[test]
fn a_sidechain_edge_adds_nothing_to_the_master() {
    let master = id(1);
    let lead = id(2);

    // (a) 目的节点 = master。
    let plain = project(&Spec::default());
    let sidechained = with_sidechain_edge(plain.clone(), 42, lead, master);
    let (plain_result, plain_bytes) = render_bytes(&plain, "337-inaudible-plain");
    let (sc_result, sc_bytes) = render_bytes(&sidechained, "337-inaudible-sc");
    assert_eq!(
        plain_bytes, sc_bytes,
        "侧链边不得改变母带文件的一个字节（修前这里是 +6.0206 dB）"
    );
    assert_eq!(
        plain_result["data"]["masterDigest"], sc_result["data"]["masterDigest"],
        "侧链边不得改变母带样本摘要"
    );
    assert_eq!(
        peak_before_bits(&plain_result),
        peak_before_bits(&sc_result),
        "侧链边不得改变归一化前峰值"
    );
    assert_eq!(sidechain_readings(&plain_result), (0, 0, 0));
    assert_eq!(sidechain_readings(&sc_result), (0, 1, 1));

    // (b) 目的节点 = 非 master 总线。
    let bus = id(3);
    let bus_plain = project_with_bus_route();
    let bus_sidechained = with_sidechain_edge(bus_plain.clone(), 43, lead, bus);
    let (bus_plain_result, bus_plain_bytes) = render_bytes(&bus_plain, "337-bus-plain");
    let (bus_sc_result, bus_sc_bytes) = render_bytes(&bus_sidechained, "337-bus-sc");
    assert_eq!(
        bus_plain_bytes, bus_sc_bytes,
        "总线目的节点：侧链边不得改变母带文件的一个字节"
    );
    assert_eq!(
        bus_plain_result["data"]["masterDigest"], bus_sc_result["data"]["masterDigest"],
        "总线目的节点：侧链边不得改变母带样本摘要"
    );
    assert_eq!(
        peak_before_bits(&bus_plain_result),
        peak_before_bits(&bus_sc_result),
        "总线目的节点：侧链边不得改变归一化前峰值"
    );
    assert_eq!(sidechain_readings(&bus_plain_result), (0, 0, 0));
    assert_eq!(sidechain_readings(&bus_sc_result), (0, 1, 1));
    println!(
        "### #337 承重: direct sha={} bus sha={} direct peak={:#010x} bus peak={:#010x}",
        plain_result["data"]["sha256"].as_str().unwrap_or("?"),
        bus_plain_result["data"]["sha256"].as_str().unwrap_or("?"),
        peak_before_bits(&plain_result),
        peak_before_bits(&bus_plain_result),
    );
}

/// ⭐ 侧链键输入（v1）判据：**目的已武装时边被求值** ⇒ `without` 归零。
///
/// 形状：`lead → bus → master`（`project_with_bus_route`），总线上挂压缩器
/// （与 `#303` 同形的 `InternalEffect` 压缩参数），再加一条 `lead → bus` 侧链边。
/// 此时键信号 ＝ 总线节目（唯一音源就是 lead）⇒ 键模式增益轨迹与节目模式
/// 逐位相同 ⇒ 母带必须与**无边压缩对照**逐字节相同；同时读数必须是
/// `(0, 1, 0)`（求和 0、声明 1、没有键输入路径 0）—— 这是收据"求值后归零"
/// 的唯一 MCP 级判据（`#337` 的旧夹具目的均无武装，只能覆盖 `without = N` 那一侧）。
#[test]
fn an_armed_destination_evaluates_its_sidechain_edge() {
    let lead = id(2);
    let bus = id(3);
    let compressor = effect(
        90,
        &[
            ("threshold_db", -30.0),
            ("ratio", 4.0),
            ("knee_db", 0.0),
            ("attack_s", 0.002),
            ("release_s", 0.050),
            ("makeup_db", 0.0),
        ],
    );
    let mut control = project_with_bus_route();
    control
        .tracks
        .get_mut(&bus)
        .expect("总线轨必须在夹具里")
        .devices = vec![compressor];
    // 总线夹具的音频边占了 41 / 42，侧链边用 45（⛔ 不许撞边身份）。
    let keyed = with_sidechain_edge(control.clone(), 45, lead, bus);
    let (control_result, control_bytes) = render_bytes(&control, "sidechain-armed-control");
    let (keyed_result, keyed_bytes) = render_bytes(&keyed, "sidechain-armed-keyed");
    assert_eq!(sidechain_readings(&control_result), (0, 0, 0));
    assert_eq!(
        sidechain_readings(&keyed_result),
        (0, 1, 0),
        "目的已武装 ⇒ 边被求值 ⇒ without 必须归零: {}",
        keyed_result
    );
    assert_eq!(
        keyed_bytes, control_bytes,
        "键＝节目时键模式增益轨迹与节目模式逐位相同 ⇒ 母带不得变"
    );
    assert_eq!(
        keyed_result["data"]["masterDigest"], control_result["data"]["masterDigest"],
        "键＝节目时母带样本摘要不得变"
    );
    // ⭐ `unsupported` 的发射条件一个字节都没动：求值了也仍报（判据是"图里有没有
    // 这种数据"，⛔ 不是"求值了没有"）。
    let keys = keyed_result["data"]["unsupported"]
        .as_array()
        .unwrap_or_else(|| panic!("unsupported 必须是数组: {keyed_result}"));
    assert!(
        keys.iter().any(|key| key == "sidechainRouting"),
        "求值了也必须继续报 sidechainRouting: {keyed_result}"
    );
}

/// ⭐ `#337` 判据 2（负对照）：给**同一个目的节点**加一条普通音频边
/// （`TrackToBus`）**必须**改变母带。没有这一条，判据 1 可能是"路由整体不搬音频"的假绿。
///
/// 测量：`peak.before` 是归一化前峰值（线性满量程）；比值 ×2 ⇒ `20·log10(2)` =
/// **+6.0206 dB**。修前侧链边给出的正是同一个数（`#314` 的读数）。
#[test]
fn an_ordinary_edge_to_the_same_destination_changes_the_master() {
    let master = id(1);
    let lead = id(2);
    let plain = project(&Spec::default());
    let doubled = with_track_to_bus_edge(plain.clone(), 43, lead, master);

    let (plain_result, plain_bytes) = render_bytes(&plain, "337-control-plain");
    let (doubled_result, doubled_bytes) = render_bytes(&doubled, "337-control-doubled");
    assert_ne!(
        plain_bytes, doubled_bytes,
        "普通音频边必须真的改变母带（否则本文件的侧链判据是空转）"
    );
    assert_ne!(
        plain_result["data"]["masterDigest"], doubled_result["data"]["masterDigest"],
        "普通音频边必须改变母带样本摘要"
    );
    let plain_peak = f64::from(peak_before(&plain_result));
    let doubled_peak = f64::from(peak_before(&doubled_result));
    let ratio = doubled_peak / plain_peak;
    let db = 20.0 * ratio.log10();
    println!(
        "### #337 负对照: peak_before plain={plain_peak:.9} doubled={doubled_peak:.9} \
         ratio={ratio:.9} ({db:+.6} dB)"
    );
    assert!(
        (ratio - 2.0).abs() < 1e-6,
        "平行的普通边 = 两路求和 ⇒ 峰值比必须 ≈ 2（+6.0206 dB），实测 {ratio:.9}"
    );
}

/// ⭐ `#337` 判据 1 的结构面：**只有侧链边**的工程不再因为那条边而有可闻输出。
///
/// "只有侧链"与"把侧链边拿掉"必须给出**同一种**结局：`RENDER_FAILED`（0 帧）。
/// 修前前者会渲染出一份母带（侧链被当成唯一音频边），后者才是 0 帧失败 ——
/// 这个差异本身就是"侧链建立了可闻通路"的证据。
#[test]
fn a_sidechain_only_project_has_no_audible_route() {
    let master = id(1);
    let lead = id(2);
    let mut only = project(&Spec::default());
    only.routing_graph.edges.remove(&id(40));
    let without_sidechain = only.clone();
    let with_sidechain = with_sidechain_edge(only, 42, lead, master);

    for (tag, project) in [
        ("without", &without_sidechain),
        ("sidechain", &with_sidechain),
    ] {
        let scratch = Scratch::new(&format!("337-only-{tag}"));
        let (mut dispatcher, auth) = dispatcher_with(project, &scratch.join("p.yeban"));
        let out = scratch.join("out.wav");
        let result = call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
        );
        assert_domain_error(&result, "RENDER_FAILED", tag);
        assert!(!out.exists(), "{tag}: 没有可闻通路时不许写出文件: {result}");
    }
}

/// ⭐ `#315`/`#337` 判据 2/3：三个读数必须**声明在 `outputSchema` 里**（否则 agent
/// 读不到它们），且两个状态必须给出不同的读数。
#[test]
fn sidechain_readings_are_declared_in_the_output_schema() {
    let plain = project(&Spec::default());
    let none = render_or_ok(&plain, "337-schema-none");
    let with_sidechain = with_sidechain_edge(plain, 42, id(2), id(1));
    let result = render_or_ok(&with_sidechain, "337-schema-one");
    let schema = yeban_mcp::tools::catalog()["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "yeban_render_master")
        .expect("render_master 必须在 tools/list 里")["outputSchema"]
        .clone();
    let declared = yeban_mcp::output_schema::declared_fields(&schema);
    for field in [
        "sidechainEdgesSummedAsOrdinaryAudio",
        "sidechainEdgesInRoutingGraph",
        "sidechainEdgesDeclaredWithoutKeyInput",
    ] {
        assert!(
            declared.iter().any(|name| name == field),
            "`{field}` 必须被 outputSchema 声明，实测已声明 {declared:?}"
        );
        assert_eq!(
            schema["properties"][field]["type"], "integer",
            "`{field}` 的类型必须是 integer: {schema}"
        );
    }
    // 两个方向：没有侧链 vs 声明了 1 条但没有键输入路径。
    assert_eq!(none["data"]["sidechainEdgesSummedAsOrdinaryAudio"], 0);
    assert_eq!(none["data"]["sidechainEdgesInRoutingGraph"], 0);
    assert_eq!(none["data"]["sidechainEdgesDeclaredWithoutKeyInput"], 0);
    assert_eq!(result["data"]["sidechainEdgesSummedAsOrdinaryAudio"], 0);
    assert_eq!(result["data"]["sidechainEdgesInRoutingGraph"], 1);
    assert_eq!(result["data"]["sidechainEdgesDeclaredWithoutKeyInput"], 1);
    for data in [&none["data"], &result["data"]] {
        // ⚠ `ADR-0020` 之后 `yeban_render_master` 有**两条形状**：缺省 `false` 时响应里
        // 没有 `contributions` / `contributionsBasis` ⇒ 这里只能核 `required` 与已出现
        // 字段的类型（`validate`）。"声明的字段都出现"由 `props_176` 的
        // `contributions: true` 响应与 ADR-0020 的专项判据负责。
        yeban_mcp::output_schema::validate(&schema, data).unwrap_or_else(|violation| {
            panic!("render_master 的真实响应违反自己的 schema: {violation}")
        });
    }
    println!("### #337 outputSchema 已声明: {declared:?}");
}

// ===========================================================================
// 任务单 `#311b`：音高随时间变化（弯音曲线 ＋ 滑音）在**母带**里真的发声
// ===========================================================================

/// 从 24-bit PCM WAV 里读**左声道**（RIFF 块遍历 + `fmt ` 声道数；`data` 3 B/样本）。
///
/// 只为判据服务：⛔ 不是第二份 WAV 解码器（产品路径的读写在 `yeban-render`）。
fn wav_left_channel(path: &Path) -> Vec<f32> {
    let bytes = fs::read(path).expect("读母带");
    assert_eq!(&bytes[0..4], b"RIFF", "RIFF 头");
    assert_eq!(&bytes[8..12], b"WAVE", "WAVE 标记");
    let mut position = 12usize;
    let mut channels = 1usize;
    let mut data: &[u8] = &[];
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let length = u32::from_le_bytes(
            bytes[position + 4..position + 8]
                .try_into()
                .expect("chunk 长度 4 B"),
        ) as usize;
        let body = &bytes[position + 8..position + 8 + length];
        if id == b"fmt " {
            channels = usize::from(u16::from_le_bytes([body[2], body[3]])).max(1);
            let bits = u16::from_le_bytes([body[14], body[15]]);
            assert_eq!(bits, 24, "MCP 母带是 24-bit PCM");
        }
        if id == b"data" {
            data = body;
        }
        position += 8 + length + (length & 1);
    }
    assert!(!data.is_empty(), "必须有 data 块");
    data.chunks_exact(3 * channels)
        .map(|frame| {
            let raw = i32::from_le_bytes([
                frame[0],
                frame[1],
                frame[2],
                if frame[2] & 0x80 == 0 { 0x00 } else { 0xFF },
            ]);
            #[allow(clippy::cast_precision_loss)]
            let value = raw as f32 / 8_388_608.0;
            value
        })
        .collect()
}

/// 单 bin 的加窗（Hann）DFT 幅度。
fn master_magnitude(samples: &[f32], freq_hz: f64, sample_rate: f64) -> f64 {
    let n = samples.len();
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for (index, sample) in samples.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let position = index as f64;
        #[allow(clippy::cast_precision_loss)]
        let hann = 0.5 - 0.5 * (core::f64::consts::TAU * position / n as f64).cos();
        let phase = core::f64::consts::TAU * freq_hz * position / sample_rate;
        re += hann * f64::from(*sample) * phase.cos();
        im += hann * f64::from(*sample) * phase.sin();
    }
    (re * re + im * im).sqrt() / n as f64 * 2.0
}

/// 在 `[lo, hi]` 里按 1 Hz 步长找幅度最大的频率。
fn master_dominant(samples: &[f32], lo: f64, hi: f64) -> f64 {
    let mut best = lo;
    let mut best_magnitude = f64::NEG_INFINITY;
    let mut freq = lo;
    while freq <= hi {
        let magnitude = master_magnitude(samples, freq, 48_000.0);
        if magnitude > best_magnitude {
            best_magnitude = magnitude;
            best = freq;
        }
        freq += 1.0;
    }
    best
}

/// 给夹具里**每一个** MIDI 音符挂同一条弯音曲线（夹具只有一个音）。
fn master_with_bend(mut project: YebanProjectV1, curve: Vec<(u64, i16)>) -> YebanProjectV1 {
    for clip in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut clip.content {
            for note in notes.values_mut() {
                note.pitch_bend_curve = curve.clone();
            }
        }
    }
    project.validate().expect("夹具合法");
    project
}

/// 给夹具里**每一个** MIDI 音符挂同一个滑音（夹具只有一个音）。
fn master_with_slide(
    mut project: YebanProjectV1,
    target_pitch: u8,
    duration_ticks: u64,
) -> YebanProjectV1 {
    for clip in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut clip.content {
            for note in notes.values_mut() {
                note.slide = Some(yeban_model::SlideConfig {
                    duration_ticks,
                    target_pitch,
                    curve: CurveType::Linear,
                });
            }
        }
    }
    project.validate().expect("夹具合法");
    project
}

/// 渲染一份工程并返回 `(响应 JSON, 母带左声道)`。
fn render_master_audio(project: &YebanProjectV1, tag: &str) -> (Value, Vec<f32>) {
    let scratch = Scratch::new(&format!("bend-{tag}"));
    let (mut dispatcher, auth) = dispatcher_with(project, &scratch.join("p.yeban"));
    let out = scratch.join("master.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(
        result["status"], "success",
        "`{tag}` 必须渲染成功: {result}"
    );
    let samples = wav_left_channel(&out);
    (result, samples)
}

/// ⭐ 判据（`#311b`）：**正对照逐字节不变** ＋ 弯音/滑音真的把母带推到 880 Hz。
///
/// 三条腿：
/// 1. **空曲线**（默认夹具，`pitch_bend_curve` 为空、`slide = None`）⇒ 整文件
///    `sha256` 与母带位级摘要**逐位等于改前钉死的常量**
///    （`DEFAULT_MASTER_SHA256` / `DEFAULT_MASTER_DIGEST`）⇒ "一次浮点都不加"；
/// 2. **弯音** `[(0,0),(960,1200)]` ⇒ `sha256` 变、母带末段主频 **≈880 Hz**，
///    且 `unsupported` **不再**登记 `notePitchBend`（真的做到了才退役）；
/// 3. **滑音** `target_pitch = 81`（A5）⇒ `sha256` 变、末段主频 **≈880 Hz**，
///    且 `unsupported` **不再**登记 `noteSlide`。
#[test]
fn the_master_bends_from_440_to_880_and_the_empty_curve_stays_bit_identical() {
    // ① 正对照（硬判据）：默认夹具没有曲线 ⇒ 逐字节等于改前常量。
    let base = project(&Spec::default());
    let (flat, flat_audio) = render_master_audio(&base, "flat");
    assert_eq!(
        flat["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "空曲线 ⇒ 整文件 sha256 必须与改前逐字节相同"
    );
    assert_eq!(
        flat["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "空曲线 ⇒ 母带位级摘要必须与改前逐字节相同"
    );
    assert_eq!(flat_audio.len(), 48_000, "1 s @48 kHz");
    let flat_last = master_dominant(&flat_audio[30_000..47_000], 400.0, 960.0);
    println!("### [MCP-311b] 空曲线末段主频 = {flat_last:.3} Hz（期望 440）");

    // ② 弯音：tick 960 = 0.5 s 处到 +1200 ⇒ 后 0.5 s 保持 880 Hz。
    let bent = master_with_bend(base.clone(), vec![(0, 0), (960, 1_200)]);
    let (bent_json, bent_audio) = render_master_audio(&bent, "bend");
    assert_ne!(
        bent_json["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "写了弯音曲线之后母带字节必须变（⛔ 不许静默忽略）"
    );
    assert_ne!(
        bent_json["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "写了弯音曲线之后母带样本必须变"
    );
    let unsupported = bent_json["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    assert!(
        !unsupported.iter().any(|key| key == "notePitchBend"),
        "弯音已经真的求值 ⇒ ⛔ 不许再登记 notePitchBend: {unsupported:?}"
    );
    let bent_last = master_dominant(&bent_audio[30_000..47_000], 800.0, 960.0);
    let bent_880 = master_magnitude(&bent_audio[30_000..47_000], 880.0, 48_000.0);
    let bent_440 = master_magnitude(&bent_audio[30_000..47_000], 440.0, 48_000.0);
    println!(
        "### [MCP-311b] 弯音末段主频 = {bent_last:.3} Hz（期望 ≈880）；880 幅度 = {bent_880:.9}、440 幅度 = {bent_440:.9}"
    );
    assert!(
        (bent_last - 880.0).abs() <= 2.0,
        "弯音末段主频必须 ≈880 Hz，实测 {bent_last}"
    );
    assert!(bent_880 > 10.0 * bent_440, "末段 880 必须远大于 440");

    // ③ 滑音到 A5（+1200）：末频 ＝ 目标。
    let slid = master_with_slide(base, 81, 960);
    let (slid_json, slid_audio) = render_master_audio(&slid, "slide");
    assert_ne!(
        slid_json["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "写了滑音之后母带字节必须变"
    );
    let unsupported = slid_json["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    assert!(
        !unsupported.iter().any(|key| key == "noteSlide"),
        "滑音已经真的求值 ⇒ ⛔ 不许再登记 noteSlide: {unsupported:?}"
    );
    let slid_last = master_dominant(&slid_audio[30_000..47_000], 800.0, 960.0);
    println!("### [MCP-311b] 滑音末段主频 = {slid_last:.3} Hz（目标 81 ⇒ 880）");
    assert!(
        (slid_last - 880.0).abs() <= 2.0,
        "滑音末频必须精确落在目标音高（880 Hz），实测 {slid_last}"
    );
}

/// ⭐ 判据（`#311c`）：弯音曲线与滑音**经 MCP 工具面**写进去之后，母带真的弯。
///
/// 与 `the_master_bends_from_440_to_880_and_the_empty_curve_stays_bit_identical`
/// 的分工（两条都保留，⛔ 不合并）：
///
/// - `#311b` 的那条直接改**内存里的** `MidiNote`（`master_with_bend`）⇒ 证明
///   **引擎/DSP 会求值**；
/// - 本条走 `yeban_edit_notes`（`delete` 掉夹具音符 + `add` 一个带曲线/滑音的新音符）
///   + `yeban_merge_proposal` ⇒ 证明**工具面写得进去**，且写进去的值真的到得了母带。
///
/// 三条腿：
/// 1. **工具面写入**：`query_project` 读回的 `pitch_bend_curve` 逐点等于请求；
/// 2. **音频**：末段（0.625 s–0.98 s）主频 ≈ **880 Hz**（不是 440），880 幅度远大于 440；
/// 3. **空曲线基线不变**：未改动的默认夹具整文件 `sha256` / `masterDigest` 逐位等于
///    `#311b`/`#268` 钉死的常量 ⇒ `#311c` **没有**在空路径上加任何浮点。
#[test]
fn a_bend_written_through_the_tool_surface_bends_the_master() {
    let scratch = Scratch::new("tool-surface-bend");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));
    let lead = id(2).to_canonical_string();
    let clip = id(10).to_canonical_string();
    let old_note = id(30).to_canonical_string();
    let new_note = id(31).to_canonical_string();

    // ⓪ 判据 5（线上形态）：未知键仍然响亮拒绝，且 `data.supportedNoteFields`
    //    **在真实的 `tools/call` 响应里**就是 10 条 —— `notes.rs` 的单测只证明
    //    `Fault` 载荷，本层证明 `ToolResponse` 的出海口没有把它丢掉。
    let rejected = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [{"kind": "add", "note": {
                "startTick": 0,
                "pitch": 69,
                "durationTicks": 480,
                "slyde": {"durationTicks": 480, "targetPitch": 81},
            }}],
        }),
    );
    assert_eq!(rejected["status"], "error", "未知键必须拒绝: {rejected}");
    assert_eq!(
        rejected["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{rejected}"
    );
    assert_eq!(rejected["error"]["data"]["field"], "slyde");
    assert_eq!(
        rejected["error"]["data"]["supportedNoteFields"]
            .as_array()
            .expect("supportedNoteFields")
            .len(),
        13,
        "线上 `supportedNoteFields` 必须如实是 13 条: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["unsupportedNoteFields"],
        json!([]),
        "模型的表现力字段已全部接上通路 ⇒ 空集: {rejected}"
    );

    let written = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [
                {"kind": "delete", "noteId": old_note},
                {"kind": "add", "note": {
                    "id": new_note,
                    "startTick": 0,
                    "pitch": 69,
                    "durationTicks": 1_920,
                    "pitchBendCurve": [[0, 0], [960, 1_200]],
                }},
            ],
        }),
    );
    assert_eq!(
        written["status"], "success",
        "工具面写入必须成功: {written}"
    );
    let proposal_id = written["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "tool-surface bend"}),
    );
    assert_eq!(merged["status"], "success", "合并必须成功: {merged}");

    // ① 值真的落进文档（不是"解析器看得到、工程里没有"）。
    let view = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    assert_eq!(view["status"], "success", "{view}");
    let notes = &view["data"]["project"]["clip_pool"][&clip]["content"]["Midi"]["notes"];
    let stored = &notes[&new_note];
    assert_eq!(
        stored["pitch_bend_curve"],
        json!([[0, 0], [960, 1_200]]),
        "工具面写的弯音曲线必须逐点进工程: {stored}"
    );
    assert!(
        !notes.as_object().expect("notes").is_empty(),
        "音符表必须非空（否则下面那条恒真）"
    );
    assert!(
        notes
            .as_object()
            .expect("notes")
            .keys()
            .all(|key| key != &old_note),
        "夹具旧音符必须被这批 op 删掉（否则两音叠加会污染频谱）: {notes}"
    );

    // ② 渲染并量末段主频。
    let out = scratch.join("master.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let unsupported = rendered["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    assert!(
        !unsupported.iter().any(|key| key == "notePitchBend"),
        "弯音已经真的求值 ⇒ ⛔ 不许再登记 notePitchBend: {unsupported:?}"
    );
    let audio = wav_left_channel(&out);
    let last = master_dominant(&audio[30_000..47_000], 800.0, 960.0);
    let magnitude_880 = master_magnitude(&audio[30_000..47_000], 880.0, 48_000.0);
    let magnitude_440 = master_magnitude(&audio[30_000..47_000], 440.0, 48_000.0);
    println!(
        "### [MCP-311c] 工具面弯音末段主频 = {last:.3} Hz（期望 ≈880）；880 幅度 = {magnitude_880:.9}、440 幅度 = {magnitude_440:.9}"
    );
    assert!(
        (last - 880.0).abs() <= 2.0,
        "工具面写进去的弯音必须让末段主频 ≈880 Hz，实测 {last}"
    );
    assert!(
        magnitude_880 > 10.0 * magnitude_440,
        "末段 880 必须远大于 440（否则只是漏音，不是真的弯）"
    );
    assert_ne!(
        rendered["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "弯音母带字节必须与空曲线基线不同"
    );

    // ③ 空曲线基线：未改动的默认夹具逐字节仍是钉死的常量。
    let (flat, _) = render_master_audio(&project(&Spec::default()), "flat-control");
    assert_eq!(
        flat["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "空曲线整文件 sha256 必须逐位不变（#311c 不得在空路径加浮点）"
    );
    assert_eq!(
        flat["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "空曲线母带位级摘要必须逐位不变"
    );

    // ④ 滑音也经工具面走一遍（同一批断言的另一半：`slide` 真的进工程、真的发声）。
    let slide_scratch = Scratch::new("tool-surface-slide");
    let (mut slide_dispatcher, slide_auth) = dispatcher_with(
        &project(&Spec::default()),
        &slide_scratch.join("demo.yeban"),
    );
    let slide_written = call_tool(
        &mut slide_dispatcher,
        &slide_auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [
                {"kind": "delete", "noteId": id(30).to_canonical_string()},
                {"kind": "add", "note": {
                    "id": id(32).to_canonical_string(),
                    "startTick": 0,
                    "pitch": 69,
                    "durationTicks": 1_920,
                    "slide": {"durationTicks": 960, "targetPitch": 81, "curve": "Linear"},
                }},
            ],
        }),
    );
    assert_eq!(
        slide_written["status"], "success",
        "工具面写滑音必须成功: {slide_written}"
    );
    let slide_proposal = slide_written["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let slide_merged = call_tool(
        &mut slide_dispatcher,
        &slide_auth,
        "yeban_merge_proposal",
        json!({"proposalId": slide_proposal, "commitMessage": "tool-surface slide"}),
    );
    assert_eq!(slide_merged["status"], "success", "{slide_merged}");
    let slide_out = slide_scratch.join("master.wav");
    let slide_rendered = call(
        &mut slide_dispatcher,
        &slide_auth,
        json!({"format": "wav", "sampleRate": 48000, "path": slide_out.display().to_string()}),
    );
    assert_eq!(slide_rendered["status"], "success", "{slide_rendered}");
    let slide_unsupported = slide_rendered["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    assert!(
        !slide_unsupported.iter().any(|key| key == "noteSlide"),
        "滑音已经真的求值 ⇒ ⛔ 不许再登记 noteSlide: {slide_unsupported:?}"
    );
    let slide_audio = wav_left_channel(&slide_out);
    let slide_last = master_dominant(&slide_audio[30_000..47_000], 800.0, 960.0);
    println!("### [MCP-311c] 工具面滑音末段主频 = {slide_last:.3} Hz（目标 81 ⇒ 880）");
    assert!(
        (slide_last - 880.0).abs() <= 2.0,
        "工具面写进去的滑音必须让末频落在 880 Hz，实测 {slide_last}"
    );
}

/// ⭐ 判据（`#334`）：`setNotePitchShape` **原地**改已有音符的音高形状 —— 身份不变，
/// 弯音与滑音各走一遍母带，清空后逐字节回到基线。
///
/// 与 `#311c` 那条 `a_bend_written_through_the_tool_surface_bends_the_master` 的
/// 分工（两条都保留，⛔ 不合并）：
///
/// - `#311c` 走的是 `delete` + `add` ⇒ 证明**建**得出带曲线的音符；
/// - 本条走的是 `setNotePitchShape` ⇒ 证明**改**得动**同一个**音符：音符身份
///   （`id(30)`）全程不变（这正是本变体存在的理由 —— 删 + 加会换 `EntityId`，
///   而 `MidiNote::triggers` 的确定性哈希只用 `id`）。
///
/// 七条腿：
/// 1. **线上契约**：载荷**只带新值**；把 `oldPitchBendCurve` / `oldSlide` 写进来是
///    **未知键** ⇒ `INVALID_PARAMETER_RANGE` / `unknownSetNotePitchShapeField`，
///    `unsupportedFields` 点名字段、`supportedFields` 恰好是四个键；
/// 2. **基线**：默认夹具（无弯音）的整文件 `sha256` / `masterDigest` 逐位等于
///    `#214`/`#255`/`#268` 钉死的常量，末段主频 440 Hz；
/// 3. **原地写弯音**：一次 `setNotePitchShape` + merge ⇒ 同一 `noteId` 仍在、弯音逐点
///    落库、滑音仍为空；
/// 4. **弯音音频**：末段主频 ≈ **880 Hz**（高一个八度），880 幅度远大于 440；
/// 5. **清空弯音**：`newPitchBendCurve: []` + merge ⇒ 弯音键不再落盘，再次渲染的
///    `sha256` / `masterDigest` 逐位回到基线；
/// 6. **滑音音频**（补上旧报告的最弱点）：`newPitchBendCurve: []` ＋
///    `newSlide: {durationTicks: 960, targetPitch: 81}` ⇒ 同一个音符的末段主频
///    ≈ **880 Hz**（滑音真的被求值，不只是在文档里）；
/// 7. **清空滑音**：`newSlide: null` ⇒ 母带再次逐字节回到基线。
#[test]
fn a_pitch_shape_written_in_place_by_the_tool_surface_bends_the_master() {
    let scratch = Scratch::new("tool-surface-pitch-shape");
    let lead = id(2).to_canonical_string();
    let clip = id(10).to_canonical_string();
    let note = id(30).to_canonical_string();
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("demo.yeban"));

    // ① 线上契约：旧值不在载荷里；写进来必须被**未知键**拒绝。
    for old_key in ["oldPitchBendCurve", "oldSlide"] {
        let mut op = serde_json::json!({
            "kind": "setNotePitchShape",
            "noteId": note,
            "newPitchBendCurve": [],
            "newSlide": null,
        });
        op.as_object_mut()
            .expect("对象")
            .insert(old_key.to_owned(), Value::Null);
        let rejected = call_tool(
            &mut dispatcher,
            &auth,
            "yeban_edit_notes",
            json!({"trackId": lead, "clipId": clip, "ops": [op]}),
        );
        assert_eq!(rejected["status"], "error", "旧值必须被拒: {rejected}");
        assert_eq!(
            rejected["error"]["code"], "INVALID_PARAMETER_RANGE",
            "旧值是未知键（⛔ 不是 CONFLICT 的陈旧载荷）: {rejected}"
        );
        assert_eq!(
            rejected["error"]["data"]["reason"], "unknownSetNotePitchShapeField",
            "{rejected}"
        );
        assert_eq!(
            rejected["error"]["data"]["unsupportedFields"],
            json!([old_key]),
            "未支持键必须点名字段: {rejected}"
        );
        assert_eq!(
            rejected["error"]["data"]["supportedFields"]
                .as_array()
                .expect("supportedFields")
                .len(),
            4,
            "支持集合恰好是 kind/noteId/两个 new*: {rejected}"
        );
    }

    // ② 基线：默认夹具没有弯音/滑音 ⇒ 逐字节等于钉死的常量、末段 440 Hz。
    let base_out = scratch.join("base.wav");
    let base = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": base_out.display().to_string()}),
    );
    assert_eq!(base["status"], "success", "{base}");
    assert_eq!(
        base["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "无形状的基线整文件 sha256 必须逐位等于钉死的常量"
    );
    assert_eq!(
        base["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "无形状的基线母带位级摘要必须逐位等于钉死的常量"
    );
    let base_audio = wav_left_channel(&base_out);
    let base_last = master_dominant(&base_audio[30_000..47_000], 400.0, 960.0);
    println!("### [MCP-334] 基线末段主频 = {base_last:.3} Hz（期望 440）");
    assert!(
        (base_last - 440.0).abs() <= 2.0,
        "无弯音的基线末段主频必须 ≈440 Hz，实测 {base_last}"
    );

    // ③ 原地写弯音：**不** delete + add，同一 `noteId` 保持。
    let written = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [{
                "kind": "setNotePitchShape",
                "noteId": note,
                "newPitchBendCurve": [[0, 0], [960, 1_200]],
                "newSlide": null,
            }],
        }),
    );
    assert_eq!(
        written["status"], "success",
        "原地写音高形状必须成功: {written}"
    );
    let proposal_id = written["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "tool-surface pitch shape"}),
    );
    assert_eq!(merged["status"], "success", "合并必须成功: {merged}");

    let view = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    assert_eq!(view["status"], "success", "{view}");
    let notes = &view["data"]["project"]["clip_pool"][&clip]["content"]["Midi"]["notes"];
    let stored = &notes[&note];
    assert_eq!(
        stored["pitch_bend_curve"],
        json!([[0, 0], [960, 1_200]]),
        "弯音必须逐点落进**同一个**音符: {stored}"
    );
    assert!(
        stored.get("slide").is_none(),
        "`newSlide: null` ⇒ 滑音仍为空（不落盘）: {stored}"
    );
    assert_eq!(
        notes.as_object().expect("notes").len(),
        1,
        "夹具里必须**仍只有一个**音符（⛔ 删 + 加会换身份）: {notes}"
    );

    // ④ 弯音音频：末段主频高一个八度。
    let bent_out = scratch.join("bent.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": bent_out.display().to_string()}),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    assert_ne!(
        rendered["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "原地写弯音之后母带字节必须变（⛔ 不许静默忽略）"
    );
    assert_ne!(
        rendered["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "原地写弯音之后母带样本必须变"
    );
    let audio = wav_left_channel(&bent_out);
    let last = master_dominant(&audio[30_000..47_000], 800.0, 960.0);
    let magnitude_880 = master_magnitude(&audio[30_000..47_000], 880.0, 48_000.0);
    let magnitude_440 = master_magnitude(&audio[30_000..47_000], 440.0, 48_000.0);
    println!(
        "### [MCP-334] 原地弯音末段主频 = {last:.3} Hz（期望 ≈880）；880 幅度 = {magnitude_880:.9}、440 幅度 = {magnitude_440:.9}"
    );
    assert!(
        (last - 880.0).abs() <= 2.0,
        "原地写的 +1200 cents 必须让末段主频 ≈880 Hz（高一个八度），实测 {last}"
    );
    assert!(
        magnitude_880 > 10.0 * magnitude_440,
        "末段 880 必须远大于 440（否则只是漏音，不是真的弯）"
    );

    // ⑤ 清空弯音 ⇒ 母带逐字节回到基线。
    let cleared = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [{
                "kind": "setNotePitchShape",
                "noteId": note,
                "newPitchBendCurve": [],
                "newSlide": null,
            }],
        }),
    );
    assert_eq!(cleared["status"], "success", "清空必须成功: {cleared}");
    let clear_id = cleared["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let clear_merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": clear_id, "commitMessage": "clear pitch shape"}),
    );
    assert_eq!(clear_merged["status"], "success", "{clear_merged}");
    let after_clear = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    let cleared_note =
        &after_clear["data"]["project"]["clip_pool"][&clip]["content"]["Midi"]["notes"][&note];
    assert!(
        cleared_note.get("pitch_bend_curve").is_none(),
        "清空后弯音键不得落盘: {cleared_note}"
    );
    let restored_out = scratch.join("restored.wav");
    let restored = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": restored_out.display().to_string()}),
    );
    assert_eq!(restored["status"], "success", "{restored}");
    assert_eq!(
        restored["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "清空弯音后整文件 sha256 必须逐位回到基线（⛔ 留残渣）"
    );
    assert_eq!(
        restored["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "清空弯音后母带位级摘要必须逐位回到基线"
    );

    // ⑥ 滑音音频：同一条 op 通道，弯音留空、滑音滑到 A5（目标 81 ⇒ 880 Hz）。
    let slid = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [{
                "kind": "setNotePitchShape",
                "noteId": note,
                "newPitchBendCurve": [],
                "newSlide": {"durationTicks": 960, "targetPitch": 81, "curve": "Linear"},
            }],
        }),
    );
    assert_eq!(slid["status"], "success", "原地写滑音必须成功: {slid}");
    let slid_id = slid["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let slid_merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": slid_id, "commitMessage": "tool-surface slide in place"}),
    );
    assert_eq!(slid_merged["status"], "success", "{slid_merged}");
    let slid_view = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    let slid_note =
        &slid_view["data"]["project"]["clip_pool"][&clip]["content"]["Midi"]["notes"][&note];
    assert_eq!(
        slid_note["slide"]["target_pitch"], 81,
        "滑音必须逐字段落进**同一个**音符: {slid_note}"
    );
    assert_eq!(slid_note["slide"]["duration_ticks"], 960);
    let slid_out = scratch.join("slid.wav");
    let slid_rendered = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": slid_out.display().to_string()}),
    );
    assert_eq!(slid_rendered["status"], "success", "{slid_rendered}");
    let slid_audio = wav_left_channel(&slid_out);
    let slid_last = master_dominant(&slid_audio[30_000..47_000], 800.0, 960.0);
    println!("### [MCP-334] 原地滑音末段主频 = {slid_last:.3} Hz（目标 81 ⇒ 880）");
    assert!(
        (slid_last - 880.0).abs() <= 2.0,
        "原地写的滑音必须让末段主频 ≈880 Hz，实测 {slid_last}"
    );

    // ⑦ 清空滑音 ⇒ 母带再次逐字节回到基线。
    let slid_cleared = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": clip,
            "ops": [{
                "kind": "setNotePitchShape",
                "noteId": note,
                "newPitchBendCurve": [],
                "newSlide": null,
            }],
        }),
    );
    assert_eq!(slid_cleared["status"], "success", "{slid_cleared}");
    let slid_clear_id = slid_cleared["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let slid_clear_merged = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": slid_clear_id, "commitMessage": "clear slide"}),
    );
    assert_eq!(
        slid_clear_merged["status"], "success",
        "{slid_clear_merged}"
    );
    let final_out = scratch.join("final.wav");
    let final_render = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": final_out.display().to_string()}),
    );
    assert_eq!(final_render["status"], "success", "{final_render}");
    assert_eq!(
        final_render["data"]["sha256"], DEFAULT_MASTER_SHA256,
        "清空滑音后整文件 sha256 必须逐位回到基线"
    );
    assert_eq!(
        final_render["data"]["masterDigest"], DEFAULT_MASTER_DIGEST,
        "清空滑音后母带位级摘要必须逐位回到基线"
    );
}

/// 判据（[ARCH-DET-001] / [MCP-TOOL-008]）：工程拍号变更（4/4 -> 3/4 与 6/8）时，
/// 离线母带渲染样本摘要 `masterDigest` 逐位完全相同。
/// 拍号只影响小节划分与度量网格，音符在绝对 tick 上的音频合成保持完全声学确定性。
#[test]
fn time_signature_change_leaves_master_audio_bit_identical() {
    let scratch = Scratch::new("time-sig-master-parity");
    let (mut base_disp, base_auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("base.yeban"));
    let base_path = scratch.join("base.wav");
    let base_res = call(
        &mut base_disp,
        &base_auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": base_path.display().to_string(),
        }),
    );
    assert_eq!(base_res["status"], "success", "{base_res}");

    // 变体 1：拍号变更为 3/4
    let mut p_3_4 = project(&Spec::default());
    p_3_4.time_signature = yeban_model::project::TimeSignature {
        numerator: 3,
        denominator: 4,
    };
    let (mut disp_3_4, auth_3_4) = dispatcher_with(&p_3_4, &scratch.join("proj_3_4.yeban"));
    let path_3_4 = scratch.join("proj_3_4.wav");
    let res_3_4 = call(
        &mut disp_3_4,
        &auth_3_4,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path_3_4.display().to_string(),
        }),
    );
    assert_eq!(res_3_4["status"], "success", "{res_3_4}");

    // 变体 2：拍号变更为 6/8
    let mut p_6_8 = project(&Spec::default());
    p_6_8.time_signature = yeban_model::project::TimeSignature {
        numerator: 6,
        denominator: 8,
    };
    let (mut disp_6_8, auth_6_8) = dispatcher_with(&p_6_8, &scratch.join("proj_6_8.yeban"));
    let path_6_8 = scratch.join("proj_6_8.wav");
    let res_6_8 = call(
        &mut disp_6_8,
        &auth_6_8,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": path_6_8.display().to_string(),
        }),
    );
    assert_eq!(res_6_8["status"], "success", "{res_6_8}");

    assert_eq!(
        base_res["data"]["masterDigest"], res_3_4["data"]["masterDigest"],
        "4/4 与 3/4 工程离线母带样本摘要必须逐位相同"
    );
    assert_eq!(
        base_res["data"]["masterDigest"], res_6_8["data"]["masterDigest"],
        "4/4 与 6/8 工程离线母带样本摘要必须逐位相同"
    );
    assert_eq!(
        base_res["data"]["frames"], res_3_4["data"]["frames"],
        "4/4 与 3/4 帧数必须相同"
    );
    assert_eq!(
        base_res["data"]["frames"], res_6_8["data"]["frames"],
        "4/4 与 6/8 帧数必须相同"
    );
}

// ---------------------------------------------------------------------------
// 判据 15（⭐ `ADR-0020`，消除 creation_acceptance 的 WALL ⑦）：逐轨贡献读数
// ---------------------------------------------------------------------------

/// 工具内读数必须等于**独立**的"真静音一次 + 本地逐样本比"，且开关不改写盘字节。
///
/// 可被什么注入破坏：
/// - 把 `data.contributions` 写成估读/常数 ⇒ 与独立测量不等；
/// - 让 `contributions` 参与母带构建（例如先把某轨静音）⇒ `sha256` / `masterDigest` 变；
/// - 只报最响的一条或跳过无贡献的轨 ⇒ 行数不符；
/// - 在归一化后的母带上比 ⇒ 差值被归一化增益缩放。
#[test]
fn contributions_match_an_independent_mute_render() {
    let scratch = Scratch::new("contrib");
    let fixture = two_track_clip_project(0.0, -6.0);
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("contrib.yeban"));

    // ① 缺省路径：响应里**没有** `contributions`（与加这个开关之前同形）。
    let plain_path = scratch.join("plain.wav");
    let plain = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": plain_path.display().to_string(),
        }),
    );
    assert_eq!(plain["status"], "success", "{plain}");
    assert!(
        plain["data"].get("contributions").is_none(),
        "缺省不许出现 contributions 键: {}",
        plain["data"]
    );
    assert!(
        plain["data"].get("contributionsBasis").is_none(),
        "缺省不许出现 contributionsBasis 键: {}",
        plain["data"]
    );
    let plain_sha = plain["data"]["sha256"].as_str().expect("sha256").to_owned();
    let plain_digest = plain["data"]["masterDigest"]
        .as_str()
        .expect("masterDigest")
        .to_owned();
    let reference = verify_file_shape(&plain, &plain_path);

    // ② 同一个工程 + `contributions: true`。写盘字节必须一位不变。
    let with_path = scratch.join("with-contrib.wav");
    let with = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": with_path.display().to_string(),
            "contributions": true,
        }),
    );
    assert_eq!(with["status"], "success", "{with}");
    let data = &with["data"];
    assert_eq!(
        data["sha256"],
        plain_sha.as_str(),
        "逐轨贡献不许改文件字节: {data}"
    );
    assert_eq!(
        data["masterDigest"],
        plain_digest.as_str(),
        "逐轨贡献不许改母带位级摘要: {data}"
    );
    assert_eq!(
        file_sha256(&with_path),
        plain_sha,
        "磁盘上的母带必须与不加开关时逐字节相同"
    );
    let basis = &data["contributionsBasis"];
    assert_eq!(basis["normalize"], false, "基线必须不归一化: {basis}");
    assert_eq!(basis["frames"], data["frames"], "{basis}");
    assert_eq!(
        basis["renders"], 3,
        "1 次基线 + 2 条未静音轨 = 3 次额外渲染: {basis}"
    );

    // ③ 每条非 master 轨一行，数值 == 独立测量的逐样本差。
    let rows = data["contributions"]
        .as_array()
        .unwrap_or_else(|| panic!("contributions 必须是数组: {data}"));
    assert_eq!(rows.len(), 2, "Lead + Pad 各一行（Master 不参与）: {data}");
    for (seed, name) in [(2u32, "Lead"), (3u32, "Pad")] {
        let track_id = id(seed);
        let row = rows
            .iter()
            .find(|row| row["trackId"] == json!(track_id.to_canonical_string()))
            .unwrap_or_else(|| panic!("{name} 必须有一行: {data}"));
        assert_eq!(row["name"], name, "{row}");
        assert_eq!(row["alreadyMuted"], false, "{row}");

        // 独立路径：换一份工程把这条轨**真的**静音，再走同一条工具链渲染。
        let mut muted_project = fixture.clone();
        muted_project
            .tracks
            .get_mut(&track_id)
            .expect("轨存在")
            .mute = true;
        let muted_project_path = scratch.join(&format!("muted-{name}.yeban"));
        let (mut muted_dispatcher, muted_auth) =
            dispatcher_with(&muted_project, &muted_project_path);
        let muted_path = scratch.join(&format!("muted-{name}.wav"));
        let muted = call(
            &mut muted_dispatcher,
            &muted_auth,
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "path": muted_path.display().to_string(),
            }),
        );
        assert_eq!(muted["status"], "success", "{muted}");
        let muted_samples = verify_file_shape(&muted, &muted_path);
        let (independent_rms, independent_peak) = sample_delta_dbfs(&reference, &muted_samples);
        let reported_rms = row["deltaRmsDbfs"]
            .as_f64()
            .unwrap_or_else(|| panic!("{name} 必须有 deltaRmsDbfs: {row}"));
        let reported_peak = row["deltaPeakDbfs"]
            .as_f64()
            .unwrap_or_else(|| panic!("{name} 必须有 deltaPeakDbfs: {row}"));
        println!(
            "### ADR-0020 {name}: reported rms={reported_rms:.6} peak={reported_peak:.6} \
             independent rms={independent_rms:?} peak={independent_peak:?}"
        );
        let expected_rms = independent_rms.expect("静音一条可闻轨必须改变母带");
        let expected_peak = independent_peak.expect("静音一条可闻轨必须改变母带");
        assert!(
            (reported_rms - expected_rms).abs() < 1.0e-9,
            "{name} 的 deltaRmsDbfs 必须与独立测量一致: {reported_rms} vs {expected_rms}"
        );
        assert!(
            (reported_peak - expected_peak).abs() < 1.0e-9,
            "{name} 的 deltaPeakDbfs 必须与独立测量一致: {reported_peak} vs {expected_peak}"
        );
        assert!(
            reported_rms > -40.0,
            "{name} 必须在母带里真的留下能量, 实测 {reported_rms} dBFS"
        );
    }
}

/// 判据 15b（第四片第三批·缺省钉）：`contributions` 缺席 ≡ 显式 `false` ——
/// 两次渲染的 `data`（除回显的 `path` 外）逐字段相同、磁盘字节逐位相同，且两次都
/// **不出现** `contributions` / `contributionsBasis` 键。上一条只比了"缺席 vs true"
/// （开关不改母带），没有把"缺省 == 关"这一半钉住。
#[test]
fn absent_contributions_is_byte_identical_to_explicit_false() {
    let scratch = Scratch::new("contrib-default");
    let fixture = two_track_clip_project(0.0, -6.0);
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("contrib-default.yeban"));

    let absent_path = scratch.join("absent.wav");
    let absent = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": absent_path.display().to_string(),
        }),
    );
    assert_eq!(absent["status"], "success", "{absent}");
    assert!(
        absent["data"].get("contributions").is_none(),
        "缺省不许出现 contributions 键: {}",
        absent["data"]
    );
    assert!(
        absent["data"].get("contributionsBasis").is_none(),
        "缺省不许出现 contributionsBasis 键: {}",
        absent["data"]
    );
    verify_file_shape(&absent, &absent_path);

    let false_path = scratch.join("explicit-false.wav");
    let explicit = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": false_path.display().to_string(),
            "contributions": false,
        }),
    );
    assert_eq!(explicit["status"], "success", "{explicit}");
    assert!(
        explicit["data"].get("contributions").is_none(),
        "显式 false 同样不许出现 contributions 键: {}",
        explicit["data"]
    );
    assert!(
        explicit["data"].get("contributionsBasis").is_none(),
        "显式 false 同样不许出现 contributionsBasis 键: {}",
        explicit["data"]
    );

    // 抹掉两处**按设计就会不同**的字段（⛔ 抹别处）：
    // - `path` / `request.path`：两次写到不同文件 ⇒ 回显必然不同；
    // - `renderedAtUnixMs`：墙钟只进这个读数（见 `render.rs` 的 `build` 注释），
    //   两次调用的毫秒可能不同。母带字节与其余读数由后面的比较和 sha 钉住。
    let mut absent_data = absent["data"].clone();
    let mut explicit_data = explicit["data"].clone();
    for data in [&mut absent_data, &mut explicit_data] {
        let object = data.as_object_mut().expect("`data` 必须是对象");
        assert!(
            object.remove("path").is_some(),
            "响应本该回显 `path`: {data}"
        );
        assert!(
            object.remove("renderedAtUnixMs").is_some(),
            "响应本该报 `renderedAtUnixMs`: {data}"
        );
        let request = object
            .get_mut("request")
            .and_then(Value::as_object_mut)
            .expect("`data.request` 必须是对象");
        assert!(
            request.remove("path").is_some(),
            "`data.request` 本该回显 `path`: {data}"
        );
    }
    assert_eq!(
        absent_data, explicit_data,
        "`contributions` 缺席必须与显式 `false` 的响应逐字段相同"
    );
    assert_eq!(
        file_sha256(&absent_path),
        file_sha256(&false_path),
        "缺省与显式 false 落盘的母带必须逐位相同"
    );
}

/// 渲染前已经静音的轨：`alreadyMuted: true` + 两个差值 `null`，且**不**为它渲染。
///
/// 顺带钉住"归一化请求仍用**未归一化**基线"：`normalize: true` 时母带被放大，
/// 但 `contributionsBasis.normalize` 仍是 `false`（否则差值会被归一化增益缩放）。
#[test]
fn a_pre_muted_track_reports_null_contributions() {
    let scratch = Scratch::new("contrib-pre-muted");
    let mut fixture = two_track_clip_project(0.0, -6.0);
    fixture.tracks.get_mut(&id(3)).expect("Pad").mute = true;
    let (mut dispatcher, auth) = dispatcher_with(&fixture, &scratch.join("pre-muted.yeban"));
    let path = scratch.join("pre-muted.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "normalize": true,
            "path": path.display().to_string(),
            "contributions": true,
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    assert_eq!(
        data["normalize"]["applied"], true,
        "本判据要覆盖归一化路径: {data}"
    );
    let basis = &data["contributionsBasis"];
    assert_eq!(
        basis["normalize"], false,
        "贡献基线必须始终不归一化: {basis}"
    );
    assert_eq!(
        basis["renders"], 2,
        "1 次基线 + 1 条未静音轨（已静音的 Pad 不渲染）= 2: {basis}"
    );
    let rows = data["contributions"].as_array().expect("contributions");
    let pad = rows
        .iter()
        .find(|row| row["trackId"] == json!(id(3).to_canonical_string()))
        .unwrap_or_else(|| panic!("Pad 必须有一行: {data}"));
    assert_eq!(pad["alreadyMuted"], true, "{pad}");
    assert_eq!(pad["deltaRmsDbfs"], Value::Null, "{pad}");
    assert_eq!(pad["deltaPeakDbfs"], Value::Null, "{pad}");
    let lead = rows
        .iter()
        .find(|row| row["trackId"] == json!(id(2).to_canonical_string()))
        .unwrap_or_else(|| panic!("Lead 必须有一行: {data}"));
    assert_eq!(lead["alreadyMuted"], false, "{lead}");
    assert!(
        lead["deltaRmsDbfs"].as_f64().is_some_and(|rms| rms > -40.0),
        "Lead 必须仍被量出贡献: {lead}"
    );
}

/// ⭐ 判据（`#339` / `ADR-0021`）：`tempo_map` 真的改变**母带长度与起点**。
///
/// 夹具改成"摆放 1920..5760、音符在摆放起点"，再写一个 `{960: 240 BPM}` 的点：
/// `[0, 960)` @120 = 24 000 帧、`[960, 5760)` @240 = 60 000 帧 ⇒ 总长 **84 000** 帧
/// （恒定 120 BPM 会是 144 000）。声音必须从第 36 000 帧起。
#[test]
fn a_tempo_point_changes_the_master_length_and_onset() {
    let mut mapped = project(&Spec {
        end_tick: 3_840,
        ..Spec::default()
    });
    let lead = id(2);
    let placement = id(20);
    mapped
        .tracks
        .get_mut(&lead)
        .expect("Lead 轨")
        .clips
        .get_mut(&placement)
        .expect("摆放")
        .start_tick = 1_920;
    mapped.tempo_map.insert(960, 240.0);

    let (rendered, audio) = render_master_audio(&mapped, "tempo-map");
    assert_eq!(
        rendered["data"]["frames"], 84_000,
        "分段常速：24 000 + 60 000 帧: {rendered}"
    );
    assert_eq!(audio.len(), 84_000, "WAV 左声道逐帧长度必须一致");
    // 写盘的 24-bit 负载带 TPDF 抖动 ⇒ 数字静音区是 ±1 LSB，不是逐位 0。
    let before_peak = audio[..36_000]
        .iter()
        .fold(0.0f32, |peak, &sample| peak.max(sample.abs()));
    let after_peak = audio[36_000..]
        .iter()
        .fold(0.0f32, |peak, &sample| peak.max(sample.abs()));
    assert!(
        before_peak < 1e-4,
        "变速后的音符起点是 36 000 帧 —— 之前只许有抖动底噪，实测峰值 {before_peak}"
    );
    assert!(
        after_peak > 0.01,
        "36 000 帧之后必须出声（恒定 BPM 的 48 000 起点会在这里漏音），实测峰值 {after_peak}"
    );

    // 正对照：同一份工程**不写**速度点 ⇒ 仍是每 tick 25 帧的 144 000 帧。
    let mut constant = project(&Spec {
        end_tick: 3_840,
        ..Spec::default()
    });
    constant
        .tracks
        .get_mut(&lead)
        .expect("Lead 轨")
        .clips
        .get_mut(&placement)
        .expect("摆放")
        .start_tick = 1_920;
    let (flat, _) = render_master_audio(&constant, "tempo-map-flat");
    assert_eq!(
        flat["data"]["frames"], 144_000,
        "空 tempo_map 必须保持恒定 BPM 的旧长度: {flat}"
    );
}

/// ⭐ **G1 回归（实测缺陷，2026-10-27）**：工程源数超过实时槽位上限（16）时，
/// **每一条**源都必须在母带里出声。
///
/// 缺陷：离线渲染的每个源独享一台 `SynthEngine` 却全量武装快照 ⇒ 第 17 条起
/// 拿不到槽位、整轨数字静音，而回执只说 `success`（`sources[].peak = 0.0`）。
/// 判据：24 条源逐条 `peak > 0`，且 `warnings[]` 里没有 `silentSources`。
#[test]
fn every_source_in_a_twenty_four_track_project_sounds() {
    const TRACKS: usize = 24;
    let scratch = Scratch::new("multi-source");
    let (mut dispatcher, auth) = dispatcher_with(
        &many_track_clip_project(TRACKS),
        &scratch.join("many.yeban"),
    );
    let out = scratch.join("many.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    let sources = data["sources"].as_array().expect("sources 必须是数组");
    assert_eq!(
        sources.len(),
        TRACKS + 1,
        "回执必须逐条列出全部源（夹具自带 Lead + {TRACKS} 条；⛔ 不静默少报）: {data}"
    );
    let silent: Vec<Value> = sources
        .iter()
        .filter(|source| source["peak"].as_f64().unwrap_or(0.0) <= 0.0)
        .cloned()
        .collect();
    assert!(
        silent.is_empty(),
        "{TRACKS} 条源必须全部出声（第 17 条起曾经数字静音）: {silent:?}"
    );
    let codes: Vec<&str> = data["warnings"]
        .as_array()
        .expect("warnings 必须是数组")
        .iter()
        .filter_map(|warning| warning["code"].as_str())
        .collect();
    assert!(
        !codes.contains(&"silentSources"),
        "全部出声时不得报 silentSources（warnings = {codes:?}）"
    );
}

/// ⭐ **G1 预警**：可闻、也排了内容，却在本渲染窗口里一个非零样本都没出的源，
/// 必须被 `warnings[]` 里的 `silentSources` **点名** —— "渲染成功"不能掩盖静音。
///
/// 夹具：`Lead` 的音符在 tick 0（会出声），`Pad` 的摆放与音符都在 tick 480
/// （@120 BPM = 0.25 s）；只渲染前 0.1 s ⇒ `Pad` 在此窗口内必然静音。
///
/// 另一条腿：把 `Pad` `mute` 掉 ⇒ `audible = false`，这**不是**缺陷，
/// 预警必须消失（否则每次静音一条轨都会被打扰）。
#[test]
fn a_source_that_renders_silence_in_the_window_is_named_in_a_warning() {
    let scratch = Scratch::new("silent-source-warning");
    let mut project = two_track_clip_project(0.0, 0.0);
    let pad = id(3);
    let placement = id(21);
    let clip = id(11);
    let note = id(31);
    project
        .tracks
        .get_mut(&pad)
        .expect("Pad 轨")
        .clips
        .get_mut(&placement)
        .expect("Pad 摆放")
        .start_tick = 480;
    let ClipContent::Midi { notes } =
        &mut project.clip_pool.get_mut(&clip).expect("Pad 片段").content
    else {
        panic!("Pad 片段必须是 MIDI");
    };
    let moved = notes.remove(&note).expect("Pad 音符");
    notes.insert(
        note,
        MidiNote {
            start_tick: 480,
            ..moved
        },
    );
    project.validate().expect("晚起的 Pad 夹具必须合法");

    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("late-pad.yeban"));
    let out = scratch.join("late-pad.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            // 0.1 s：Lead（tick 0）出声，Pad（tick 480 = 0.25 s）还没起音。
            "frames": 4_800,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    let warnings = data["warnings"].as_array().expect("warnings 必须是数组");
    let silent: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "silentSources")
        .collect();
    assert_eq!(
        silent.len(),
        1,
        "恰好一条 silentSources（warnings = {warnings:?}）"
    );
    assert_eq!(silent[0]["count"], 1, "{silent:?}");
    assert_eq!(silent[0]["blocking"], false, "预警不得阻断渲染: {silent:?}");
    let named = silent[0]["sources"].as_array().expect("sources 数组");
    assert_eq!(named.len(), 1, "{silent:?}");
    assert_eq!(
        named[0]["track"], "Pad",
        "点名的必须是静音的 Pad: {silent:?}"
    );
    assert!(named[0]["notes"].as_u64().unwrap_or(0) > 0, "{silent:?}");

    // 另一条腿：mute 掉 Pad ⇒ 本来就是"应当静音"，不得再报。
    project.tracks.get_mut(&pad).expect("Pad 轨").mute = true;
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("muted-pad.yeban"));
    let out = scratch.join("muted-pad.wav");
    let muted = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "frames": 4_800,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(muted["status"], "success", "{muted}");
    let codes: Vec<&str> = muted["data"]["warnings"]
        .as_array()
        .expect("warnings 必须是数组")
        .iter()
        .filter_map(|warning| warning["code"].as_str())
        .collect();
    assert!(
        !codes.contains(&"silentSources"),
        "mute 的轨不得报 silentSources（warnings = {codes:?}）"
    );
}

/// ⭐ §5.3 回归（2026-11-02 夜半 v8 核查）：采样器绑了 SFZ、音符命中了区域、
/// 但 `sample=` 文件读不到 ⇒ 该轨在本渲染里一个非零样本都没出 ⇒
/// `warnings[]` 里必须有一条 `silentSources` 点名它 —— “渲染成功”不能掩盖
/// “采样库没接上”（旧坑：不设采样库根时整曲渲成 −39 dB 近乎静音且不报错）。
/// 夹具：复用 #221 的采样器轨形状，SFZ 只写 `sample=missing.wav`（不落盘）。
#[test]
fn a_sampler_with_missing_sample_files_is_named_in_silent_sources() {
    let scratch = Scratch::new("missing-sample-warning");
    let dir = scratch.join("sampler-missing");
    fs::create_dir_all(&dir).expect("建目录");
    fs::write(dir.join("m.sfz"), sampler_sfz_body("missing.wav")).expect("写 SFZ");
    let project = project_with_sampler(Some(&dir.join("m.sfz").display().to_string()));
    let (_sha, _peak, response) = render_once(&scratch, "missing", &project);
    let data = &response["data"];
    let warnings = data["warnings"].as_array().expect("warnings 必须是数组");
    let silent: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "silentSources")
        .collect();
    assert_eq!(
        silent.len(),
        1,
        "缺样本的采样器轨必须被 silentSources 点名（warnings = {warnings:?}）"
    );
    // T-FIX-660：notes>0 且 decodedSamples=0 的采样器静音不是普通 warning，
    // 必须带阻断语义（severity=error / blocking=true），⛔ 不让 success 掩盖整轨静音。
    assert_eq!(
        silent[0]["severity"], "error",
        "采样器缺样本必须升级为 error: {:?}",
        silent[0]
    );
    assert_eq!(
        silent[0]["blocking"], true,
        "采样器缺样本必须带阻断语义: {:?}",
        silent[0]
    );
    assert_eq!(
        silent[0]["sampleBlocking"], true,
        "采样器缺样本必须显式标 sampleBlocking: {:?}",
        silent[0]
    );
    let named = silent[0]["sources"].as_array().expect("sources 数组");
    assert_eq!(named.len(), 1, "{silent:?}");
    // 逐源读数：同一条轨的 sampler 子对象必须如实登记缺失（不是“无内容”）。
    let sources = data["sources"].as_array().expect("sources 必须是数组");
    let sampler_source = sources
        .iter()
        .find(|source| source["kind"] == "sfz-sampler")
        .expect("必须有一条 sfz-sampler 源");
    assert_eq!(
        named[0]["track"], sampler_source["track"],
        "点名的必须是缺样本的那条轨: {silent:?}"
    );
    assert!(named[0]["notes"].as_u64().unwrap_or(0) > 0, "{silent:?}");
    let sampler = &sampler_source["sampler"];
    assert_eq!(
        sampler["notesWithoutSample"], 1,
        "命中区域却无解码样本的音符必须计为 1: {sampler}"
    );
    let missing = sampler["missingSamplePaths"]
        .as_array()
        .expect("missingSamplePaths 必须是数组");
    assert!(
        missing
            .iter()
            .filter_map(|path| path.as_str())
            .any(|path| path.contains("missing.wav")),
        "缺失路径必须点名 missing.wav: {sampler}"
    );
}

/// ⭐ T-FIX-1085：CC 门控造成的整轨静音必须被 `silentSources` **点名 CC 门控**，
/// 并给出门控区域数与 CC 号；⛔ 不能落回旧的 `sampleBlocking` / "缺样本"口径。
///
/// 夹具：样本文件**真实存在且可解码**，但区域写成 `locc1=64 hicc1=127`；乐器初值
/// `CC1 = 0` ⇒ 门控关着，按需装载按 CC 判据跳过该区域 ⇒ `decodedSamples = 0`。
/// 修前这正是"缺样本"的形状；修后必须凭 `ccGateCensus` 区分开。
#[test]
fn a_cc_gated_sampler_is_named_as_cc_gate_not_missing_sample() {
    let scratch = Scratch::new("cc-gated-silence-warning");
    let dir = scratch.join("sampler-cc-gated");
    fs::create_dir_all(&dir).expect("建目录");
    write_constant_wav(&dir.join("gated.wav"), 0.5, 48_000, 48_000);
    fs::write(
        dir.join("gated.sfz"),
        "<region> sample=gated.wav key=69 pitch_keycenter=69 locc1=64 hicc1=127\n",
    )
    .expect("写 CC 门控 SFZ");
    let project = project_with_sampler(Some(&dir.join("gated.sfz").display().to_string()));
    let (_sha, _peak, response) = render_once(&scratch, "cc-gated", &project);
    let data = &response["data"];
    let warnings = data["warnings"].as_array().expect("warnings 必须是数组");
    let silent: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "silentSources")
        .collect();
    assert_eq!(
        silent.len(),
        1,
        "CC 门控静音的采样器轨必须被 silentSources 点名（warnings = {warnings:?}）"
    );
    assert_eq!(
        silent[0]["severity"], "warning",
        "CC 门控不是缺样本，不得升级为 error: {:?}",
        silent[0]
    );
    assert_eq!(
        silent[0]["blocking"], false,
        "CC 门控可由 MidiCc 泳道校准，不是阻断错误: {:?}",
        silent[0]
    );
    assert_eq!(
        silent[0]["sampleBlocking"], false,
        "CC 门控不得冒用 sampleBlocking: {:?}",
        silent[0]
    );
    assert_eq!(silent[0]["ccGateSourceCount"], 1, "{silent:?}");
    assert_eq!(
        silent[0]["ccGateCensus"]["byGate"], 1,
        "必须给出 CC 门控区域计数: {silent:?}"
    );
    assert_eq!(
        silent[0]["ccGateCensus"]["ccNumbers"],
        json!([1]),
        "必须点名涉及的 CC 号: {silent:?}"
    );
    let hint = silent[0]["hint"].as_str().expect("hint 是字符串");
    assert!(hint.contains("CC 门控"), "hint 必须点名 CC 门控: {hint}");
    assert!(
        !hint.contains("样本缺失造成的整轨静音"),
        "CC 门控静音不得套用缺样本话术: {hint}"
    );

    let named = silent[0]["sources"].as_array().expect("sources 数组");
    assert_eq!(named.len(), 1, "{silent:?}");
    assert_eq!(
        named[0]["ccGateCensus"]["byGate"], 1,
        "逐源条目也必须带 CC 门控普查: {silent:?}"
    );
    let sources = data["sources"].as_array().expect("sources 必须是数组");
    let sampler_source = sources
        .iter()
        .find(|source| source["kind"] == "sfz-sampler")
        .expect("必须有一条 sfz-sampler 源");
    assert_eq!(
        sampler_source["sampler"]["ccGateCensus"]["byGate"], 1,
        "采样器读数必须带 ccGateCensus: {sampler_source}"
    );
    assert_eq!(named[0]["track"], sampler_source["track"], "{silent:?}");
}

/// ⭐ `G5`（审计 2026-10-27）判据：内置**音色选择**的入口 = 乐器设备的
/// `osc1_wave` / `osc2_wave`（取值 = 波表下标 0=hollow/1=organ/2=vocal/
/// 3=metallic/4=glass）。三条断言：
///
/// 1. 只改 `osc1_wave`（`0.0` vs `4.0`）的两份工程 ⇒ 母带 `masterDigest`
///    **必须不同**（引擎的音源投影真的求值 —— "写进去但不响"当场红）；
/// 2. 两份工程的 `unsupported` 都**不含** `deviceChainDsp`（音源已消费的
///    名字不再登记 —— 报一个已经做到的键就是假话）；
/// 3. 正对照：同一台乐器设备混进 `mystery` 旋钮 ⇒ `deviceChainDsp` **仍**登记。
///
/// 可被什么注入破坏：`ToneParams::from_devices` 没接进离线母带路径（1 的
/// digest 相等）；`track_has_unhandled_dsp` 仍对乐器设备一刀切拒绝（2 红）；
/// 或把乐器设备一概放行（3 红）。
#[test]
fn an_instrument_wave_choice_changes_the_master_and_stops_registering_device_chain_dsp() {
    let scratch = Scratch::new("g5-instrument-wave");
    let render_with = |tag: &str, params: &[(&str, f32)]| -> Value {
        let mut instrument = device(60, 0, false);
        for (name, value) in params {
            instrument.params.push(yeban_model::ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            });
        }
        let spec = Spec {
            devices: vec![instrument],
            ..Spec::default()
        };
        let path = scratch.join(&format!("g5-{tag}.wav"));
        let (mut dispatcher, auth) = dispatcher_with(&project(&spec), &scratch.join("demo.yeban"));
        call(
            &mut dispatcher,
            &auth,
            json!({"format": "wav", "sampleRate": 48000, "path": path.display().to_string()}),
        )
    };
    let hollow = render_with("hollow", &[("osc1_wave", 0.0)]);
    let glass = render_with("glass", &[("osc1_wave", 4.0)]);
    let mystery = render_with("mystery", &[("osc1_wave", 1.0), ("mystery", 2.0)]);
    for (tag, value) in [
        ("hollow", &hollow),
        ("glass", &glass),
        ("mystery", &mystery),
    ] {
        assert_eq!(value["status"], "success", "{tag}: {value}");
    }
    assert_ne!(
        hollow["data"]["masterDigest"], glass["data"]["masterDigest"],
        "`osc1_wave` 换了波表必须改母带 —— 否则音源参数是'写进去但不响'"
    );
    for (tag, value) in [("hollow", &hollow), ("glass", &glass)] {
        let unsupported = value["data"]["unsupported"]
            .as_array()
            .expect("unsupported");
        assert!(
            !unsupported.iter().any(|v| v == "deviceChainDsp"),
            "{tag}: `osc1_wave` 已被引擎音源求值 ⇒ 不许再登记 deviceChainDsp: {value}"
        );
    }
    let unsupported = mystery["data"]["unsupported"]
        .as_array()
        .expect("unsupported");
    assert!(
        unsupported.iter().any(|v| v == "deviceChainDsp"),
        "乐器里混着没人消费的名字 ⇒ 正对照必须仍登记: {mystery}"
    );
}

// ---------------------------------------------------------------------------
// 判据（本支）：⭐ **空轨不进源表** —— 但也不静默消失
// ---------------------------------------------------------------------------

/// 给夹具工程追加 `count` 条空轨（无片段、无采样器），各自一条到 Master 的边。
///
/// 形状与 `build_project3.py` 造的 71 条空轨**同源**：它们是被导入器按 Logic 的
/// 轨道数建出来的，既没有内容也没有采样器，却在渲染器里各占一份运行态。
fn with_empty_tracks(mut project: YebanProjectV1, count: u32) -> YebanProjectV1 {
    let master = project.master_bus_track_id;
    for index in 0..count {
        let track_id = id(500 + index);
        let edge = id(600 + index);
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: format!("空 {index:02}"),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        project.routing_graph.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: track_id,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.routing_graph.nodes.push(track_id);
    }
    project
        .validate()
        .unwrap_or_else(|error| panic!("带空轨的夹具必须合法: {error}"));
    project
}

/// 判据：空轨**不进 `sourceNodes` / `sources[]`**（它们确定输出 0，建源只是把静音
/// 抄一遍），但**必须在 `emptySources` 里按身份点名**（⛔ 不静默丢轨）。
///
/// 同一判据钉两件事，缺一不可：
/// * 母带**逐字节不变** —— 剔除空轨是"同一份音频、少一份运行态"，⛔ 不是行为改动；
/// * 读数**变了** —— `sources[]` 从 1+N 条降到 1 条，被去掉的那些在 `emptySources`。
#[test]
fn empty_tracks_are_named_but_never_become_sources() {
    const EMPTY: u32 = 6;

    let scratch = Scratch::new("empty-sources");
    let bare = project(&Spec::default());
    let padded = with_empty_tracks(project(&Spec::default()), EMPTY);
    assert_eq!(padded.tracks.len(), bare.tracks.len() + EMPTY as usize);

    let (mut dispatcher, auth) = dispatcher_with(&padded, &scratch.join("demo.yeban"));
    let path = scratch.join("padded.wav");
    let response = call(
        &mut dispatcher,
        &auth,
        json!({"format": "wav", "sampleRate": 48000, "path": path.display().to_string()}),
    );
    assert_eq!(response["status"], "success", "{response}");
    let data = &response["data"];

    // ① 空轨不在源表里。
    assert_eq!(
        data["sourceNodes"].as_array().expect("数组").len(),
        1,
        "只有 Lead 是源: 空轨确定输出 0, ⛔ 不该建源: {}",
        data["sourceNodes"]
    );
    assert_eq!(
        data["sources"].as_array().expect("数组").len(),
        1,
        "`sources[]` 是逐源读数, 空轨没有读数可报"
    );
    // ② 但一条都没丢：按身份、按稳定顺序点名。
    assert_eq!(data["emptySources"]["count"], json!(EMPTY), "{data}");
    let named = data["emptySources"]["trackIds"].as_array().expect("数组");
    assert_eq!(named.len(), EMPTY as usize, "count 必须等于 trackIds 长度");
    let expected: Vec<Value> = (0..EMPTY)
        .map(|index| json!(id(500 + index).to_canonical_string()))
        .collect();
    assert_eq!(
        named, &expected,
        "空轨必须按身份点名（顺序 = 工程内确定序）"
    );
    // ③ 母带字节不变 —— 与"根本没有这些轨"的工程逐字节相同。
    let (mut bare_dispatcher, bare_auth) = dispatcher_with(&bare, &scratch.join("bare.yeban"));
    let bare_path = scratch.join("bare.wav");
    let bare_response = call(
        &mut bare_dispatcher,
        &bare_auth,
        json!({"format": "wav", "sampleRate": 48000, "path": bare_path.display().to_string()}),
    );
    assert_eq!(bare_response["status"], "success", "{bare_response}");
    assert_eq!(
        data["sha256"], bare_response["data"]["sha256"],
        "空轨只是运行态, 不许改一个字节的音频"
    );
    assert_eq!(
        data["masterDigest"], bare_response["data"]["masterDigest"],
        "样本位级摘要也要一致"
    );
    assert_eq!(
        fs::read(&path).expect("带空轨的产物"),
        fs::read(&bare_path).expect("不带空轨的产物"),
        "整份文件逐字节相同"
    );
}

// ---------------------------------------------------------------------------
// 未入路由图音轨告警（P0-①）：排了内容却不在路由子图里的轨必须被点名
// ---------------------------------------------------------------------------

/// ① 未入图轨（不在 `routing_graph.nodes`）与在图但被剪枝的轨（有节点、无边到
/// 主总线）都被同一条 `unroutedTracks` 预警点名（身份 + 轨名）；
/// ② 全入图工程不出现这条预警，且产物与不带孤儿轨的工程逐字节相同。
#[test]
fn unrouted_tracks_are_named_by_a_warning_and_stay_silent() {
    let scratch = Scratch::new("unrouted");
    let mut proj = project(&Spec::default());
    // 未入图轨：有摆放（复用池里的片段），身份不进 routing_graph.nodes。
    let orphan = id(3);
    let mut orphan_track = TrackV3 {
        id: orphan,
        name: "SFX Unrouted".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    orphan_track.clips.insert(
        id(21),
        ClipPlacement {
            id: id(21),
            clip_id: id(10),
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    proj.tracks.insert(orphan, orphan_track);
    // 被剪枝轨：身份进 nodes，但没有任何边通往主总线。
    let pruned = id(4);
    let mut pruned_track = TrackV3 {
        id: pruned,
        name: "Pruned Track".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    pruned_track.clips.insert(
        id(22),
        ClipPlacement {
            id: id(22),
            clip_id: id(10),
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    proj.tracks.insert(pruned, pruned_track);
    proj.routing_graph.nodes.push(pruned);
    proj.validate()
        .unwrap_or_else(|error| panic!("带孤儿轨的夹具工程必须合法: {error}"));

    let (mut dispatcher, auth) = dispatcher_with(&proj, &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(result["status"], "success", "{result}");
    let data = &result["data"];
    let warnings = data["warnings"].as_array().expect("warnings 必须是数组");
    let unrouted: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "unroutedTracks")
        .collect();
    assert_eq!(
        unrouted.len(),
        1,
        "必须恰好一条 unroutedTracks 预警: {warnings:?}"
    );
    let warning = unrouted[0];
    assert_eq!(warning["count"], 2, "两条孤儿轨都要点名: {warning}");
    assert_eq!(
        warning["trackIds"],
        json!([orphan.to_canonical_string(), pruned.to_canonical_string()]),
        "trackIds 必须逐条点名（确定序）: {warning}"
    );
    let names: Vec<&str> = warning["tracks"]
        .as_array()
        .expect("tracks 必须是数组")
        .iter()
        .map(|entry| entry["name"].as_str().expect("逐轨 name"))
        .collect();
    assert_eq!(
        names,
        vec!["SFX Unrouted", "Pruned Track"],
        "逐轨 name: {warning}"
    );
    // 孤儿轨不在 sources 里（它们没有被渲染）。
    let source_tracks: Vec<&str> = data["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .map(|source| source["track"].as_str().expect("source track"))
        .collect();
    assert!(
        !source_tracks.contains(&"SFX Unrouted") && !source_tracks.contains(&"Pruned Track"),
        "孤儿轨不许出现在 sources 里: {source_tracks:?}"
    );

    // 对照：不带孤儿轨的同一工程 —— 没有这条预警，产物逐字节相同。
    let bare = project(&Spec::default());
    let (mut bare_dispatcher, bare_auth) = dispatcher_with(&bare, &scratch.join("bare.yeban"));
    let bare_out = scratch.join("bare.wav");
    let bare_result = call(
        &mut bare_dispatcher,
        &bare_auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": bare_out.display().to_string(),
        }),
    );
    assert_eq!(bare_result["status"], "success", "{bare_result}");
    let bare_warnings = bare_result["data"]["warnings"]
        .as_array()
        .expect("warnings 必须是数组");
    assert_eq!(
        bare_warnings.len(),
        0,
        "全入图对照工程应零预警（有界断言：集合规模已钉死，下一行的 .all 不真空）"
    );
    assert!(
        bare_warnings
            .iter()
            .all(|warning| warning["code"] != "unroutedTracks"),
        "全入图工程不许出现 unroutedTracks 预警: {bare_warnings:?}"
    );
    assert_eq!(
        data["sha256"], bare_result["data"]["sha256"],
        "孤儿轨不许改一个字节的音频"
    );
    assert_eq!(
        fs::read(&out).expect("带孤儿轨的产物"),
        fs::read(&bare_out).expect("不带孤儿轨的产物"),
        "整份文件逐字节相同"
    );
}

// ---------------------------------------------------------------------------
// 母带推子预警（第五份报告 A-4）：推子在限幅器之后、> 0 dB 必须被点名
// ---------------------------------------------------------------------------

/// ① 主总线推子 = +2 dB ⇒ 恰好一条 `masterFaderAboveUnity` 预警
/// （`faderDb` 报实值、点名主总线轨）；② 推子 = 0 dB 的同一工程没有
/// 这条预警。预警只生成 JSON，⛔ 不改推子、不改拓扑。
///
/// 注入（实测红）：装配链漏挂 `master_fader_warning` ⇒ 第一段断言红；
/// 触发条件写成 `>= 0` ⇒ 对照段（0 dB）误报、判据红。
#[test]
fn master_fader_above_unity_is_named_by_a_warning() {
    let scratch = Scratch::new("master-fader");
    let mut proj = project(&Spec::default());
    let master_id = proj.master_bus_track_id;
    proj.tracks
        .get_mut(&master_id)
        .expect("主总线轨必须在")
        .volume_db = 2.0;
    proj.validate()
        .unwrap_or_else(|error| panic!("推子 +2 dB 的夹具工程必须合法: {error}"));

    let (mut dispatcher, auth) = dispatcher_with(&proj, &scratch.join("demo.yeban"));
    let out = scratch.join("master.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(result["status"], "success", "{result}");
    let warnings = result["data"]["warnings"]
        .as_array()
        .expect("warnings 必须是数组");
    let fader: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "masterFaderAboveUnity")
        .collect();
    assert_eq!(
        fader.len(),
        1,
        "推子 +2 dB 必须恰好一条 masterFaderAboveUnity 预警: {warnings:?}"
    );
    assert_eq!(fader[0]["faderDb"], 2.0, "预警必须报推子实值: {}", fader[0]);
    assert_eq!(
        fader[0]["trackId"],
        master_id.to_canonical_string(),
        "预警必须点名主总线轨: {}",
        fader[0]
    );

    // 对照：推子 0 dB ⇒ 没有这条预警。
    let bare = project(&Spec::default());
    let (mut bare_dispatcher, bare_auth) = dispatcher_with(&bare, &scratch.join("bare.yeban"));
    let bare_out = scratch.join("bare.wav");
    let bare_result = call(
        &mut bare_dispatcher,
        &bare_auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": bare_out.display().to_string(),
        }),
    );
    assert_eq!(bare_result["status"], "success", "{bare_result}");
    let bare_warnings = bare_result["data"]["warnings"]
        .as_array()
        .expect("warnings 必须是数组");
    assert_eq!(
        bare_warnings
            .iter()
            .filter(|warning| warning["code"] == "masterFaderAboveUnity")
            .count(),
        0,
        "推子 0 dB 不许出现 masterFaderAboveUnity 预警: {bare_warnings:?}"
    );
}

// ---------------------------------------------------------------------------
// 母带推子位置（修复）：推子必须在限幅器**之前** —— 推过 0 dB 不再削波
// ---------------------------------------------------------------------------

/// 一台挂在主总线上的**限幅器**器件：参数名走 `limiter_` 前缀口径
/// （`yeban-dsp` 的 `LimiterField::SPELLINGS`），取值 = 器件缺省
/// （阈值 −1 dBFS、天花板 −0.3 dBFS、释放 80 ms、前瞻 48 帧、真峰值开）。
/// `latency_samples` 恒 0：限幅器延迟由它自己的 `limiter_lookahead` 参数
/// 申报（`yeban_render::render::track_latencies`），⛔ 不写进插件字段。
fn master_limiter(seed: u32) -> DeviceDefinition {
    let param = |name: &str, value: f32| ParameterValue {
        name: name.to_owned(),
        value,
        unit: None,
    };
    DeviceDefinition {
        id: id(seed),
        name: "Limiter".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            param("limiter_threshold_db", -1.0),
            param("limiter_ceiling_db", -0.3),
            param("limiter_release_ms", 80.0),
            param("limiter_lookahead", 48.0),
            param("limiter_true_peak", 1.0),
        ],
        latency_samples: 0,
        plugin: None,
    }
}

/// ⭐ 母带链序修复：主总线推子在**限幅器之前**（限幅器是母带链最后一环）。
///
/// 夹具：满力度 + lead +12 dB 把母带顶过限幅器阈值，主总线挂限幅器
/// （天花板 −0.3 dBFS），主推子分别推到 +2 dB 与 +4 dB（与用户实测同口径：
/// `clippedSamples` 数 `|s| > 1.0` 的样本个数）。
///
/// - 修前（推子在限幅器**之后**，装配第 9 步对整段输出再乘）：限幅器把峰值
///   钉在 −0.3 dBFS 后，推子再整体抬 +2/+4 dB ⇒ 大量样本越过 1.0，
///   `clippedSamples > 0`、且 +4 dB 的计数大于 +2 dB（实测形态同源）。
/// - 修后（推子在限幅器**之前**）：推子只是把更多信号送进限幅器，
///   成品峰值仍被天花板钉住 ⇒ `clippedSamples == 0`、真峰值 ≤ 0 dBTP，
///   且峰值仍贴着天花板（> 0.9）—— 证明信号真的响、限幅器真的在工作，
///   ⛔ 不是「静音/没渲染」的假绿。
#[test]
fn master_fader_before_the_limiter_cannot_clip_the_export() {
    let scratch = Scratch::new("master-fader-before-limiter");
    let mut counts = Vec::new();
    for fader_db in [2.0f32, 4.0f32] {
        let loud = Spec {
            velocity: 127,
            volume_db: 12.0,
            ..Spec::default()
        };
        let mut proj = project(&loud);
        let master_id = proj.master_bus_track_id;
        let master = proj.tracks.get_mut(&master_id).expect("主总线轨必须在");
        master.devices = vec![master_limiter(60)];
        master.volume_db = fader_db;
        proj.validate().unwrap_or_else(|error| {
            panic!("带限幅器与 +{fader_db} dB 推子的夹具工程必须合法: {error}")
        });

        let (mut dispatcher, auth) = dispatcher_with(&proj, &scratch.join("demo.yeban"));
        let out_name = format!("fader-{fader_db}.wav");
        let out = scratch.join(&out_name);
        let result = call(
            &mut dispatcher,
            &auth,
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "path": out.display().to_string(),
            }),
        );
        assert_eq!(result["status"], "success", "推子 +{fader_db} dB: {result}");
        let data = &result["data"];
        let clipped = data["clippedSamples"]
            .as_u64()
            .expect("clippedSamples 必须是整数");
        counts.push(clipped);
        assert_eq!(
            clipped, 0,
            "推子 +{fader_db} dB 在限幅器**之前** ⇒ 削波样本必须为 0（限幅器是母带链最后一环）: {data}"
        );
        let true_peak = data["truePeakDbtp"]
            .as_f64()
            .expect("truePeakDbtp 必须是数");
        assert!(
            true_peak <= 0.0,
            "推子 +{fader_db} dB 的真峰值必须 ≤ 0 dBTP（天花板 −0.3 dBFS 兜底），实测 {true_peak}"
        );
        let peak = data["peak"]["before"]
            .as_f64()
            .expect("peak.before 必须是数");
        assert!(
            peak > 0.9,
            "推子 +{fader_db} dB 的峰值必须贴着限幅器天花板（≈0.966），实测 {peak} —— 低于此值说明夹具没把限幅器顶起来，本判据会变假绿"
        );
        // 削波预警必须随计数归零而消失（预警与计数同一事实的两面）。
        let clipping_warnings = result["data"]["warnings"]
            .as_array()
            .expect("warnings 必须是数组")
            .iter()
            .filter(|warning| warning["code"] == "exportClipping")
            .count();
        assert_eq!(
            clipping_warnings, 0,
            "推子 +{fader_db} dB 不许出现 exportClipping 预警: {}",
            result["data"]["warnings"]
        );
    }
    println!(
        "[master-fader] +2 dB clipped = {}，+4 dB clipped = {}（修复前应为大正数，修复后恒 0）",
        counts[0], counts[1]
    );
}

// ---------------------------------------------------------------------------
// 异步任务身份与可续查状态（T-FIX-657）
// ---------------------------------------------------------------------------

/// 轮询状态直到任务离开 `rendering`；超时就让判据红（不允许永远等）。
fn wait_for_render(dispatcher: &mut Dispatcher, auth: &str, render_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let result = call_tool(
            dispatcher,
            auth,
            "yeban_render_master_status",
            json!({"renderId": render_id}),
        );
        assert_eq!(result["status"], "success", "状态查询不应失败: {result}");
        let data = &result["data"];
        if data["state"] != "rendering" {
            return data.clone();
        }
        assert!(
            Instant::now() < deadline,
            "异步渲染在 30 s 内没有进入终态，renderId = {render_id}: {data}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn async_render_returns_immediately_and_matches_the_sync_bytes() {
    let scratch = Scratch::new("async-sync-bytes");
    let project = project(&Spec::default());
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("project.yeban"));
    let async_path = scratch.join("async.wav");
    let sync_path = scratch.join("sync.wav");

    let started = Instant::now();
    let start = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": async_path.display().to_string(),
        }),
    );
    let elapsed = started.elapsed();
    assert_eq!(start["status"], "success", "{start}");
    assert!(
        elapsed < Duration::from_secs(1),
        "启动必须立即返回 renderId，实测 {elapsed:?}"
    );
    let render_id = start["data"]["renderId"]
        .as_str()
        .expect("启动响应必须有 renderId");
    assert_eq!(start["data"]["state"], "rendering");
    assert_eq!(start["data"]["phase"], "master");
    assert_eq!(start["data"]["contributions"]["enabled"], false);
    assert_eq!(start["data"]["contributions"]["extraRenders"], 0);

    // 启动后立刻查一次：小夹具可能已经完成；仍在跑时必须能读到进行中阶段。
    let first_status = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master_status",
        json!({"renderId": render_id}),
    );
    assert_eq!(first_status["status"], "success", "{first_status}");
    if first_status["data"]["state"] == "rendering" {
        assert!(
            ["master", "contributions", "writing"]
                .contains(&first_status["data"]["phase"].as_str().unwrap_or_default()),
            "进行中必须有阶段: {first_status}"
        );
    }

    let status = wait_for_render(&mut dispatcher, &auth, render_id);
    assert_eq!(status["state"], "done", "{status}");
    assert_eq!(status["phase"], "done");
    let async_data = &status["result"];
    assert_eq!(async_data["rendered"], true, "{async_data}");
    assert_eq!(
        async_data["path"].as_str(),
        Some(async_path.to_string_lossy().as_ref())
    );
    assert!(
        async_data["sha256"].as_str().is_some(),
        "done 必须给 sha256: {async_data}"
    );
    let phase_names: Vec<&str> = status["phaseHistory"]
        .as_array()
        .expect("phaseHistory 必须是数组")
        .iter()
        .filter_map(|step| step["phase"].as_str())
        .collect();
    for phase in ["master", "writing", "done"] {
        assert!(
            phase_names.contains(&phase),
            "阶段历史缺少 `{phase}`: {phase_names:?}"
        );
    }

    // 同工程、同一注入时钟下的同步渲染：路径不同，字节与哈希必须相同。
    let sync = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": sync_path.display().to_string(),
        }),
    );
    assert_eq!(sync["status"], "success", "{sync}");
    assert_eq!(sync["data"]["sha256"], async_data["sha256"]);
    assert_eq!(sync["data"]["masterDigest"], async_data["masterDigest"]);
    assert_eq!(sync["data"]["bytes"], async_data["bytes"]);
    let async_bytes = fs::read(&async_path).expect("读异步产物");
    let sync_bytes = fs::read(&sync_path).expect("读同步产物");
    assert_eq!(
        async_bytes, sync_bytes,
        "异步任务完成后的写盘字节必须与同步渲染逐字节相同"
    );
    assert_eq!(
        file_sha256(&async_path),
        async_data["sha256"].as_str().expect("sha256")
    );
}

#[test]
fn async_contributions_expose_the_extra_render_cost_and_phase() {
    let scratch = Scratch::new("async-contributions");
    let project = two_track_clip_project(-3.0, -9.0);
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("project.yeban"));
    let output = scratch.join("async-contributions.wav");
    let start = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": output.display().to_string(),
            "contributions": true,
        }),
    );
    assert_eq!(start["status"], "success", "{start}");
    let render_id = start["data"]["renderId"]
        .as_str()
        .expect("启动响应必须有 renderId");
    let contributions = &start["data"]["contributions"];
    assert_eq!(contributions["enabled"], true, "{contributions}");
    assert_eq!(contributions["mode"], "perTrackRerender");
    assert_eq!(contributions["tracksTotal"], 2);
    assert_eq!(contributions["extraRenders"], 3);
    assert!(
        contributions["costNote"]
            .as_str()
            .is_some_and(|note| note.contains("baseline") && note.contains("unmuted")),
        "成本说明必须明示基线 + 逐轨额外渲染: {contributions}"
    );

    let status = wait_for_render(&mut dispatcher, &auth, render_id);
    assert_eq!(status["state"], "done", "{status}");
    let contributions = &status["contributions"];
    assert_eq!(contributions["mode"], "perTrackRerender");
    assert_eq!(contributions["extraRenders"], 3);
    assert_eq!(contributions["extraRendersCompleted"], 3);
    assert_eq!(contributions["tracksCompleted"], 2);
    assert!(
        status["phaseHistory"]
            .as_array()
            .expect("phaseHistory")
            .iter()
            .any(|step| step["phase"] == "contributions"),
        "状态阶段必须能看见逐轨贡献阶段: {status}"
    );
    let result = &status["result"];
    assert_eq!(result["contributions"].as_array().map(Vec::len), Some(2));
    assert_eq!(result["contributionsBasis"]["renders"], 3);
}

#[test]
fn unknown_render_id_is_a_loud_error_with_a_corrective_payload() {
    let scratch = Scratch::new("unknown-render-id");
    let project = project(&Spec::default());
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("project.yeban"));
    let result = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master_status",
        json!({"renderId": "01J8ZR00000000000000NOPE"}),
    );
    assert_eq!(result["status"], "error", "{result}");
    assert_eq!(result["error"]["code"], "ENTITY_NOT_FOUND", "{result}");
    assert_eq!(result["error"]["data"]["reason"], "renderNotFound");
    assert_eq!(
        result["error"]["data"]["renderId"],
        "01J8ZR00000000000000NOPE"
    );
    assert!(
        result["error"]["data"]["knownRenderIds"]
            .as_array()
            .is_some(),
        "未知 id 的报错必须给出已知任务清单"
    );
    assert!(
        result["error"]["data"]["correctiveHint"]
            .as_str()
            .is_some_and(|hint| hint.contains("yeban_render_master_start")),
        "报错必须带可修正信息: {result}"
    );
}

#[test]
fn failed_render_task_reports_a_reason_instead_of_a_fake_success() {
    let scratch = Scratch::new("failed-render-task");
    let project = project(&Spec::default());
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.join("project.yeban"));
    let blocked = scratch.join("master.wav");
    fs::create_dir_all(&blocked).expect("把目标路径做成目录");
    let start = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": blocked.display().to_string(),
        }),
    );
    assert_eq!(start["status"], "success", "{start}");
    let render_id = start["data"]["renderId"]
        .as_str()
        .expect("启动响应必须有 renderId");
    let status = wait_for_render(&mut dispatcher, &auth, render_id);
    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["phase"], "failed");
    let reason = &status["reason"];
    // T-FIX-2004726 适配（原单只列 IO_ERROR / DISK_FULL）：T-FIX-1023（2026-11-30）
    // 给全部落盘加了共享输出路径门，目录目标在写盘前就被 `outputPathIsDirectory`
    // 以 INVALID_PARAMETER_RANGE 拒绝 —— 同步 `yeban_render_master` 对同一输入
    // 也是这个码，异步 reason 与同步错误一致才是本判据的要点。
    assert!(
        ["IO_ERROR", "DISK_FULL", "INVALID_PARAMETER_RANGE"]
            .contains(&reason["code"].as_str().unwrap_or_default()),
        "失败 reason 必须带真实错误码: {reason}"
    );
    assert!(
        reason["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "失败 reason 必须有 message: {reason}"
    );
    assert!(
        reason["correctiveHint"]
            .as_str()
            .is_some_and(|hint| hint.contains("yeban_render_master_start")),
        "失败 reason 必须给修正方向: {reason}"
    );
    assert!(
        status.get("result").is_none(),
        "失败任务不得带成功 result: {status}"
    );
    assert!(blocked.is_dir(), "失败任务不得把目录目标悄悄改写成文件");
}

// ⭐ T-FIX-2005347：主渲染任务失败的两个 reason 必须进黄金表 ——
// `spawn_failure_reason` / `panic_reason` 的 `data.reason` 分别为
// `renderTaskSpawnFailed` / `renderTaskWorkerPanicked`（生产区唯一出处，
// 此前无任何测试提及；`every_reason_is_asserted_somewhere` 的补断言）。
#[test]
fn render_task_failure_reasons_are_asserted() {
    let spawn = yeban_mcp::domain::render_task::spawn_failure_reason("boom");
    assert_eq!(
        spawn["data"]["reason"].as_str(),
        Some("renderTaskSpawnFailed")
    );
    let panic = yeban_mcp::domain::render_task::panic_reason();
    assert_eq!(
        panic["data"]["reason"].as_str(),
        Some("renderTaskWorkerPanicked")
    );
}

/// T-FIX-2005303：BW64 的 ADM 块写入与读回，以及"无数据时回执明说未写"。
///
/// 判据打在**文件字节**与**回执**两处：响应 `admChunks` 必须等于真实文件里的块；
/// 四个块的负载必须逐字节与请求一致；缺省时一个 ADM chunk 都不能出现。
#[test]
fn bw64_writes_and_reads_back_adm_metadata_blocks() {
    let scratch = Scratch::new("adm");
    let (mut dispatcher, auth) =
        dispatcher_with(&project(&Spec::default()), &scratch.join("adm.yeban"));

    let with_adm = scratch.join("with-adm.bw64");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "bw64",
            "sampleRate": 48000,
            "path": with_adm.display().to_string(),
            "adm": {
                "axml": "<ebuCoreMain><coreMetadata/></ebuCoreMain>",
                "bxml": "BXML-PAYLOAD-4-3-2-1",
                "sxml": "SXML-PAYLOAD",
                "chna": "CHNA-0123"
            }
        }),
    );
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(
        result["data"]["admChunks"],
        json!(["axml", "bxml", "sxml", "chna"]),
        "回执必须逐一列出写入的块"
    );
    assert!(
        result["data"]["admNote"]
            .as_str()
            .is_some_and(|note| note.starts_with("written")),
        "有 ADM 数据时回执必须明说已写: {result}"
    );
    let bytes = fs::read(&with_adm).expect("bw64 文件");
    let parsed = parse_container(&bytes).expect("ADM BW64 必须可读回");
    assert_eq!(&bytes[..4], b"BW64");
    assert_eq!(
        parsed.adm.axml.as_deref(),
        Some(b"<ebuCoreMain><coreMetadata/></ebuCoreMain>".as_slice())
    );
    assert_eq!(
        parsed.adm.bxml.as_deref(),
        Some(b"BXML-PAYLOAD-4-3-2-1".as_slice())
    );
    assert_eq!(parsed.adm.sxml.as_deref(), Some(b"SXML-PAYLOAD".as_slice()));
    assert_eq!(parsed.adm.chna.as_deref(), Some(b"CHNA-0123".as_slice()));
    let order = yeban_render::rf64::chunk_order(&bytes).expect("chunk 顺序");
    let positions: Vec<usize> = ["axml", "bxml", "sxml", "chna"]
        .iter()
        .map(|name| {
            let id = <[u8; 4]>::try_from(name.as_bytes()).expect("4 字节");
            order.iter().position(|chunk| *chunk == id).expect("块存在")
        })
        .collect();
    assert_eq!(
        positions.len(),
        4,
        "ADM 四块必须全部在 chunk 顺序里落位: {order:?}"
    );
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "ADM 块顺序必须是 axml -> bxml -> sxml -> chna: {order:?}"
    );

    // 无 ADM 数据：一个块都不写，响应响亮说明未写。
    let without = scratch.join("without-adm.bw64");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({"format": "bw64", "sampleRate": 48000, "path": without.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["data"]["admChunks"], json!([]));
    assert!(
        result["data"]["admNote"]
            .as_str()
            .is_some_and(|note| note.starts_with("not-written")),
        "无数据时回执必须明说未写: {result}"
    );
    let parsed = parse_container(&fs::read(&without).expect("bw64")).expect("读回");
    assert!(parsed.adm.is_empty(), "无数据时不得凭空写块");

    // 非 BW64 + ADM ⇒ 参数校验期拒绝，且不落盘。
    let rejected = scratch.join("rejected.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        json!({
            "format": "wav",
            "sampleRate": 48000,
            "path": rejected.display().to_string(),
            "adm": {"axml": "<adm/>"}
        }),
    );
    assert_eq!(result["status"], "error", "{result}");
    assert_eq!(
        result["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{result}"
    );
    assert!(!rejected.exists(), "拒绝必须发生在写盘之前");
}
